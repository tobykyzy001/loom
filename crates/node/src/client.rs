use crate::identity::Identity;
use crate::wire::{ChallengeResponse, PollResponse, RegisterResponse};
use anyhow::{bail, Context, Result};
use loom_protocol::{Capability, NodeEnvelope, NodeStatus, Permission, TicketKind, WorkerSnapshot};
use reqwest::{header, StatusCode, Url};
use serde_json::{json, Value};
use std::time::Duration;
use uuid::Uuid;

/// Precise classification of an authentication/authorization failure.
/// Risk R2: only a node-level revocation (`401` or a node-level `403` code)
/// may trigger whole-host self-stop and token erasure. A single-assignment
/// `403 stale_lease` / `assignment_owner` / `artifact_lineage` is fenced work
/// that must stay isolated to its own Outbox item.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AuthFailureKind {
    /// The exact node installation was revoked or is not active:
    /// any HTTP 401, or a 403 whose error code is a node-level code.
    InstallationRevoked { code: Option<String> },
    /// A 403 that fences one assignment only; the node itself is intact.
    AssignmentFenced { code: Option<String> },
    /// Not an auth/authorization failure (network, 5xx, validation, ...).
    Other,
}

/// Fixed set of 403 error codes that mean "this exact node installation is no
/// longer an active participant", as opposed to per-assignment fencing.
pub const NODE_LEVEL_FORBIDDEN_CODES: [&str; 3] = ["heartbeat_inactive", "node_revoked", "unauthorized"];

#[derive(Debug)]
pub struct HttpError {
    pub status: Option<StatusCode>,
    pub message: String,
    pub retryable: bool,
    /// Error code echoed by the coordinator envelope, if any.
    pub code: Option<String>,
    /// Precise node-revocation vs single-assignment fencing classification.
    pub auth_kind: AuthFailureKind,
}
impl std::fmt::Display for HttpError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.message)
    }
}
impl std::error::Error for HttpError {}

#[derive(Clone, Debug)]
pub struct NodeClient {
    http: reqwest::Client,
    base: Url,
}

impl NodeClient {
    pub fn new(coordinator: &str) -> Result<Self> {
        let base =
            Url::parse(coordinator).context("coordinator must be an absolute HTTP(S) URL")?;
        if !matches!(base.scheme(), "http" | "https") || base.cannot_be_a_base() {
            bail!("coordinator must be HTTP(S)");
        }
        let http = reqwest::Client::builder()
            .timeout(Duration::from_secs(35))
            .redirect(reqwest::redirect::Policy::none())
            .user_agent(format!("loom-node/{}", env!("CARGO_PKG_VERSION")))
            .build()?;
        Ok(Self { http, base })
    }

    pub async fn enroll(
        &self,
        identity: &mut Identity,
        enrollment_code: &str,
        project_roots: Value,
    ) -> Result<()> {
        if enrollment_code.is_empty() || enrollment_code.len() > 128 {
            bail!("enrollment code is empty or too long");
        }
        let body = identity.public_request();
        let challenge: ChallengeResponse = self
            .request("/api/v1/nodes/challenge", body.clone(), None, 15)
            .await?;
        let signature = identity.sign_challenge(&challenge.nonce)?;
        let registration = loom_protocol::RegisterNodeRequest {
            protocol: Default::default(),
            node_id: loom_protocol::NodeId::parse(identity.node_id.clone())?,
            installation_id: loom_protocol::InstallationId::parse(
                identity.installation_id.clone(),
            )?,
            public_key: body["public_key"].as_str().unwrap_or_default().to_owned(),
            enrollment_code: enrollment_code.to_owned(),
            nonce: loom_protocol::ChallengeNonce::parse(challenge.nonce)?,
            signed_challenge: signature,
            request_id: loom_protocol::RequestId::new(),
            capabilities: capabilities(),
            worker_id: loom_protocol::WorkerId::parse("default")?,
            harness_kind: loom_protocol::HarnessKind::parse("bare-rust-deterministic")?,
            profile_id: loom_protocol::ProfileId::parse("isolated")?,
        };
        let retried_with_token = identity.token().is_ok();
        let body = serde_json::to_value(registration.clone())?;
        let response = self
            .request_raw("/api/v1/nodes/register", body, identity.token().ok(), 15)
            .await;
        let response = match response {
            Ok(response) => response,
            Err(error)
                if retried_with_token
                    && error
                        .downcast_ref::<HttpError>()
                        .is_some_and(|e| e.status == Some(StatusCode::UNAUTHORIZED)) =>
            {
                // Reuse of the old enrollment code is never attempted. A lost token needs
                // operator-issued recovery; a failed registration may safely be retried.
                return Err(error);
            }
            Err(error) => return Err(error),
        };
        let registration_response: RegisterResponse = serde_json::from_value(response)?;
        identity.set_token(&registration_response.token)?;
        self.heartbeat_with_roots(identity, NodeStatus::Online, project_roots)
            .await?;
        Ok(())
    }

    /// The poll endpoint returns the matching current attempt or null. It never
    /// substitutes another ticket's cancellation signal for the active attempt.
    pub async fn cancellation_for(
        &self,
        identity: &Identity,
        assignment_id: &str,
        ticket_id: &str,
    ) -> Result<bool> {
        let polled = self.poll(identity, Some(assignment_id), 1).await?;
        Ok(polled.assignment.as_ref().is_some_and(|value| {
            value["id"]
                .as_str()
                .or_else(|| value["assignment_id"].as_str())
                == Some(assignment_id)
                && value["ticket_id"].as_str() == Some(ticket_id)
                && value["purpose"].as_str() != Some("reconcile")
                && (value["cancel_requested"].as_bool() == Some(true)
                    || matches!(
                        value["status"].as_str(),
                        Some("cancel_requested" | "cancelled")
                    ))
        }))
    }

    pub async fn heartbeat_with_roots(
        &self,
        identity: &Identity,
        status: NodeStatus,
        project_roots: Value,
    ) -> Result<Value> {
        let payload = HeartbeatPayload {
            project_roots,
            discovered_workspaces: Vec::new(),
            detected_agents: Vec::new(),
            acp_workers: Vec::new(),
        };
        self.heartbeat_payload(identity, status, &payload).await
    }

    /// Phase 2 heartbeat: the deterministic default Worker plus every enabled
    /// ACP Worker snapshot, optional read-only `discovered_workspaces` and
    /// `detected_agents`. Legacy fields stay byte-compatible when empty.
    pub async fn heartbeat_payload(
        &self,
        identity: &Identity,
        status: NodeStatus,
        payload: &HeartbeatPayload,
    ) -> Result<Value> {
        let default = worker(status);
        let mut workers = vec![default];
        workers.extend(payload.acp_workers.iter().cloned());
        let envelope = NodeEnvelope {
            protocol: Default::default(),
            node_id: loom_protocol::NodeId::parse(identity.node_id.clone())?,
            installation_id: loom_protocol::InstallationId::parse(
                identity.installation_id.clone(),
            )?,
            request_id: loom_protocol::RequestId::new(),
            sent_at: Some(chrono::Utc::now()),
            payload: loom_protocol::Heartbeat {
                status,
                workers: workers.clone(),
            },
        };
        let mut body = serde_json::to_value(envelope)?;
        body["capabilities"] = serde_json::to_value(capabilities())?;
        body["workers"] = serde_json::to_value(&workers)?;
        let mut inventory = json!({
            "project_roots": payload.project_roots,
            "harness_kind": "bare-rust-deterministic",
            "source": "host_operator_explicit_config",
            "observed_at": chrono::Utc::now()
        });
        if !payload.discovered_workspaces.is_empty() {
            inventory["discovered_workspaces"] =
                serde_json::to_value(&payload.discovered_workspaces)?;
        }
        if !payload.detected_agents.is_empty() {
            inventory["detected_agents"] = serde_json::to_value(&payload.detected_agents)?;
        }
        body["inventory"] = inventory;
        self.request("/api/v1/nodes/heartbeat", body, Some(identity.token()?), 15)
            .await
    }

    pub async fn poll(
        &self,
        identity: &Identity,
        last_assignment_id: Option<&str>,
        wait_seconds: u64,
    ) -> Result<PollResponse> {
        if !(1..=15).contains(&wait_seconds) {
            bail!("poll wait_seconds must be within [1,15]");
        }
        let envelope = NodeEnvelope {
            protocol: Default::default(),
            node_id: loom_protocol::NodeId::parse(identity.node_id.clone())?,
            installation_id: loom_protocol::InstallationId::parse(
                identity.installation_id.clone(),
            )?,
            request_id: loom_protocol::RequestId::new(),
            sent_at: Some(chrono::Utc::now()),
            payload: loom_protocol::AssignmentPoll {
                last_assignment_id: None,
                wait_seconds,
            },
        };
        // The actual center accepts its own string AssignmentIds, while the shared
        // UUID AssignmentId does not represent them. Preserve the wire scalar here.
        let mut body = serde_json::to_value(envelope)?;
        body["last_assignment_id"] = last_assignment_id.map_or(Value::Null, |id| json!(id));
        self.request(
            "/api/v1/nodes/assignments/poll",
            body,
            Some(identity.token()?),
            wait_seconds + 20,
        )
        .await
    }

    pub async fn deliver(&self, identity: &Identity, kind: &str, body: &Value) -> Result<Value> {
        let path = match kind {
            "artifact" => "/api/v1/nodes/artifacts",
            "report" => "/api/v1/nodes/reports",
            _ => bail!("unsupported delivery kind"),
        };
        let response: Value = self
            .request(path, body.clone(), Some(identity.token()?), 20)
            .await?;
        if response.get("error").is_some() {
            bail!("coordinator returned an error envelope instead of a delivery receipt");
        }
        match kind {
            "artifact" => {
                let expected = body["artifact_id"]
                    .as_str()
                    .context("local artifact outbox is missing its immutable identity")?;
                if response.get("artifact_id").and_then(Value::as_str) != Some(expected) {
                    bail!("coordinator receipt does not match the delivered Artifact identity");
                }
            }
            "report" => {
                if response.get("accepted").and_then(Value::as_bool) == Some(true) {
                    // First durable Report receipt.
                } else if response.get("duplicate").and_then(Value::as_bool) == Some(true)
                    && response.get("request_id").and_then(Value::as_str)
                        == body.get("request_id").and_then(Value::as_str)
                    && response["receipt"]["accepted"] == json!(true)
                    && response["receipt"]["request_id"] == body["request_id"]
                {
                    // The Concierge's original-Report replay nests its original
                    // receipt. This is delivery evidence only, not a second Report.
                } else {
                    bail!("coordinator did not accept the original Report or its exact replay");
                }
            }
            _ => unreachable!("delivery kind was restricted above"),
        }
        Ok(response)
    }

    pub async fn acknowledge(
        &self,
        identity: &Identity,
        assignment: &crate::wire::Assignment,
        accepted: bool,
        reason: &str,
    ) -> Result<Value> {
        self.acknowledge_envelope(
            &mut assignment.envelope(
                &Uuid::new_v4().to_string(),
                &identity.node_id,
                &identity.installation_id,
            ),
            identity,
            accepted,
            reason,
        )
        .await
    }

    pub async fn acknowledge_envelope(
        &self,
        body: &mut serde_json::Map<String, Value>,
        identity: &Identity,
        accepted: bool,
        reason: &str,
    ) -> Result<Value> {
        body.insert("accepted".into(), json!(accepted));
        body.insert(
            "reason".into(),
            json!(reason.chars().take(1000).collect::<String>()),
        );
        body.insert(
            "acknowledgement".into(),
            json!(if accepted { "accepted" } else { "rejected" }),
        );
        let response: Value = self
            .request(
                "/api/v1/nodes/acknowledge",
                Value::Object(body.clone()),
                Some(identity.token()?),
                15,
            )
            .await?;
        if response.get("accepted").and_then(Value::as_bool) != Some(true) {
            anyhow::bail!("coordinator did not accept the ordinary assignment acknowledgement");
        }
        let acknowledged_at = response
            .get("acknowledged_at")
            .and_then(Value::as_str)
            .filter(|value| !value.is_empty() && value.len() <= 80)
            .context("coordinator ACK must contain a nonempty acknowledged_at timestamp")?;
        chrono::DateTime::parse_from_rfc3339(acknowledged_at)
            .context("coordinator acknowledged_at must be RFC3339")?;
        Ok(response)
    }

    pub async fn cancellation_observed(
        &self,
        identity: &Identity,
        assignment: &crate::wire::Assignment,
        reason: &str,
    ) -> Result<Value> {
        let mut body = assignment.envelope(
            &Uuid::new_v4().to_string(),
            &identity.node_id,
            &identity.installation_id,
        );
        body.insert("accepted".into(), json!(false));
        body.insert("acknowledgement".into(), json!("cancelled"));
        body.insert("cancellation".into(), json!(true));
        body.insert("cancel_requested".into(), json!(true));
        body.insert("cancel_acknowledged".into(), json!(true));
        body.insert(
            "reason".into(),
            json!(reason.chars().take(1000).collect::<String>()),
        );
        self.request(
            "/api/v1/nodes/acknowledge",
            Value::Object(std::mem::take(&mut body)),
            Some(identity.token()?),
            15,
        )
        .await
    }

    /// Report one bounded, sanitized activity summary (and optional incremental
    /// budget usage) to `/api/v1/nodes/events`. The caller is responsible for
    /// never including raw tool input, thought text or secrets in `summary`.
    pub async fn event(
        &self,
        identity: &Identity,
        assignment: &crate::wire::Assignment,
        kind: &str,
        summary: &str,
        usage: Option<&loom_protocol::BudgetUsage>,
    ) -> Result<Value> {
        if summary.is_empty() || summary.len() > 8000 {
            bail!("activity summary must be a bounded nonempty string");
        }
        let mut body = assignment.envelope(
            &Uuid::new_v4().to_string(),
            &identity.node_id,
            &identity.installation_id,
        );
        body.insert("ticket_id".into(), json!(assignment.ticket_id));
        body.insert("assignment_id".into(), json!(assignment.id));
        body.insert("lease_epoch".into(), json!(assignment.lease_epoch));
        body.insert("sender".into(), json!("worker"));
        body.insert("kind".into(), json!(kind.chars().take(40).collect::<String>()));
        body.insert("activity".into(), json!(summary.chars().take(8000).collect::<String>()));
        body.insert("content".into(), json!(summary.chars().take(8000).collect::<String>()));
        if let Some(usage) = usage {
            body.insert("usage".into(), serde_json::to_value(usage)?);
        }
        let response: Value = self
            .request(
                "/api/v1/nodes/events",
                Value::Object(body),
                Some(identity.token()?),
                15,
            )
            .await?;
        if response.get("accepted").and_then(Value::as_bool) != Some(true) {
            bail!("coordinator did not accept the activity event");
        }
        Ok(response)
    }

    pub(crate) async fn issue_direct_offer(
        &self,
        identity: &Identity,
        assignment: &crate::wire::Assignment,
    ) -> Result<Value> {
        let mut body = assignment.envelope(
            &Uuid::new_v4().to_string(),
            &identity.node_id,
            &identity.installation_id,
        );
        body.insert(
            "artifact_id".into(),
            assignment.raw["artifact_input"]["artifact_ref"]["artifact_id"].clone(),
        );
        self.request(
            "/api/v1/nodes/direct-offers",
            Value::Object(body),
            Some(identity.token()?),
            15,
        )
        .await
        .map_err(|error| {
            if let Some(http) = error.downcast_ref::<HttpError>() {
                if http.status.is_some_and(|status| {
                    status.is_client_error()
                        && status != StatusCode::REQUEST_TIMEOUT
                        && status != StatusCode::TOO_MANY_REQUESTS
                }) {
                    // A direct-scope denial is evidence-only. It needs a durable
                    // Unknown for reconciliation, not a second ordinary operation
                    // or another immediate source acquisition.
                    return HttpError {
                        status: http.status,
                        message: "direct offer/scope was not currently authorized".into(),
                        retryable: false,
                        code: http.code.clone(),
                        auth_kind: http.auth_kind.clone(),
                    }
                    .into();
                }
            }
            error
        })
    }

    async fn request<T: serde::de::DeserializeOwned>(
        &self,
        path: &str,
        body: Value,
        token: Option<&str>,
        timeout: u64,
    ) -> Result<T> {
        let response = self.request_raw(path, body, token, timeout).await?;
        serde_json::from_value(response)
            .context("coordinator response fields are incompatible with loom.node.v1 client")
    }

    async fn request_raw(
        &self,
        path: &str,
        body: Value,
        token: Option<&str>,
        timeout: u64,
    ) -> Result<Value> {
        let url = self
            .base
            .join(path)
            .context("invalid coordinator API route")?;
        let mut request = self
            .http
            .post(url)
            .timeout(Duration::from_secs(timeout))
            .header(header::ACCEPT, "application/json")
            .json(&body);
        if let Some(token) = token {
            request = request.bearer_auth(token);
        }
        let response = request.send().await.map_err(|error| HttpError {
            status: error.status(),
            message: sanitize_http_error("coordinator request failed", &error),
            retryable: true,
            code: None,
            auth_kind: AuthFailureKind::Other,
        })?;
        let status = response.status();
        // reqwest's bytes limit is bounded after headers and errors are sanitized;
        // the center independently caps the assignment and inline artifact sizes.
        let bytes = response.bytes().await.map_err(|error| HttpError {
            status: Some(status),
            message: sanitize_http_error("cannot read coordinator response", &error),
            retryable: true,
            code: None,
            auth_kind: AuthFailureKind::Other,
        })?;
        if bytes.len() > 2 * 1024 * 1024 {
            bail!(HttpError {
                status: Some(status),
                message: "coordinator response exceeds 2 MiB".to_owned(),
                retryable: false,
                code: None,
                auth_kind: AuthFailureKind::Other,
            });
        }
        let value: Value = if bytes.is_empty() {
            Value::Null
        } else {
            serde_json::from_slice(&bytes).map_err(|_| HttpError {
                status: Some(status),
                message: "coordinator response is not JSON".to_owned(),
                retryable: status.is_server_error(),
                code: None,
                auth_kind: AuthFailureKind::Other,
            })?
        };
        if !status.is_success() {
            let code = value["error"]["code"].as_str().unwrap_or("http_error");
            let message = value["error"]["message"]
                .as_str()
                .unwrap_or("coordinator rejected request");
            let auth_kind = classify_auth_failure(status, code);
            return Err(HttpError {
                status: Some(status),
                message: format!(
                    "HTTP {status} {code}: {}",
                    message.chars().take(1000).collect::<String>()
                ),
                retryable: status == StatusCode::REQUEST_TIMEOUT
                    || status == StatusCode::TOO_MANY_REQUESTS
                    || status.is_server_error()
                    // This is not a Grant/lease denial: this assignment must first
                    // receive its ordinary admission. Keep the immutable local
                    // evidence queued while poll revalidates the same current
                    // Assignment, instead of holding its Report forever and
                    // letting an unrelated pending stop take the recovery order.
                    || code == "assignment_unadmitted",
                code: (code != "http_error").then(|| code.to_owned()),
                auth_kind,
            }
            .into());
        }
        Ok(value)
    }
}

/// One heartbeat's optional discovery + ACP Worker snapshots. Empty vectors
/// serialize exactly like the legacy bare deterministic heartbeat.
#[derive(Clone, Debug, Default)]
pub struct HeartbeatPayload {
    pub project_roots: Value,
    pub discovered_workspaces: Vec<loom_protocol::DiscoveredWorkspaceWire>,
    pub detected_agents: Vec<loom_protocol::DetectedAcpAgentWire>,
    pub acp_workers: Vec<WorkerSnapshot>,
}

pub fn capabilities() -> Vec<Capability> {
    vec![
        Capability {
            ticket_kind: TicketKind::ReadSummary,
            permission: Permission::Read,
        },
        Capability {
            ticket_kind: TicketKind::EditFile,
            permission: Permission::Write,
        },
        Capability {
            ticket_kind: TicketKind::ModelDescriptor,
            permission: Permission::Read,
        },
    ]
}
pub fn worker(status: NodeStatus) -> WorkerSnapshot {
    WorkerSnapshot {
        worker_id: loom_protocol::WorkerId::parse("default").expect("fixed worker id"),
        harness_kind: loom_protocol::HarnessKind::parse("bare-rust-deterministic")
            .expect("fixed harness"),
        profile_id: loom_protocol::ProfileId::parse("isolated").expect("fixed profile"),
        status,
        capabilities: capabilities(),
        observed_at: chrono::Utc::now(),
        supported_effects: vec!["file.replace".to_owned()],
    }
}
/// Classify one failed HTTP response. A node-level revocation is exactly HTTP
/// 401 or a 403 bearing a node-level code. Any other 403 (for example
/// `stale_lease`, `assignment_owner`, `artifact_lineage`, `project_scope`) is
/// per-assignment fencing and must never erase the token or stop the host.
pub fn classify_auth_failure(status: StatusCode, code: &str) -> AuthFailureKind {
    if status == StatusCode::UNAUTHORIZED {
        return AuthFailureKind::InstallationRevoked {
            code: (code != "http_error").then(|| code.to_owned()),
        };
    }
    if status == StatusCode::FORBIDDEN {
        if NODE_LEVEL_FORBIDDEN_CODES.contains(&code) {
            return AuthFailureKind::InstallationRevoked {
                code: Some(code.to_owned()),
            };
        }
        return AuthFailureKind::AssignmentFenced {
            code: (code != "http_error").then(|| code.to_owned()),
        };
    }
    AuthFailureKind::Other
}

fn sanitize_http_error(prefix: &str, error: &reqwest::Error) -> String {
    let kind = if error.is_timeout() {
        "timed out"
    } else if error.is_connect() {
        "connection failed"
    } else {
        "transport error"
    };
    format!("{prefix}: {kind}")
}
