use crate::api::*;
use axum::{extract::State as AppState, Json};
use loom_protocol::{BudgetPolicy, PlannerMode};
use serde::Deserialize;
use serde_json::{json, Value};
use std::collections::BTreeMap;

fn strict_json<T: serde::de::DeserializeOwned>(
    input: Result<Json<T>, axum::extract::rejection::JsonRejection>,
    domain: &'static str,
) -> ApiResult<T> {
    input.map(|Json(value)| value).map_err(|error| {
        ApiError::bad(format!(
            "{domain} schema, duplicate identity fields, unknown fields or value types are invalid: {error}"
        ))
    })
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct CreateConversationInput {
    title: Option<String>,
    default_project_id: Option<String>,
}

pub(crate) async fn create_conversation_route(
    AppState(state): AppState<Arc<State>>,
    input: Result<Json<CreateConversationInput>, axum::extract::rejection::JsonRejection>,
) -> ApiResult<Json<Value>> {
    let input = strict_json(input, "Conversation")?;
    if input
        .default_project_id
        .as_ref()
        .is_some_and(|project| project.is_empty() || project.len() > 160)
    {
        return Err(ApiError::bad(
            "default_project_id must be a bounded registered Project ID",
        ));
    }
    Ok(Json(crate::dispatch::create_conversation(
        &mut *state.lock()?,
        input.title.as_deref(),
        input.default_project_id.as_deref(),
    )?))
}

pub(crate) async fn conversations(AppState(state): AppState<Arc<State>>) -> ApiResult<Json<Value>> {
    Ok(Json(crate::dispatch::list_conversations(&*state.lock()?)?))
}

pub(crate) async fn conversation(
    AppState(state): AppState<Arc<State>>,
    axum::extract::Path(id): axum::extract::Path<String>,
) -> ApiResult<Json<Value>> {
    Ok(Json(crate::dispatch::conversation_detail(
        &*state.lock()?,
        &id,
    )?))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct UpdateConversationInput {
    title: Option<String>,
    status: Option<String>,
    #[serde(default, deserialize_with = "deserialize_present_option")]
    default_project_id: Option<Option<String>>,
}

/// Distinguish an omitted `default_project_id` (`None`) from an explicit JSON
/// `null` (`Some(None)`, which clears the conversation's default project).
fn deserialize_present_option<'de, D>(deserializer: D) -> Result<Option<Option<String>>, D::Error>
where
    D: serde::Deserializer<'de>,
{
    Option::<String>::deserialize(deserializer).map(Some)
}

pub(crate) async fn update_conversation_route(
    AppState(state): AppState<Arc<State>>,
    axum::extract::Path(id): axum::extract::Path<String>,
    input: Result<Json<UpdateConversationInput>, axum::extract::rejection::JsonRejection>,
) -> ApiResult<Json<Value>> {
    let input = strict_json(input, "Conversation update")?;
    if input.title.is_none() && input.status.is_none() && input.default_project_id.is_none() {
        return Err(ApiError::bad(
            "Conversation update requires at least one of title, status or default_project_id",
        ));
    }
    let project = input
        .default_project_id
        .as_ref()
        .map(|value| value.as_deref());
    Ok(Json(crate::dispatch::update_conversation(
        &mut *state.lock()?,
        &id,
        input.title.as_deref(),
        input.status.as_deref(),
        project,
    )?))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct MessageInput {
    content: String,
    project_id: Option<String>,
    #[serde(default)]
    planner_mode: PlannerMode,
}

pub(crate) async fn conversation_message(
    AppState(state): AppState<Arc<State>>,
    axum::extract::Path(id): axum::extract::Path<String>,
    input: Result<Json<MessageInput>, axum::extract::rejection::JsonRejection>,
) -> ApiResult<Json<Value>> {
    let input = strict_json(input, "Message")?;
    if input
        .project_id
        .as_ref()
        .is_some_and(|project| project.trim().is_empty() || project.len() > 160)
    {
        return Err(ApiError::bad(
            "project_id must be a bounded registered Project ID",
        ));
    }
    Ok(Json(
        crate::dispatch::post_message(
            state,
            &id,
            &input.content,
            input.project_id.as_deref(),
            input.planner_mode,
        )
        .await?
        .response,
    ))
}

/// Minimal `Stream` adapter over the bounded mpsc channel so no new third-party
/// crate is required for `axum::response::sse::Sse`.
pub(crate) struct StreamChannelReceiver(
    tokio::sync::mpsc::Receiver<Result<axum::response::sse::Event, std::convert::Infallible>>,
);

impl futures_core::Stream for StreamChannelReceiver {
    type Item = Result<axum::response::sse::Event, std::convert::Infallible>;

    fn poll_next(
        mut self: std::pin::Pin<&mut Self>,
        cx: &mut std::task::Context<'_>,
    ) -> std::task::Poll<Option<Self::Item>> {
        self.0.poll_recv(cx)
    }
}

/// SSE streaming twin of `conversation_message`: validates the input and the
/// conversation state up front (so invalid requests still see the same JSON
/// error status codes), then returns a `text/event-stream` response driven by
/// `dispatch::run_message_stream` over a bounded mpsc channel (capacity 64,
/// converted to SSE events inside the driver task).
type StreamSseBody =
    axum::response::sse::Sse<axum::response::sse::KeepAliveStream<StreamChannelReceiver>>;

pub(crate) async fn conversation_message_stream(
    AppState(state): AppState<Arc<State>>,
    headers: axum::http::HeaderMap,
    axum::extract::Path(id): axum::extract::Path<String>,
    input: Result<Json<MessageInput>, axum::extract::rejection::JsonRejection>,
) -> ApiResult<StreamSseBody> {
    let accept = headers
        .get(axum::http::header::ACCEPT)
        .and_then(|value| value.to_str().ok())
        .map(str::to_owned);
    let input = strict_json(input, "Message")?;
    if input
        .project_id
        .as_ref()
        .is_some_and(|project| project.trim().is_empty() || project.len() > 160)
    {
        return Err(ApiError::bad(
            "project_id must be a bounded registered Project ID",
        ));
    }
    if input.content.trim().is_empty() || input.content.len() > 16_000 {
        return Err(ApiError::bad(
            "content must be nonempty and at most 16000 bytes",
        ));
    }
    {
        // An archived Conversation stays readable and sendable: the write
        // transaction auto-restores it to `active` with an audit row. Only a
        // missing Conversation is rejected here so the SSE error keeps its 404.
        let store = state.lock()?;
        let exists = !store
            .query("SELECT id FROM conversations WHERE id=?1", [&id])?
            .is_empty();
        if !exists {
            return Err(ApiError::missing("Conversation not found"));
        }
    }
    // The first message of a placeholder-titled conversation commits the user
    // turn before the SSE response starts emitting so `turn_started` carries the
    // authoritative Turn + derived title ahead of every delta. Live interaction
    // is detected like Axum/SSE clients (`Accept: text/event-stream` or
    // `text/html`); non-live requests (handles held before reading the body)
    // skip the pre-commit and let the background task commit exactly once.
    let pre_commit_turn = {
        let wants_stream = accept
            .as_deref()
            .is_none_or(|value| value.contains("text/event-stream") || value.contains("text/html"));
        let store = state.lock()?;
        let conversation = store
            .query("SELECT title FROM conversations WHERE id=?1", [&id])?
            .into_iter()
            .next()
            .ok_or_else(|| ApiError::missing("Conversation not found"))?;
        let placeholder = conversation["title"]
            .as_str()
            .is_some_and(|title| title == "新会话" || title == "主会话");
        let no_user_turns = store
            .query(
                "SELECT COUNT(*) AS n FROM conversation_turns WHERE conversation_id=?1 AND role='user'",
                [&id],
            )?
            .first()
            .and_then(|row| row["n"].as_i64())
            .unwrap_or(0)
            == 0;
        drop(store);
        wants_stream && placeholder && no_user_turns
    };
    let pre_committed_turn = if pre_commit_turn {
        match crate::dispatch::precommit_stream_user_turn(
            &state,
            &id,
            input.content.trim(),
            input.project_id.as_deref(),
        ) {
            Ok(Some(turn)) => Some(turn),
            Ok(None) => None,
            Err(error) => return Err(error),
        }
    } else {
        None
    };
    let (sender, receiver) = tokio::sync::mpsc::channel(64);
    let (value_sender, mut value_receiver) = tokio::sync::mpsc::channel::<Value>(64);
    let state_clone = state.clone();
    let conversation_id = id.clone();
    tokio::spawn(async move {
        let bridge = tokio::spawn(async move {
            while let Some(message) = value_receiver.recv().await {
                let event_name = message["event"].as_str().unwrap_or("message").to_owned();
                let data = message["data"].to_string();
                if sender
                    .send(Ok(axum::response::sse::Event::default()
                        .event(event_name)
                        .data(data)))
                    .await
                    .is_err()
                {
                    break;
                }
            }
        });
        crate::dispatch::run_message_stream(
            state_clone,
            conversation_id,
            input.content,
            input.project_id,
            input.planner_mode,
            pre_committed_turn,
            value_sender,
        )
        .await;
        let _ = bridge.await;
    });
    Ok(
        axum::response::sse::Sse::new(StreamChannelReceiver(receiver)).keep_alive(
            axum::response::sse::KeepAlive::new()
                .interval(std::time::Duration::from_secs(15))
                .text("keep-alive"),
        ),
    )
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct StageOverrideInput {
    budget_policy: BudgetPolicy,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct ApproveInput {
    expected_revision: i64,
    approve_execution: bool,
    provision_missing_authorizations: bool,
    #[serde(default)]
    ephemeral_grant: bool,
    #[serde(default)]
    stage_overrides: BTreeMap<String, StageOverrideInput>,
}

pub(crate) async fn approve_dispatch_run(
    AppState(state): AppState<Arc<State>>,
    axum::extract::Path((conversation, run)): axum::extract::Path<(String, String)>,
    input: Result<Json<ApproveInput>, axum::extract::rejection::JsonRejection>,
) -> ApiResult<Json<Value>> {
    let input = strict_json(input, "Dispatch approval")?;
    let overrides = input
        .stage_overrides
        .into_iter()
        .map(|(stage_id, update)| {
            loom_protocol::StageId::parse(&stage_id)?;
            update.budget_policy.validate()?;
            Ok(crate::dispatch::StageOverride {
                stage_id,
                budget_policy: update.budget_policy,
            })
        })
        .collect::<Result<Vec<_>, ApiError>>()?;
    let response = crate::dispatch::approve_run_with_grant(
        &mut *state.lock()?,
        &conversation,
        &run,
        input.expected_revision,
        input.approve_execution,
        input.provision_missing_authorizations,
        input.ephemeral_grant,
        &overrides,
    )?;
    state.work_changed.notify_waiters();
    state.work_changed.notify_one();
    Ok(Json(response))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct DiscardInput {
    expected_revision: Option<i64>,
}

pub(crate) async fn discard_dispatch_run(
    AppState(state): AppState<Arc<State>>,
    axum::extract::Path((conversation, run)): axum::extract::Path<(String, String)>,
    body: axum::body::Bytes,
) -> ApiResult<Json<Value>> {
    let input: DiscardInput = if body.is_empty() {
        DiscardInput {
            expected_revision: None,
        }
    } else {
        serde_json::from_slice(&body)
            .map_err(|_| ApiError::bad("Discard accepts only expected_revision"))?
    };
    Ok(Json(crate::dispatch::discard_run(
        &mut *state.lock()?,
        &conversation,
        &run,
        input.expected_revision,
    )?))
}

pub(crate) async fn cancel_dispatch_run(
    AppState(state): AppState<Arc<State>>,
    axum::extract::Path((conversation, run)): axum::extract::Path<(String, String)>,
    body: axum::body::Bytes,
) -> ApiResult<Json<Value>> {
    if !body.is_empty() {
        let input: Value = serde_json::from_slice(&body)
            .map_err(|_| ApiError::bad("Cancel accepts an empty JSON object"))?;
        if !input.as_object().is_some_and(|object| object.is_empty()) {
            return Err(ApiError::bad("Cancel accepts an empty JSON object"));
        }
    }
    let response = crate::dispatch::cancel_run(&mut *state.lock()?, &conversation, &run)?;
    state.work_changed.notify_waiters();
    state.work_changed.notify_one();
    Ok(Json(json!({"dispatch":response})))
}

#[cfg(test)]
mod tests {
    use crate::api::{router, State};
    use axum::{
        body::{to_bytes, Body},
        http::{header, Method, Request, StatusCode},
        routing::Router,
    };
    use base64::{engine::general_purpose::STANDARD, Engine as _};
    use rusqlite::params;
    use serde_json::{json, Value};
    use std::sync::{Arc, Mutex};
    use tower::ServiceExt;

    pub(super) const CLIENT: &str = "wave2-client-token-0123456789";
    const NODE_TOKEN: &str = "wave2-node-token-012345678901";
    pub(super) const PROJECT: &str = "project-wave2";

    pub(super) struct Fixture {
        pub(super) _directory: tempfile::TempDir,
        pub(super) state: Arc<State>,
        pub(super) app: Router,
        pub(super) dsh: String,
        pub(super) gemini: String,
    }

    fn with_store(directory: &tempfile::TempDir) -> Arc<State> {
        let store = crate::store::Store::open(directory.path().join("store")).unwrap();
        Arc::new(State {
            store: Arc::new(Mutex::new(store)),
            bootstrap_token: CLIENT.into(),
            bootstrap_token_written: false,
            web_dir: None,
            work_changed: Arc::new(tokio::sync::Notify::new()),
        })
    }

    pub(super) fn fixture() -> Fixture {
        let directory = tempfile::tempdir().unwrap();
        let state = with_store(&directory);
        let dsh = "a".repeat(64);
        let gemini = "b".repeat(64);
        {
            let store = state.store.lock().unwrap();
            store
                .set_setting("client_token_hash", &crate::store::hash(CLIENT))
                .unwrap();
            let at = crate::now();
            store.conn().execute(
                "INSERT INTO projects(id,name,root,mode,version,created_at,inventory) VALUES(?1,'Wave 2 fixture','/declared/wave2','read_write',1,?2,'{}')",
                params![PROJECT, at],
            ).unwrap();
            for (node, installation, harness, worker, capabilities, models) in [
                (
                    &dsh,
                    "install-dsh",
                    "dsh-host",
                    "dsh-worker",
                    json!(["read_summary", "edit_file", "dsh_agent_turn"]),
                    json!([]),
                ),
                (
                    &gemini,
                    "install-gemini",
                    "gemini",
                    "gemini-worker",
                    json!(["model_text"]),
                    json!([{"provider":"gemini","model":"gemini-2.5-flash"}]),
                ),
            ] {
                store.conn().execute(
                    "INSERT INTO nodes(id,installation_id,public_key,token_hash,status,capabilities,workers,inventory,registered_at,last_heartbeat) VALUES(?1,?2,'public',?3,'online',?4,?5,?6,?7,?7)",
                    params![node, installation, crate::store::hash(NODE_TOKEN), capabilities.to_string(), json!([{"worker_id":worker,"harness_kind":harness,"status":"online"}]).to_string(), json!({"project_roots":{PROJECT:"/declared/wave2"},"model_catalog":{"models":models}}).to_string(), at],
                ).unwrap();
            }
        }
        let app = router(state.clone());
        Fixture {
            _directory: directory,
            state,
            app,
            dsh,
            gemini,
        }
    }

    async fn call(
        app: &Router,
        method: Method,
        path: &str,
        token: Option<&str>,
        body: Value,
    ) -> (StatusCode, Value) {
        let mut request = Request::builder()
            .method(method)
            .uri(path)
            .header(header::CONTENT_TYPE, "application/json");
        if let Some(token) = token {
            request = request.header(header::AUTHORIZATION, format!("Bearer {token}"));
        }
        let response = app
            .clone()
            .oneshot(request.body(Body::from(body.to_string())).unwrap())
            .await
            .unwrap();
        let status = response.status();
        let bytes = to_bytes(response.into_body(), 2 * 1024 * 1024)
            .await
            .unwrap();
        let value = if bytes.is_empty() {
            Value::Null
        } else {
            serde_json::from_slice(&bytes).unwrap()
        };
        (status, value)
    }

    async fn post(app: &Router, path: &str, body: Value) -> (StatusCode, Value) {
        call(app, Method::POST, path, Some(CLIENT), body).await
    }

    async fn node_post(fixture: &Fixture, path: &str, body: Value) -> (StatusCode, Value) {
        call(&fixture.app, Method::POST, path, Some(NODE_TOKEN), body).await
    }

    async fn proposal(fixture: &Fixture, content: &str) -> (String, String) {
        let (status, created) = post(
            &fixture.app,
            "/api/v1/conversations",
            json!({"title":"Wave 2","default_project_id":PROJECT}),
        )
        .await;
        assert_eq!(status, StatusCode::OK, "{created}");
        let conversation = created["conversation"]["id"].as_str().unwrap().to_owned();
        let (status, response) = post(
            &fixture.app,
            &format!("/api/v1/conversations/{conversation}/messages"),
            json!({"content":content,"planner_mode":"capability_heuristic"}),
        )
        .await;
        assert_eq!(status, StatusCode::OK, "{response}");
        let run = response["result"]["dispatch_run"]["id"]
            .as_str()
            .unwrap()
            .to_owned();
        (conversation, run)
    }

    fn counts(fixture: &Fixture) -> (i64, i64, i64, i64, i64, i64) {
        let store = fixture.state.store.lock().unwrap();
        let values = store.query(
            "SELECT (SELECT COUNT(*) FROM grants) AS grants,(SELECT COUNT(*) FROM project_bindings) AS bindings,(SELECT COUNT(*) FROM tickets) AS tickets,(SELECT COUNT(*) FROM assignments) AS assignments,(SELECT COUNT(*) FROM effects) AS effects,(SELECT COUNT(*) FROM audits) AS audits",
            [],
        ).unwrap();
        (
            values[0]["grants"].as_i64().unwrap(),
            values[0]["bindings"].as_i64().unwrap(),
            values[0]["tickets"].as_i64().unwrap(),
            values[0]["assignments"].as_i64().unwrap(),
            values[0]["effects"].as_i64().unwrap(),
            values[0]["audits"].as_i64().unwrap(),
        )
    }

    async fn approve(fixture: &Fixture, conversation: &str, run: &str) -> (StatusCode, Value) {
        post(
            &fixture.app,
            &format!("/api/v1/conversations/{conversation}/runs/{run}/approve"),
            json!({"expected_revision":1,"approve_execution":true,"provision_missing_authorizations":true,"stage_overrides":{"analyze":{"budget_policy":{"max_tokens_per_ticket":256,"max_tool_turns":2,"max_retries":0,"max_cost_per_ticket":"0.01"}}}}),
        ).await
    }

    async fn approve_single_stage(
        fixture: &Fixture,
        conversation: &str,
        run: &str,
        stage_id: &str,
        ephemeral: bool,
    ) -> (StatusCode, Value) {
        let mut overrides = serde_json::Map::new();
        overrides.insert(
            stage_id.to_owned(),
            json!({"budget_policy": {"max_tokens_per_ticket": 256, "max_tool_turns": 2, "max_retries": 0, "max_cost_per_ticket": "0.01"}}),
        );
        let mut body = json!({
            "expected_revision": 1,
            "approve_execution": true,
            "provision_missing_authorizations": true,
            "stage_overrides": Value::Object(overrides)
        });
        if ephemeral {
            body["ephemeral_grant"] = json!(true);
        }
        post(
            &fixture.app,
            &format!("/api/v1/conversations/{conversation}/runs/{run}/approve"),
            body,
        )
        .await
    }

    fn node_body(node: &str, installation: &str, request_id: &str) -> Value {
        json!({"protocol":"loom.node.v1","node_id":node,"installation_id":installation,"request_id":request_id,"wait_seconds":0})
    }

    async fn poll(fixture: &Fixture, node: &str, installation: &str, nonce: &str) -> Value {
        let (status, response) = node_post(
            fixture,
            "/api/v1/nodes/assignments/poll",
            node_body(node, installation, nonce),
        )
        .await;
        assert_eq!(status, StatusCode::OK, "{nonce}: {response}");
        response["assignment"].clone()
    }

    async fn acknowledge(fixture: &Fixture, assignment: &Value, installation: &str, nonce: &str) {
        let mut body = node_body(assignment["node_id"].as_str().unwrap(), installation, nonce);
        for field in ["ticket_id", "assignment_id", "lease_epoch"] {
            body[field] = assignment[field].clone();
        }
        let (status, response) = node_post(fixture, "/api/v1/nodes/acknowledge", body).await;
        assert_eq!(status, StatusCode::OK, "{response}");
        assert_eq!(response["accepted"], true);
    }

    fn upload_body(
        assignment: &Value,
        installation: &str,
        nonce: &str,
        artifact_id: &str,
        text: &str,
        parents: Value,
        artifact_refs: Value,
    ) -> Value {
        let _ = installation;
        let mut body = node_body(
            assignment["node_id"].as_str().unwrap(),
            assignment["installation_id"].as_str().unwrap(),
            nonce,
        );
        body["ticket_id"] = assignment["ticket_id"].clone();
        body["assignment_id"] = assignment["assignment_id"].clone();
        body["lease_epoch"] = assignment["lease_epoch"].clone();
        body["bytes_base64"] = json!(STANDARD.encode(text.as_bytes()));
        let mut metadata = json!({
            "artifact_id":artifact_id,
            "name":"result.md",
            "media_type":"text/markdown",
            "size_bytes":text.len(),
            "sha256":crate::sha256(text)
        });
        if !parents.is_null() {
            metadata["parents"] = parents;
        }
        if !artifact_refs.is_null() {
            metadata["artifact_refs"] = artifact_refs;
        }
        body["metadata"] = metadata;
        body
    }

    async fn complete_text(
        fixture: &Fixture,
        assignment: &Value,
        nonce: &str,
        artifact_id: &str,
        text: &str,
        parents: Value,
        artifact_refs: Value,
    ) -> (StatusCode, Value) {
        acknowledge(
            fixture,
            assignment,
            assignment["installation_id"].as_str().unwrap(),
            &format!("ack-{nonce}"),
        )
        .await;
        let (status, response) = node_post(
            fixture,
            "/api/v1/nodes/artifacts",
            upload_body(
                assignment,
                assignment["installation_id"].as_str().unwrap(),
                &format!("upload-{nonce}"),
                artifact_id,
                text,
                parents,
                artifact_refs,
            ),
        )
        .await;
        assert_eq!(status, StatusCode::OK, "{response}");
        let (status, response) = node_post(
            fixture,
            "/api/v1/nodes/reports",
            json!({
                "protocol":"loom.node.v1","node_id":assignment["node_id"],"installation_id":assignment["installation_id"],
                "request_id":format!("report-{nonce}"),"ticket_id":assignment["ticket_id"],"assignment_id":assignment["assignment_id"],
                "lease_epoch":assignment["lease_epoch"],"state":"succeeded","summary":"Verified test output",
                "artifact_ids":[artifact_id],"evidence":[]
            }),
        )
        .await;
        (status, response)
    }

    #[tokio::test]
    async fn authenticated_proposals_capability_reports_revision_and_cross_run_guards() {
        let fixture = fixture();
        let unauthenticated = call(
            &fixture.app,
            Method::GET,
            "/api/v1/conversations",
            None,
            json!({}),
        )
        .await;
        assert_eq!(unauthenticated.0, StatusCode::UNAUTHORIZED);
        let (conversation, run) =
            proposal(&fixture, "读取 README.md 后请 Gemini 从架构角度分析风险").await;
        let before = counts(&fixture);
        assert_eq!(before.0, 0);
        assert_eq!(before.1, 0);
        assert_eq!(before.2, 0);
        assert_eq!(before.3, 0);
        assert_eq!(before.4, 0);
        let detail = call(
            &fixture.app,
            Method::GET,
            &format!("/api/v1/conversations/{conversation}"),
            Some(CLIENT),
            json!({}),
        )
        .await
        .1;
        assert_eq!(detail["turns"].as_array().unwrap().len(), 2);
        assert_eq!(detail["runs"][0]["status"], "proposed");
        assert_eq!(detail["runs"][0]["stages"][1]["kind"], "model_text");
        let (status, _) = post(
            &fixture.app,
            &format!("/api/v1/conversations/{conversation}/messages"),
            json!({"content":"现在有哪些机器在线？各自有哪些能力？"}),
        )
        .await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(counts(&fixture), before);
        let (other, _) = proposal(&fixture, "读取并总结项目结构").await;
        let wrong = post(
            &fixture.app,
            &format!("/api/v1/conversations/{other}/runs/{run}/approve"),
            json!({"expected_revision":1,"approve_execution":true,"provision_missing_authorizations":true}),
        )
        .await;
        assert_eq!(wrong.0, StatusCode::NOT_FOUND);
        let revision = post(
            &fixture.app,
            &format!("/api/v1/conversations/{conversation}/runs/{run}/approve"),
            json!({"expected_revision":2,"approve_execution":true,"provision_missing_authorizations":true}),
        )
        .await;
        assert_eq!(revision.0, StatusCode::CONFLICT);
        let discarded = post(
            &fixture.app,
            &format!("/api/v1/conversations/{conversation}/runs/{run}/discard"),
            json!({"expected_revision":1}),
        )
        .await;
        assert_eq!(discarded.0, StatusCode::OK);
        assert_eq!(counts(&fixture).2, before.2);
        let terminal = post(
            &fixture.app,
            &format!("/api/v1/conversations/{conversation}/runs/{run}/discard"),
            json!({}),
        )
        .await;
        assert_eq!(terminal.0, StatusCode::CONFLICT);
    }

    #[tokio::test]
    async fn offline_revoked_and_undeclared_roots_rollback_every_authority_and_ticket() {
        for fault in ["offline", "revoked_grant", "missing_root", "read_only"] {
            let fixture = fixture();
            if fault == "revoked_grant" {
                let binding = post(
                    &fixture.app,
                    "/api/v1/project-bindings",
                    json!({"project_id":PROJECT,"node_id":fixture.dsh,"installation_id":"install-dsh","worker_id":"dsh-worker","root_scope":"/declared/wave2"}),
                ).await.1;
                let grant = post(
                    &fixture.app,
                    "/api/v1/grants",
                    json!({"project_id":PROJECT,"node_id":fixture.dsh,"installation_id":"install-dsh","worker_id":"dsh-worker","project_binding_id":binding["id"],"operations":["read"]}),
                ).await.1;
                let revoked = post(
                    &fixture.app,
                    &format!(
                        "/api/v1/grants/{}/revoke",
                        grant["grant"]["id"].as_str().unwrap()
                    ),
                    json!({}),
                )
                .await;
                assert_eq!(revoked.0, StatusCode::OK);
            }
            let (conversation, run) =
                proposal(&fixture, "读取项目结构，然后交给 Gemini 分析").await;
            {
                let store = fixture.state.store.lock().unwrap();
                match fault {
                    "offline" => {
                        store
                            .conn()
                            .execute(
                                "UPDATE nodes SET status='offline' WHERE id=?1",
                                [&fixture.dsh],
                            )
                            .unwrap();
                    }
                    "missing_root" => {
                        store.conn().execute("UPDATE nodes SET inventory=json_remove(inventory,'$.project_roots') WHERE id=?1",[&fixture.dsh]).unwrap();
                    }
                    "read_only" => {
                        store
                            .conn()
                            .execute(
                                "UPDATE projects SET mode='read_only' WHERE id=?1",
                                [PROJECT],
                            )
                            .unwrap();
                    }
                    _ => {}
                }
            }
            if fault == "read_only" {
                // Force an edit stage into the immutable proposal. This tests
                // provisioning's own boundary even if heuristics change wording.
                let store = fixture.state.store.lock().unwrap();
                store.conn().execute("UPDATE dispatch_stages SET kind='edit_file',depends_on_json='[]' WHERE run_id=?1 AND stage_id='read_local'",[&run]).unwrap();
                store.conn().execute("UPDATE dispatch_stages SET status='cancelled' WHERE run_id=?1 AND stage_id='analyze'",[&run]).unwrap();
            }
            let before = counts(&fixture);
            let provision = fault != "revoked_grant";
            let result = post(
                &fixture.app,
                &format!("/api/v1/conversations/{conversation}/runs/{run}/approve"),
                json!({"expected_revision":1,"approve_execution":true,"provision_missing_authorizations":provision}),
            ).await;
            assert_eq!(
                result.0,
                if fault == "read_only" {
                    StatusCode::FORBIDDEN
                } else {
                    StatusCode::CONFLICT
                },
                "{fault}: {result:?}"
            );
            let after = counts(&fixture);
            assert_eq!(after.0, before.0, "{fault}");
            assert_eq!(after.1, before.1, "{fault}");
            assert_eq!(after.2, before.2, "{fault}");
            assert_eq!(after.3, before.3, "{fault}");
            assert_eq!(after.4, before.4, "{fault}");
        }
    }

    #[tokio::test]
    async fn successful_report_emits_exact_upstream_once_and_restart_does_not_duplicate() {
        let fixture = fixture();
        let (conversation, run) =
            proposal(&fixture, "读取项目结构简报，然后交给 Gemini 分析改进清单").await;
        let (status, approved) = approve(&fixture, &conversation, &run).await;
        assert_eq!(status, StatusCode::OK, "{approved}");
        assert_eq!(counts(&fixture).2, 1);
        let root = poll(&fixture, &fixture.dsh, "install-dsh", "poll-root").await;
        assert_eq!(root["kind"], "read_summary");
        let upstream_id = uuid::Uuid::new_v4().to_string();
        let (status, response) = complete_text(
            &fixture,
            &root,
            "root-result",
            &upstream_id,
            "LOCAL VERIFIED SUMMARY",
            json!([]),
            Value::Null,
        )
        .await;
        assert_eq!(status, StatusCode::OK, "{response}");
        let child = poll(&fixture, &fixture.gemini, "install-gemini", "poll-child").await;
        assert_eq!(
            child["kind"], "model_text",
            "model_text must retain its real kind: {child}"
        );
        assert_eq!(
            child["model_binding"]["schema"],
            "loom.dispatch-model-text.v1"
        );
        assert_eq!(child["dispatch_model"], true);
        assert_eq!(child["budget_policy"]["max_tokens_per_ticket"], 256);
        let input = child["dispatch_input"].clone();
        assert_eq!(input["schema"], "loom.dispatch-upstream-input.v1");
        assert_eq!(input["upstream_artifacts"].as_array().unwrap().len(), 1);
        let reference = input["upstream_artifacts"][0]["artifact"].clone();
        assert_eq!(reference["artifact_id"], upstream_id);
        assert_eq!(reference["ticket_id"], root["ticket_id"]);
        assert_eq!(reference["assignment_id"], root["assignment_id"]);
        assert_eq!(reference["origin_node_id"], fixture.dsh);
        assert_eq!(reference["sha256"], crate::sha256("LOCAL VERIFIED SUMMARY"));
        assert_eq!(
            input["upstream_artifacts"][0]["content"]["text"],
            "LOCAL VERIFIED SUMMARY"
        );
        assert_eq!(child["model_binding"]["placement_grant_id"], Value::Null);

        acknowledge(&fixture, &child, "install-gemini", "ack-wrong-lineage").await;
        let mut wrong_reference = reference.clone();
        wrong_reference["sha256"] = json!(crate::sha256("familiar but wrong"));
        let wrong_id = uuid::Uuid::new_v4().to_string();
        let wrong = node_post(
            &fixture,
            "/api/v1/nodes/artifacts",
            upload_body(
                &child,
                "install-gemini",
                "wrong-lineage",
                &wrong_id,
                "GEMINI REPORT",
                json!([upstream_id]),
                json!([wrong_reference]),
            ),
        )
        .await;
        assert_eq!(wrong.0, StatusCode::FORBIDDEN, "{wrong:?}");
        let child_id = uuid::Uuid::new_v4().to_string();
        let (status, response) = complete_text(
            &fixture,
            &child,
            "child-result",
            &child_id,
            "GEMINI ANALYSIS",
            json!([upstream_id]),
            json!([reference]),
        )
        .await;
        assert_eq!(status, StatusCode::OK, "{response}");
        {
            let store = fixture.state.store.lock().unwrap();
            let run_row = store
                .query("SELECT status FROM dispatch_runs WHERE id=?1", [&run])
                .unwrap()[0]
                .clone();
            assert_eq!(run_row["status"], "succeeded");
            let artifact = store.get("artifacts", &child_id).unwrap().unwrap();
            assert_eq!(artifact["lineage"][0]["artifact_id"], upstream_id);
            assert_eq!(
                artifact["lineage"][0]["artifact_ref"]["ticket_id"],
                root["ticket_id"]
            );
            let tickets = store
                .query("SELECT * FROM tickets ORDER BY created_at,id", [])
                .unwrap();
            assert_eq!(tickets.len(), 2);
            for ticket in tickets {
                assert!(uuid::Uuid::parse_str(ticket["id"].as_str().unwrap()).is_ok());
            }
        }
        crate::dispatch::advance_all(&mut fixture.state.store.lock().unwrap()).unwrap();
        assert_eq!(counts(&fixture).2, 2);
        assert_eq!(counts(&fixture).3, 2);
        let baseline = counts(&fixture);
        drop(fixture.app);
        drop(fixture.state);
        let reopened = with_store(&fixture._directory);
        let reopened_app = router(reopened.clone());
        crate::dispatch::advance_all(&mut reopened.store.lock().unwrap()).unwrap();
        let detail = call(
            &reopened_app,
            Method::GET,
            &format!("/api/v1/conversations/{conversation}"),
            Some(CLIENT),
            json!({}),
        )
        .await
        .1;
        assert_eq!(detail["runs"][0]["status"], "succeeded");
        assert_eq!(baseline.2, 2);
        assert!(reopened.store.lock().unwrap().verify_audit().unwrap());
    }

    #[tokio::test]
    async fn dispatch_root_poll_has_a_bounded_cold_start_lease_without_changing_authority() {
        let fixture = fixture();
        let (conversation, run) =
            proposal(&fixture, "读取项目结构简报，然后交给 Gemini 分析改进清单").await;
        assert_eq!(
            approve(&fixture, &conversation, &run).await.0,
            StatusCode::OK
        );
        let before = {
            let store = fixture.state.store.lock().unwrap();
            store
                .query(
                    "SELECT id,digest,operations,project_binding_id FROM grants",
                    [],
                )
                .unwrap()
        };
        let root = poll(&fixture, &fixture.dsh, "install-dsh", "poll-cold-start").await;
        let expiry =
            chrono::DateTime::parse_from_rfc3339(root["lease_expires_at"].as_str().unwrap())
                .unwrap();
        let remaining = (expiry.with_timezone(&chrono::Utc) - chrono::Utc::now()).num_seconds();
        assert!(
            (118..=120).contains(&remaining),
            "dispatch cold-start Lease must be bounded at about 120 seconds, got {remaining}"
        );
        let after = {
            let store = fixture.state.store.lock().unwrap();
            store
                .query(
                    "SELECT id,digest,operations,project_binding_id FROM grants",
                    [],
                )
                .unwrap()
        };
        assert_eq!(after, before);
        assert_eq!(
            poll(
                &fixture,
                &fixture.gemini,
                "install-gemini",
                "poll-cold-child"
            )
            .await,
            Value::Null
        );
    }

    #[tokio::test]
    async fn every_unsuccessful_upstream_blocks_downstream_without_assignments() {
        for terminal in ["failed", "cancelled", "budget_exceeded", "reconciling"] {
            let fixture = fixture();
            let (conversation, run) = proposal(&fixture, "读取项目结构，再交给 Gemini 分析").await;
            assert_eq!(
                approve(&fixture, &conversation, &run).await.0,
                StatusCode::OK
            );
            let root = poll(
                &fixture,
                &fixture.dsh,
                "install-dsh",
                "poll-negative-parent",
            )
            .await;
            if terminal == "cancelled" {
                let cancelled = post(
                    &fixture.app,
                    &format!("/api/v1/conversations/{conversation}/runs/{run}/cancel"),
                    json!({}),
                )
                .await;
                assert_eq!(cancelled.0, StatusCode::OK, "{cancelled:?}");
                let (status, response) = node_post(
                    &fixture,
                    "/api/v1/nodes/reports",
                    json!({
                        "protocol":"loom.node.v1","node_id":root["node_id"],"installation_id":root["installation_id"],
                        "request_id":"report-negative-cancel","ticket_id":root["ticket_id"],"assignment_id":root["assignment_id"],
                        "lease_epoch":root["lease_epoch"],"state":"cancelled","summary":"Cancelled test","artifact_ids":[],"effects":[],"cancel_acknowledged":true
                    }),
                ).await;
                assert_eq!(status, StatusCode::OK, "{response}");
            } else if terminal == "failed" {
                acknowledge(&fixture, &root, "install-dsh", "ack-failed-parent").await;
                let (status, response) = node_post(
                    &fixture,
                    "/api/v1/nodes/reports",
                    json!({
                        "protocol":"loom.node.v1","node_id":root["node_id"],"installation_id":root["installation_id"],
                        "request_id":"report-negative-failed","ticket_id":root["ticket_id"],"assignment_id":root["assignment_id"],
                        "lease_epoch":root["lease_epoch"],"state":"failed","summary":"Actual deterministic failure","artifact_ids":[],"evidence":[]
                    }),
                ).await;
                assert_eq!(status, StatusCode::OK, "{response}");
            } else {
                let mut store = fixture.state.store.lock().unwrap();
                store
                    .conn()
                    .execute(
                        "UPDATE tickets SET status=?1 WHERE id=?2",
                        params![terminal, root["ticket_id"].as_str().unwrap()],
                    )
                    .unwrap();
                crate::dispatch::on_ticket_updated(&mut store, root["ticket_id"].as_str().unwrap())
                    .unwrap();
            }
            let store = fixture.state.store.lock().unwrap();
            let stages = store
                .query(
                    "SELECT * FROM dispatch_stages WHERE run_id=?1 ORDER BY ordinal",
                    [&run],
                )
                .unwrap();
            assert_eq!(
                stages[1]["status"],
                if terminal == "cancelled" {
                    "cancelled"
                } else {
                    "blocked_by_upstream"
                },
                "{terminal}"
            );
            assert!(stages[1]["ticket_id"].is_null());
            assert_eq!(stages[1]["output_artifact_id"], Value::Null);
            let assignments = store
                .query("SELECT COUNT(*) AS n FROM assignments", [])
                .unwrap();
            assert_eq!(assignments[0]["n"], 1, "{terminal}: no child assignment");
            drop(store);
            // Recovery/repeated advancement cannot reinterpret the failed parent.
            crate::dispatch::advance_all(&mut fixture.state.store.lock().unwrap()).unwrap();
            assert_eq!(counts(&fixture).3, 1, "{terminal}");
        }
    }

    #[tokio::test]
    async fn child_budget_storage_failure_rolls_back_ticket_and_recovers_later() {
        let fixture = fixture();
        let (conversation, run) = proposal(&fixture, "读取再交给 Gemini 输出分析").await;
        assert_eq!(
            approve(&fixture, &conversation, &run).await.0,
            StatusCode::OK
        );
        let root = poll(&fixture, &fixture.dsh, "install-dsh", "poll-atomic-parent").await;
        {
            let store = fixture.state.store.lock().unwrap();
            store.conn().execute(
                "CREATE TRIGGER reject_dispatch_budget BEFORE UPDATE OF budget_policy_json ON tickets BEGIN SELECT RAISE(ABORT,'dispatch budget write rejected'); END",
                [],
            ).unwrap();
        }
        let (status, response) = complete_text(
            &fixture,
            &root,
            "atomic-parent",
            &uuid::Uuid::new_v4().to_string(),
            "ATOMIC PARENT",
            json!([]),
            Value::Null,
        )
        .await;
        assert_eq!(status, StatusCode::INTERNAL_SERVER_ERROR, "{response}");
        let store = fixture.state.store.lock().unwrap();
        assert_eq!(
            store
                .query("SELECT COUNT(*) AS n FROM tickets", [])
                .unwrap()[0]["n"],
            1
        );
        assert_eq!(
            store
                .query("SELECT COUNT(*) AS n FROM assignments", [])
                .unwrap()[0]["n"],
            1
        );
        let parent_stage = store.query("SELECT status,output_artifact_id FROM dispatch_stages WHERE run_id=?1 AND stage_id='read_local'", [&run]).unwrap();
        assert_eq!(parent_stage[0]["status"], "running");
        assert!(parent_stage[0]["output_artifact_id"].is_null());
        store
            .conn()
            .execute("DROP TRIGGER reject_dispatch_budget", [])
            .unwrap();
        drop(store);
        crate::dispatch::advance_all(&mut fixture.state.store.lock().unwrap()).unwrap();
        assert_eq!(counts(&fixture).2, 2);
        assert_eq!(counts(&fixture).3, 2);
    }

    #[tokio::test]
    async fn dag_fan_out_has_one_child_per_stage_surviving_repeated_advance() {
        let fixture = fixture();
        let (conversation, run) =
            proposal(&fixture, "读取项目并交给 Gemini 形成多个独立分析结果").await;
        {
            let store = fixture.state.store.lock().unwrap();
            let row = store
                .query(
                    "SELECT plan_json,plan_digest FROM dispatch_runs WHERE id=?1",
                    [&run],
                )
                .unwrap()
                .remove(0);
            let mut plan: loom_protocol::DispatchPlan =
                serde_json::from_str(row["plan_json"].as_str().unwrap()).unwrap();
            let mut second = plan.stages[1].clone();
            second.stage_id = loom_protocol::StageId::parse("analysis_two").unwrap();
            plan.stages.push(second);
            plan.validate().unwrap();
            let encoded = serde_json::to_string(&plan).unwrap();
            store
                .conn()
                .execute(
                    "UPDATE dispatch_runs SET plan_json=?1,plan_digest=?2 WHERE id=?3",
                    params![encoded, crate::sha256(&encoded), &run],
                )
                .unwrap();
            let parent = store
                .query(
                    "SELECT * FROM dispatch_stages WHERE run_id=?1 AND stage_id='analyze'",
                    [&run],
                )
                .unwrap()
                .remove(0);
            store.conn().execute(
                "INSERT INTO dispatch_stages(run_id,stage_id,ordinal,title,objective,kind,relative_path,project_id,node_id,installation_id,worker_id,harness_kind,placement_reason,depends_on_json,grant_id,project_binding_id,ticket_id,output_artifact_id,status,budget_policy_json,created_at,updated_at) VALUES(?1,'analysis_two',2,?2,?3,?4,?5,?6,?7,?8,?9,?10,?11,?12,?13,?14,?15,?16,'proposed',?17,?18,?19)",
                params![run,parent["title"].as_str(),parent["objective"].as_str(),parent["kind"].as_str(),parent["relative_path"].as_str(),parent["project_id"].as_str(),parent["node_id"].as_str(),parent["installation_id"].as_str(),parent["worker_id"].as_str(),parent["harness_kind"].as_str(),parent["placement_reason"].as_str(),parent["depends_on_json"].as_str(),parent["grant_id"].as_str(),parent["project_binding_id"].as_str(),parent["ticket_id"].as_str(),parent["output_artifact_id"].as_str(),parent["budget_policy_json"].as_str(),parent["created_at"].as_str(),parent["updated_at"].as_str()],
            ).unwrap();
        }
        assert_eq!(
            approve(&fixture, &conversation, &run).await.0,
            StatusCode::OK
        );
        let root = poll(&fixture, &fixture.dsh, "install-dsh", "poll-fanout-parent").await;
        let (status, response) = complete_text(
            &fixture,
            &root,
            "fanout-parent",
            &uuid::Uuid::new_v4().to_string(),
            "FAN OUT",
            json!([]),
            Value::Null,
        )
        .await;
        assert_eq!(status, StatusCode::OK, "{response}");
        assert_eq!(counts(&fixture).2, 3);
        assert_eq!(counts(&fixture).3, 3);
        let before_turns = fixture
            .state
            .store
            .lock()
            .unwrap()
            .query(
                "SELECT COUNT(*) AS n FROM conversation_turns WHERE dispatch_run_id=?1",
                [&run],
            )
            .unwrap()[0]["n"]
            .as_i64()
            .unwrap();
        crate::dispatch::advance_all(&mut fixture.state.store.lock().unwrap()).unwrap();
        crate::dispatch::advance_all(&mut fixture.state.store.lock().unwrap()).unwrap();
        assert_eq!(counts(&fixture).2, 3);
        assert_eq!(counts(&fixture).3, 3);
        let after_turns = fixture
            .state
            .store
            .lock()
            .unwrap()
            .query(
                "SELECT COUNT(*) AS n FROM conversation_turns WHERE dispatch_run_id=?1",
                [&run],
            )
            .unwrap()[0]["n"]
            .as_i64()
            .unwrap();
        assert_eq!(before_turns, after_turns);
    }

    #[tokio::test]
    async fn simultaneous_turn_sequences_are_unique_and_strictly_contiguous() {
        let fixture = fixture();
        let (status, created) = post(
            &fixture.app,
            "/api/v1/conversations",
            json!({"title":"Atomic sequences","default_project_id":PROJECT}),
        )
        .await;
        assert_eq!(status, StatusCode::OK);
        let conversation = created["conversation"]["id"].as_str().unwrap().to_owned();
        let mut tasks = tokio::task::JoinSet::new();
        for index in 0..8 {
            let app = fixture.app.clone();
            let conversation = conversation.clone();
            tasks.spawn(async move {
                post(
                    &app,
                    &format!("/api/v1/conversations/{conversation}/messages"),
                    json!({"content":format!("当前第 {index} 次能力问询：哪些机器在线？")}),
                )
                .await
            });
        }
        while let Some(response) = tasks.join_next().await {
            let (status, value) = response.unwrap();
            assert_eq!(status, StatusCode::OK, "{value}");
        }
        let store = fixture.state.store.lock().unwrap();
        let sequences: Vec<i64> = store.query("SELECT sequence FROM conversation_turns WHERE conversation_id=?1 ORDER BY sequence", [&conversation]).unwrap().into_iter().map(|row| row["sequence"].as_i64().unwrap()).collect();
        assert_eq!(sequences, (1_i64..=16).collect::<Vec<_>>());
        assert!(store.verify_audit().unwrap());
    }

    // ------------------------------------------------------------------
    // Phase 1: Web UI configured Concierge model brain (loopback mock LLM)
    // ------------------------------------------------------------------

    type RecordedHeaders = Arc<Mutex<Vec<Vec<(String, String)>>>>;

    #[derive(Clone)]
    enum MockResponse {
        Json(u16, Value),
        /// HTTP 200 `text/event-stream` body with the given chunked data frames.
        Sse(Vec<String>),
    }

    #[derive(Clone, Default)]
    struct MockBrain {
        /// Queue of responses.
        responses: Arc<Mutex<std::collections::VecDeque<MockResponse>>>,
        requests: Arc<Mutex<Vec<Value>>>,
        headers: RecordedHeaders,
    }

    impl MockBrain {
        fn push(&self, status: u16, body: Value) {
            self.responses
                .lock()
                .unwrap()
                .push_back(MockResponse::Json(status, body));
        }
        fn openai_reply(&self, content: &str) {
            self.push(
                200,
                json!({"choices":[{"message":{"role":"assistant","content":content}}]}),
            );
        }
        /// Push an OpenAI-compatible SSE stream of `delta.content` text chunks.
        fn openai_stream_text(&self, chunks: &[&str]) {
            let frames: Vec<String> = chunks
                .iter()
                .map(|chunk| {
                    format!(
                        "data: {}\n\n",
                        json!({"choices":[{"delta":{"content":chunk}}]})
                    )
                })
                .chain(std::iter::once("data: [DONE]\n\n".to_owned()))
                .collect();
            self.responses
                .lock()
                .unwrap()
                .push_back(MockResponse::Sse(frames));
        }
        /// Push an OpenAI-compatible SSE stream containing text deltas and a
        /// single complete tool call (`index: 0`).
        fn openai_stream_tool(&self, text_chunks: &[&str], tool_name: &str, arguments: &Value) {
            let mut frames: Vec<String> = text_chunks
                .iter()
                .map(|chunk| {
                    format!(
                        "data: {}\n\n",
                        json!({"choices":[{"delta":{"content":chunk}}]})
                    )
                })
                .collect();
            frames.push(format!(
                "data: {}\n\n",
                json!({"choices":[{"delta":{"tool_calls":[{"index":0,"id":"call_1","type":"function","function":{"name":tool_name,"arguments":arguments.to_string()}}]}}]})
            ));
            frames.push("data: [DONE]\n\n".to_owned());
            self.responses
                .lock()
                .unwrap()
                .push_back(MockResponse::Sse(frames));
        }
        fn requests(&self) -> Vec<Value> {
            self.requests.lock().unwrap().clone()
        }
    }

    async fn spawn_mock_brain(brain: MockBrain) -> (String, tokio::task::JoinHandle<()>) {
        let app = Router::new().route(
            "/{*path}",
            axum::routing::post(
                move |headers: axum::http::HeaderMap, axum::Json(body): axum::Json<Value>| {
                    let brain = brain.clone();
                    async move {
                        brain.requests.lock().unwrap().push(body);
                        brain.headers.lock().unwrap().push(
                            headers
                                .iter()
                                .filter_map(|(name, value)| {
                                    Some((
                                        name.as_str().to_owned(),
                                        value.to_str().ok()?.to_owned(),
                                    ))
                                })
                                .collect(),
                        );
                        match brain
                            .responses
                            .lock()
                            .unwrap()
                            .pop_front()
                            .unwrap_or_else(|| {
                                MockResponse::Json(
                                    500,
                                    json!({"error":{"message":"mock brain exhausted"}}),
                                )
                            }) {
                            MockResponse::Json(status, body) => {
                                let status = axum::http::StatusCode::from_u16(status)
                                    .unwrap_or(axum::http::StatusCode::INTERNAL_SERVER_ERROR);
                                (
                                    status,
                                    [(
                                        axum::http::header::CONTENT_TYPE,
                                        "application/json".to_owned(),
                                    )],
                                    body.to_string(),
                                )
                            }
                            MockResponse::Sse(frames) => (
                                axum::http::StatusCode::OK,
                                [(
                                    axum::http::header::CONTENT_TYPE,
                                    "text/event-stream; charset=utf-8".to_owned(),
                                )],
                                frames.concat(),
                            ),
                        }
                    }
                },
            ),
        );
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        let handle = tokio::spawn(async move {
            let _ = axum::serve(listener, app).await;
        });
        (format!("http://{address}"), handle)
    }

    fn gemini_reply_content(text: &str) -> Value {
        json!({"candidates":[{"content":{"parts":[{"text": text}]}}]})
    }

    async fn configure_brain(
        fixture: &Fixture,
        base_url: &str,
        model: &str,
        provider: &str,
        auto_dispatch: bool,
    ) -> Value {
        let (status, response) = call(
            &fixture.app,
            Method::PUT,
            "/api/v1/concierge/llm",
            Some(CLIENT),
            json!({
                "provider": provider,
                "base_url": base_url,
                "model": model,
                "api_key": "sk-mock-key-0123456789abcd",
                "auto_dispatch_authorized_readonly": auto_dispatch,
            }),
        )
        .await;
        assert_eq!(status, StatusCode::OK, "{response}");
        response
    }

    async fn new_conversation(fixture: &Fixture) -> String {
        let (status, created) = post(
            &fixture.app,
            "/api/v1/conversations",
            json!({"title":"LLM brain","default_project_id":PROJECT}),
        )
        .await;
        assert_eq!(status, StatusCode::OK, "{created}");
        created["conversation"]["id"].as_str().unwrap().to_owned()
    }

    fn authorizations(fixture: &Fixture, project: &str) -> (String, String) {
        let store = fixture.state.store.lock().unwrap();
        let at = crate::now();
        store.conn().execute(
            "INSERT INTO project_bindings(id,project_id,node_id,installation_id,worker_id,root_scope,binding_digest,approved_at) VALUES('binding-llm',?1,?2,'install-dsh','dsh-worker','/declared/wave2','digest-llm',?3)",
            params![project, fixture.dsh, at],
        ).unwrap();
        store.conn().execute(
            "INSERT INTO grants(id,project_id,node_id,worker_id,installation_id,operations,version,digest,created_at,project_binding_id) VALUES('grant-llm',?1,?2,'dsh-worker','install-dsh','[\"read\"]',1,'grant-digest-llm',?3,'binding-llm')",
            params![project, fixture.dsh, at],
        ).unwrap();
        ("binding-llm".into(), "grant-llm".into())
    }

    fn plan_body(
        fixture: &Fixture,
        kind: &str,
        relative_path: Option<&str>,
        project: &str,
    ) -> Value {
        let mut stage = json!({
            "stage_id": "stage_1",
            "title": "Inspect project",
            "objective": "Inspect the registered project",
            "kind": kind,
            "depends_on": [],
            "target": {
                "project_id": project,
                "node_id": fixture.dsh,
                "installation_id": "install-dsh",
                "worker_id": "dsh-worker",
                "harness_kind": "dsh-host"
            },
            "placement_reason": {"source": "observed", "detail": "Brain picked the exact online DSH worker"}
        });
        if let Some(path) = relative_path {
            stage["relative_path"] = json!(path);
        }
        json!({"objective": "Inspect the registered project", "stages": [stage]})
    }

    fn turn_counts(fixture: &Fixture, conversation: &str) -> Vec<(String, String, String)> {
        let store = fixture.state.store.lock().unwrap();
        store
            .query(
                "SELECT role,kind,content FROM conversation_turns WHERE conversation_id=?1 ORDER BY sequence",
                [conversation],
            )
            .unwrap()
            .into_iter()
            .map(|row| {
                (
                    row["role"].as_str().unwrap().to_owned(),
                    row["kind"].as_str().unwrap().to_owned(),
                    row["content"].as_str().unwrap().to_owned(),
                )
            })
            .collect()
    }

    #[tokio::test]
    async fn unconfigured_auto_message_persists_friendly_setup_reply_instead_of_400() {
        let fixture = fixture();
        let conversation = new_conversation(&fixture).await;
        let (status, response) = post(
            &fixture.app,
            &format!("/api/v1/conversations/{conversation}/messages"),
            json!({"content":"你好，你能做什么？"}),
        )
        .await;
        assert_eq!(status, StatusCode::OK, "{response}");
        assert_eq!(response["result"]["dispatch_run"], Value::Null);
        let turns = turn_counts(&fixture, &conversation);
        assert_eq!(turns.len(), 2);
        assert_eq!(turns[0].0, "user");
        assert_eq!(turns[1].0, "concierge");
        assert_eq!(turns[1].1, "message");
        assert!(
            turns[1].2.contains("尚未配置 Concierge 模型大脑"),
            "{:?}",
            turns[1].2
        );
        assert!(turns[1].2.contains("模型大脑"));
        let (status, error) = post(
            &fixture.app,
            &format!("/api/v1/conversations/{conversation}/messages"),
            json!({"content":"你好","planner_mode":"llm_live"}),
        )
        .await;
        assert_eq!(status, StatusCode::CONFLICT, "{error}");
        assert_eq!(error["error"]["code"], "concierge_llm_not_configured");
        // Explicit heuristic mode still works without any LLM configuration.
        let (status, heuristic) = post(
            &fixture.app,
            &format!("/api/v1/conversations/{conversation}/messages"),
            json!({"content":"读取 README.md 总结结构","planner_mode":"capability_heuristic"}),
        )
        .await;
        assert_eq!(status, StatusCode::OK, "{heuristic}");
        assert_eq!(
            heuristic["result"]["dispatch_run"]["plan"]["planner_mode"],
            "capability_heuristic"
        );
        let (status, bootstrap) = call(
            &fixture.app,
            Method::GET,
            "/api/v1/bootstrap",
            Some(CLIENT),
            json!(null),
        )
        .await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(bootstrap["capabilities"]["live_llm"], false);
    }

    #[tokio::test]
    async fn openai_compatible_reply_persists_message_turn_and_sends_bounded_context() {
        let fixture = fixture();
        let brain = MockBrain::default();
        brain.openai_reply("你好！当前有 DSH 与 Gemini 两个在线 Worker，但尚未绑定项目授权。");
        let (base_url, handle) = spawn_mock_brain(brain.clone()).await;
        let configured = configure_brain(
            &fixture,
            &format!("{base_url}/v1"),
            "mock-chat",
            "openai_compatible",
            false,
        )
        .await;
        assert_eq!(configured["configured"], true);
        // A memory is included in the bounded context (redacted/bounded).
        {
            let store = fixture.state.store.lock().unwrap();
            store.conn().execute(
                "INSERT INTO memories(id,project_id,content,scope,version,created_at,updated_at) VALUES('memory-user',NULL,'User prefers concise answers','user',1,'2026-01-01T00:00:00Z','2026-01-01T00:00:00Z')",
                [],
            ).unwrap();
        }
        let conversation = new_conversation(&fixture).await;
        let (status, response) = post(
            &fixture.app,
            &format!("/api/v1/conversations/{conversation}/messages"),
            json!({"content":"你好，现在有哪些在线机器？","planner_mode":"llm_live"}),
        )
        .await;
        assert_eq!(status, StatusCode::OK, "{response}");
        assert_eq!(response["result"]["dispatch_run"], Value::Null);
        let turns = turn_counts(&fixture, &conversation);
        assert_eq!(turns.len(), 2);
        assert_eq!(turns[1].0, "concierge");
        assert_eq!(turns[1].1, "message");
        assert!(turns[1].2.starts_with("你好！当前有 DSH"));
        let requests = brain.requests();
        assert_eq!(requests.len(), 1);
        let request = &requests[0];
        assert_eq!(request["model"], "mock-chat");
        assert_eq!(request["response_format"]["type"], "json_object");
        assert_eq!(request["messages"][0]["role"], "system");
        assert!(
            request["messages"][0]["content"]
                .as_str()
                .unwrap()
                .contains("dispatch_proposal"),
            "system prompt must describe the dual output schema"
        );
        let context: Value =
            serde_json::from_str(request["messages"][1]["content"].as_str().unwrap()).unwrap();
        assert_eq!(context["selected_project_id"], PROJECT);
        assert_eq!(context["user_message"], "你好，现在有哪些在线机器？");
        assert_eq!(context["capability_matrix"]["projects"][0]["id"], PROJECT);
        assert_eq!(
            context["capability_matrix"]["workers"]
                .as_array()
                .unwrap()
                .len(),
            2
        );
        assert_eq!(
            context["capability_matrix"]["workers"][0]["installation_row_id"],
            "install-dsh"
        );
        assert_eq!(context["confirmed_memories"][0]["scope"], "user");
        assert_eq!(context["conversation_history"].as_array().unwrap().len(), 0);
        // The API key is sent as a bearer header, never inside the prompt body.
        let headers = brain.headers.lock().unwrap()[0].clone();
        assert!(headers
            .iter()
            .any(|(name, value)| name == "authorization"
                && value == "Bearer sk-mock-key-0123456789abcd"));
        assert!(!request.to_string().contains("sk-mock-key"));
        // A second turn includes the first exchange as bounded history.
        brain.openai_reply("{\"action\":\"reply\",\"reply\":\"上一轮我已回答在线机器。\"}");
        let (status, _) = post(
            &fixture.app,
            &format!("/api/v1/conversations/{conversation}/messages"),
            json!({"content":"你刚才说了什么？","planner_mode":"auto"}),
        )
        .await;
        assert_eq!(status, StatusCode::OK);
        let requests = brain.requests();
        let context: Value =
            serde_json::from_str(requests[1]["messages"][1]["content"].as_str().unwrap()).unwrap();
        assert_eq!(context["conversation_history"].as_array().unwrap().len(), 2);
        assert_eq!(context["conversation_history"][1]["kind"], "message");
        // The secret never appears in the API responses or audit evidence.
        let (_, detail) = call(
            &fixture.app,
            Method::GET,
            &format!("/api/v1/conversations/{conversation}"),
            Some(CLIENT),
            json!(null),
        )
        .await;
        assert!(!detail.to_string().contains("sk-mock-key"));
        handle.abort();
    }

    #[tokio::test]
    async fn openai_compatible_dispatch_proposal_is_strictly_revalidated_and_rejects_hallucinations(
    ) {
        let fixture = fixture();
        let brain = MockBrain::default();
        let (base_url, handle) = spawn_mock_brain(brain.clone()).await;
        configure_brain(
            &fixture,
            &format!("{base_url}/v1"),
            "mock-chat",
            "openai_compatible",
            false,
        )
        .await;
        let conversation = new_conversation(&fixture).await;

        // 1. Hallucinated node_id is rejected with 422 and nothing is persisted.
        let mut hallucinated = plan_body(&fixture, "dsh_agent_turn", None, PROJECT);
        hallucinated["stages"][0]["target"]["node_id"] = json!("f".repeat(64));
        brain.openai_reply(
            &json!({"action":"dispatch_proposal","reply":"hallucinated","plan": hallucinated})
                .to_string(),
        );
        let (status, error) = post(
            &fixture.app,
            &format!("/api/v1/conversations/{conversation}/messages"),
            json!({"content":"分析这个仓库","planner_mode":"llm_live"}),
        )
        .await;
        assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{error}");
        assert_eq!(error["error"]["code"], "invalid_model_plan_target");
        assert!(turn_counts(&fixture, &conversation).is_empty());
        assert_eq!(counts(&fixture).2, 0);

        // 2. Hallucinated project_id / worker_id / unknown kind are rejected too.
        for (pointer, value) in [
            (
                "/plan/stages/0/target/project_id",
                json!("project_invented"),
            ),
            ("/plan/stages/0/target/worker_id", json!("worker-invented")),
            ("/plan/stages/0/kind", json!("shell")),
            ("/plan/stages/0/stage_id", json!("bad stage/id")),
        ] {
            let mut body = json!({
                "action": "dispatch_proposal",
                "reply": "hallucinated",
                "plan": plan_body(&fixture, "dsh_agent_turn", None, PROJECT),
            });
            *body.pointer_mut(pointer).unwrap() = value;
            brain.openai_reply(&body.to_string());
            let (status, error) = post(
                &fixture.app,
                &format!("/api/v1/conversations/{conversation}/messages"),
                json!({"content":"分析这个仓库","planner_mode":"llm_live"}),
            )
            .await;
            assert_eq!(
                status,
                StatusCode::UNPROCESSABLE_ENTITY,
                "{pointer}: {error}"
            );
            assert!(
                matches!(
                    error["error"]["code"].as_str(),
                    Some("invalid_model_plan" | "invalid_model_plan_target")
                ),
                "{pointer}: {error}"
            );
        }
        assert!(turn_counts(&fixture, &conversation).is_empty());

        // 3. A valid proposal is normalized (fences, schema, planner_mode) and
        // persisted at `proposed` with a recomputed authorization gap.
        let fenced = format!(
            "```json\n{}\n```",
            json!({"action":"dispatch_proposal","reply":"我会派发一个只读 DSH Agent 轮次检查仓库。","plan": plan_body(&fixture, "dsh_agent_turn", None, PROJECT)})
        );
        brain.openai_reply(&fenced);
        let (status, response) = post(
            &fixture.app,
            &format!("/api/v1/conversations/{conversation}/messages"),
            json!({"content":"帮我检查这个仓库的整体结构","planner_mode":"llm_live"}),
        )
        .await;
        assert_eq!(status, StatusCode::OK, "{response}");
        let run = &response["result"]["dispatch_run"];
        assert_eq!(run["status"], "proposed");
        assert_eq!(run["plan"]["schema"], "loom.dispatch-plan.v1");
        assert_eq!(run["plan"]["planner_mode"], "llm_live");
        assert_eq!(run["plan"]["stages"][0]["kind"], "dsh_agent_turn");
        assert_eq!(
            run["plan"]["stages"][0]["target"]["installation_id"],
            "install-dsh"
        );
        assert_eq!(
            run["plan"]["stages"][0]["authorization_gap"]["missing_project_binding"],
            true
        );
        assert!(run["plan"]["stages"][0]["budget_policy"].is_object());
        let turns = turn_counts(&fixture, &conversation);
        assert_eq!(turns.len(), 2);
        assert_eq!(turns[1].1, "dispatch_proposal");
        assert_eq!(turns[1].2, "我会派发一个只读 DSH Agent 轮次检查仓库。");
        let detail = call(
            &fixture.app,
            Method::GET,
            &format!("/api/v1/conversations/{conversation}"),
            Some(CLIENT),
            json!(null),
        )
        .await
        .1;
        assert_eq!(detail["runs"][0]["planner_mode"], "llm_live");
        assert_eq!(counts(&fixture).2, 0);

        // 4. A second provider that rejects response_format is retried once
        // without it, and still produces a valid reply.
        brain.push(
            400,
            json!({"error":{"message":"response_format is not supported by this model"}}),
        );
        brain.openai_reply("{\"action\":\"reply\",\"reply\":\"重试后成功。\"}");
        let before_requests = brain.requests().len();
        let (status, response) = post(
            &fixture.app,
            &format!("/api/v1/conversations/{conversation}/messages"),
            json!({"content":"再说一遍","planner_mode":"llm_live"}),
        )
        .await;
        assert_eq!(status, StatusCode::OK, "{response}");
        assert_eq!(response["result"]["dispatch_run"], Value::Null);
        let requests = brain.requests();
        assert_eq!(requests.len(), before_requests + 2);
        assert!(requests[before_requests].get("response_format").is_some());
        assert!(requests[before_requests + 1]
            .get("response_format")
            .is_none());
        handle.abort();
    }

    #[tokio::test]
    async fn authorized_readonly_auto_dispatch_approves_only_authorized_readonly_stages() {
        let fixture = fixture();
        let brain = MockBrain::default();
        let (base_url, handle) = spawn_mock_brain(brain.clone()).await;
        configure_brain(
            &fixture,
            &format!("{base_url}/v1"),
            "mock-chat",
            "openai_compatible",
            true,
        )
        .await;
        let (binding, grant) = authorizations(&fixture, PROJECT);
        let conversation = new_conversation(&fixture).await;

        // 1. Authorized dsh_agent_turn is auto-approved and immediately running.
        brain.openai_reply(
            &json!({"action":"dispatch_proposal","reply":"已授权，自动派发只读检查。","plan": plan_body(&fixture, "dsh_agent_turn", None, PROJECT)}).to_string(),
        );
        let (status, response) = post(
            &fixture.app,
            &format!("/api/v1/conversations/{conversation}/messages"),
            json!({"content":"检查仓库结构","planner_mode":"llm_live"}),
        )
        .await;
        assert_eq!(status, StatusCode::OK, "{response}");
        assert_eq!(response["result"]["auto_dispatched"], true);
        let run = &response["result"]["dispatch_run"];
        assert_eq!(run["status"], "running");
        assert_eq!(run["revision"], 2);
        assert_eq!(run["stages"][0]["status"], "running");
        assert!(run["stages"][0]["ticket_id"].is_string());
        assert_eq!(run["stages"][0]["grant_id"], grant);
        assert_eq!(run["stages"][0]["project_binding_id"], binding);
        assert_eq!(counts(&fixture).2, 1);
        // No new Grant/Binding was provisioned: the exact existing ones were reused.
        assert_eq!(counts(&fixture).0, 1);
        assert_eq!(counts(&fixture).1, 1);
        let detail = call(
            &fixture.app,
            Method::GET,
            &format!("/api/v1/conversations/{conversation}"),
            Some(CLIENT),
            json!(null),
        )
        .await
        .1;
        assert_eq!(detail["runs"][0]["status"], "running");

        // 2. edit_file with an existing read-only grant (no write permission) is
        // NEVER auto-dispatched; it stops at proposed with the gap visible.
        brain.openai_reply(
            &json!({"action":"dispatch_proposal","reply":"需要写入，等待批准。","plan": plan_body(&fixture, "edit_file", Some("README.md"), PROJECT)}).to_string(),
        );
        let (status, response) = post(
            &fixture.app,
            &format!("/api/v1/conversations/{conversation}/messages"),
            json!({"content":"修改 README","planner_mode":"llm_live"}),
        )
        .await;
        assert_eq!(status, StatusCode::OK, "{response}");
        assert_ne!(response["result"]["auto_dispatched"], true);
        let edit_run = &response["result"]["dispatch_run"];
        assert_eq!(edit_run["status"], "proposed");
        assert_eq!(edit_run["stages"][0]["kind"], "edit_file");
        assert_eq!(edit_run["stages"][0]["status"], "proposed");
        assert!(edit_run["stages"][0]["ticket_id"].is_null());
        assert_eq!(
            counts(&fixture).2,
            1,
            "no Ticket may be created for edit_file"
        );

        // 3. An authorized read_summary is auto-dispatched too.
        brain.openai_reply(
            &json!({"action":"dispatch_proposal","reply":"读取 README。","plan": plan_body(&fixture, "read_summary", Some("README.md"), PROJECT)}).to_string(),
        );
        let (status, response) = post(
            &fixture.app,
            &format!("/api/v1/conversations/{conversation}/messages"),
            json!({"content":"读取 README","planner_mode":"llm_live"}),
        )
        .await;
        assert_eq!(status, StatusCode::OK, "{response}");
        assert_eq!(response["result"]["auto_dispatched"], true);
        assert_eq!(response["result"]["dispatch_run"]["status"], "running");
        assert_eq!(counts(&fixture).2, 2);

        // 3b. A multi-stage plan mixing an authorized read with an edit stage
        // is NOT auto-dispatched as a whole, even though its read stage matches.
        {
            let store = fixture.state.store.lock().unwrap();
            let at = crate::now();
            store.conn().execute(
                r#"INSERT INTO grants(id,project_id,node_id,worker_id,installation_id,operations,version,digest,created_at,project_binding_id) VALUES('grant-llm-write',?1,?2,'dsh-worker','install-dsh','["read","write"]',1,'grant-digest-write',?3,'binding-llm')"#,
                params![PROJECT, fixture.dsh, at],
            ).unwrap();
        }
        let mut mixed = plan_body(&fixture, "read_summary", Some("README.md"), PROJECT);
        mixed["stages"][0]["stage_id"] = json!("read_first");
        mixed["stages"].as_array_mut().unwrap().push(json!({
            "stage_id": "edit_second",
            "title": "Edit README",
            "objective": "Update README",
            "kind": "edit_file",
            "relative_path": "README.md",
            "depends_on": ["read_first"],
            "target": {
                "project_id": PROJECT,
                "node_id": fixture.dsh,
                "installation_id": "install-dsh",
                "worker_id": "dsh-worker",
                "harness_kind": "dsh-host"
            },
            "placement_reason": {"source": "observed", "detail": "exact DSH worker"}
        }));
        brain.openai_reply(
            &json!({"action":"dispatch_proposal","reply":"先读后写。","plan": mixed}).to_string(),
        );
        let (status, response) = post(
            &fixture.app,
            &format!("/api/v1/conversations/{conversation}/messages"),
            json!({"content":"读取并修改 README","planner_mode":"llm_live"}),
        )
        .await;
        assert_eq!(status, StatusCode::OK, "{response}");
        assert_ne!(response["result"]["auto_dispatched"], true);
        let mixed_run = &response["result"]["dispatch_run"];
        assert_eq!(mixed_run["status"], "proposed");
        assert_eq!(mixed_run["stages"].as_array().unwrap().len(), 2);
        assert!(mixed_run["stages"][0]["ticket_id"].is_null());
        assert!(mixed_run["stages"][1]["ticket_id"].is_null());
        assert_eq!(
            counts(&fixture).2,
            2,
            "mixed write plan must stay at proposed"
        );
        // Revoke the extra write grant so step 4 observes only the read grant.
        {
            let store = fixture.state.store.lock().unwrap();
            store.conn().execute(
                "UPDATE grants SET revoked_at='2099-01-01T00:00:00Z' WHERE id='grant-llm-write'",
                [],
            ).unwrap();
        }

        // 4. Missing authorization (revoked grant) stops at proposed.
        {
            let store = fixture.state.store.lock().unwrap();
            store
                .conn()
                .execute(
                    "UPDATE grants SET revoked_at='2099-01-01T00:00:00Z' WHERE id=?1",
                    [&grant],
                )
                .unwrap();
        }
        brain.openai_reply(
            &json!({"action":"dispatch_proposal","reply":"授权已撤销，需要重新批准。","plan": plan_body(&fixture, "dsh_agent_turn", None, PROJECT)}).to_string(),
        );
        let (status, response) = post(
            &fixture.app,
            &format!("/api/v1/conversations/{conversation}/messages"),
            json!({"content":"再检查一次","planner_mode":"llm_live"}),
        )
        .await;
        assert_eq!(status, StatusCode::OK, "{response}");
        assert_ne!(response["result"]["auto_dispatched"], true);
        let missing_run = &response["result"]["dispatch_run"];
        assert_eq!(missing_run["status"], "proposed");
        assert!(missing_run["stages"][0]["ticket_id"].is_null());
        let gap = &missing_run["plan"]["stages"][0]["authorization_gap"];
        assert_eq!(gap["missing_project_binding"], false);
        assert_eq!(gap["missing_grant_operations"], json!(["read"]));
        assert_eq!(gap["matched_binding_id"], binding);
        assert!(gap["matched_grant_id"].is_null());
        assert_eq!(
            counts(&fixture).2,
            2,
            "no new Ticket without live authority"
        );

        // 5. With auto-dispatch off, authorized read-only also stops at proposed.
        configure_brain(
            &fixture,
            &format!("{base_url}/v1"),
            "mock-chat",
            "openai_compatible",
            false,
        )
        .await;
        {
            let store = fixture.state.store.lock().unwrap();
            store
                .conn()
                .execute("UPDATE grants SET revoked_at=NULL WHERE id=?1", [&grant])
                .unwrap();
        }
        brain.openai_reply(
            &json!({"action":"dispatch_proposal","reply":"等待你的批准。","plan": plan_body(&fixture, "dsh_agent_turn", None, PROJECT)}).to_string(),
        );
        let (status, response) = post(
            &fixture.app,
            &format!("/api/v1/conversations/{conversation}/messages"),
            json!({"content":"检查仓库结构","planner_mode":"llm_live"}),
        )
        .await;
        assert_eq!(status, StatusCode::OK, "{response}");
        assert_ne!(response["result"]["auto_dispatched"], true);
        assert_eq!(response["result"]["dispatch_run"]["status"], "proposed");
        assert_eq!(counts(&fixture).2, 2);
        handle.abort();
    }

    #[tokio::test]
    async fn gemini_brain_uses_web_ui_config_for_gemini_live_and_auto_routes() {
        let fixture = fixture();
        let brain = MockBrain::default();
        let (base_url, handle) = spawn_mock_brain(brain.clone()).await;
        configure_brain(&fixture, &base_url, "gemini-mock", "gemini", false).await;
        let conversation = new_conversation(&fixture).await;
        brain.push(
            200,
            gemini_reply_content(
                &json!({
                    "action":"dispatch_proposal",
                    "reply":"Gemini 计划读取并分析。",
                    "plan": plan_body(&fixture, "dsh_agent_turn", None, PROJECT)
                })
                .to_string(),
            ),
        );
        let (status, response) = post(
            &fixture.app,
            &format!("/api/v1/conversations/{conversation}/messages"),
            json!({"content":"用 Gemini 规划一下","planner_mode":"gemini_live"}),
        )
        .await;
        assert_eq!(status, StatusCode::OK, "{response}");
        assert_eq!(response["result"]["dispatch_run"]["status"], "proposed");
        assert_eq!(
            response["result"]["dispatch_run"]["plan"]["planner_mode"],
            "llm_live"
        );
        let requests = brain.requests();
        assert_eq!(requests.len(), 1);
        assert_eq!(
            requests[0]["generationConfig"]["responseMimeType"],
            "application/json"
        );
        assert!(requests[0]["systemInstruction"]["parts"][0]["text"].is_string());
        let headers = brain.headers.lock().unwrap()[0].clone();
        assert!(
            headers
                .iter()
                .any(|(name, value)| name == "x-goog-api-key"
                    && value == "sk-mock-key-0123456789abcd")
        );
        // The Gemini-native path uses the configured base_url + model path.
        {
            let store = fixture.state.store.lock().unwrap();
            let settings = store
                .setting(crate::llm_brain::LLM_CONFIG_SETTING_KEY)
                .unwrap();
            assert!(settings.contains("gemini-mock"));
        }
        // Auto also routes through the configured Gemini brain.
        brain.push(
            200,
            gemini_reply_content(
                &json!({"action":"reply","reply":"Gemini 直接回复。"}).to_string(),
            ),
        );
        let (status, response) = post(
            &fixture.app,
            &format!("/api/v1/conversations/{conversation}/messages"),
            json!({"content":"你好"}),
        )
        .await;
        assert_eq!(status, StatusCode::OK, "{response}");
        assert_eq!(response["result"]["dispatch_run"], Value::Null);
        assert_eq!(
            turn_counts(&fixture, &conversation).last().unwrap().2,
            "Gemini 直接回复。"
        );
        handle.abort();
    }

    #[tokio::test]
    async fn brain_recalls_enabled_user_and_project_memories_and_excludes_disabled() {
        let fixture = fixture();
        let brain = MockBrain::default();
        brain.openai_reply("{\"action\":\"reply\",\"reply\":\"收到，按偏好回复。\"}");
        let (base_url, handle) = spawn_mock_brain(brain.clone()).await;
        configure_brain(
            &fixture,
            &format!("{base_url}/v1"),
            "mock-chat",
            "openai_compatible",
            false,
        )
        .await;
        {
            let store = fixture.state.store.lock().unwrap();
            let at = "2026-01-01T00:00:00Z";
            store.conn().execute(
                "INSERT INTO memories(id,project_id,content,scope,version,created_at,updated_at,category,title,tags_json,enabled) VALUES('mem-user-active',NULL,'用户偏好：报告默认中文','user',1,?1,?1,'preference','中文报告','[\"报告\"]',1)",
                [at],
            ).unwrap();
            store.conn().execute(
                "INSERT INTO memories(id,project_id,content,scope,version,created_at,updated_at,category,title,tags_json,enabled) VALUES('mem-project-active',?1,'项目约定：先跑 pnpm test','project',1,?2,?2,'project_rule','测试命令','[\"pnpm\"]',1)",
                rusqlite::params![PROJECT, at],
            ).unwrap();
            store.conn().execute(
                "INSERT INTO memories(id,project_id,content,scope,version,created_at,updated_at,category,title,tags_json,enabled) VALUES('mem-user-disabled',NULL,'已停用的用户偏好不应被召回','user',1,?1,?1,'preference','','[]',0)",
                [at],
            ).unwrap();
            store.conn().execute(
                "INSERT INTO memories(id,project_id,content,scope,version,created_at,updated_at,category,title,tags_json,enabled) VALUES('mem-project-disabled',?1,'已停用的项目规则不应被召回','project',1,?2,?2,'workflow','','[]',0)",
                rusqlite::params![PROJECT, at],
            ).unwrap();
        }
        let conversation = new_conversation(&fixture).await;
        let (status, response) = post(
            &fixture.app,
            &format!("/api/v1/conversations/{conversation}/messages"),
            json!({"content":"帮我总结一下","planner_mode":"llm_live"}),
        )
        .await;
        assert_eq!(status, StatusCode::OK, "{response}");
        let requests = brain.requests();
        assert_eq!(requests.len(), 1);
        let context: Value =
            serde_json::from_str(requests[0]["messages"][1]["content"].as_str().unwrap()).unwrap();
        let memories = context["confirmed_memories"].as_array().unwrap();
        let ids: Vec<&str> = memories
            .iter()
            .filter_map(|memory| memory["id"].as_str())
            .collect();
        assert!(ids.contains(&"mem-user-active"), "{ids:?}");
        assert!(ids.contains(&"mem-project-active"), "{ids:?}");
        assert!(!ids.contains(&"mem-user-disabled"), "{ids:?}");
        assert!(!ids.contains(&"mem-project-disabled"), "{ids:?}");
        let project_memory = memories
            .iter()
            .find(|memory| memory["id"] == "mem-project-active")
            .unwrap();
        assert_eq!(project_memory["scope"], "project");
        assert_eq!(project_memory["project_id"], PROJECT);
        assert_eq!(project_memory["category"], "project_rule");
        assert_eq!(project_memory["title"], "测试命令");
        assert_eq!(project_memory["tags"], json!(["pnpm"]));
        // The selected project's memory is prioritized ahead of the user memory.
        assert_eq!(memories[0]["id"], "mem-project-active");
        let user_memory = memories
            .iter()
            .find(|memory| memory["id"] == "mem-user-active")
            .unwrap();
        assert_eq!(user_memory["scope"], "user");
        assert_eq!(user_memory["category"], "preference");
        assert_eq!(user_memory["tags"], json!(["报告"]));
        {
            let store = fixture.state.store.lock().unwrap();
            let rows = store
                .query("SELECT id,last_used_at FROM memories ORDER BY id", [])
                .unwrap();
            let used =
                |id: &str| rows.iter().find(|row| row["id"] == id).unwrap()["last_used_at"].clone();
            assert!(used("mem-user-active").is_string());
            assert!(used("mem-project-active").is_string());
            assert_eq!(used("mem-user-disabled"), Value::Null);
            assert_eq!(used("mem-project-disabled"), Value::Null);
        }
        handle.abort();
    }

    #[tokio::test]
    async fn brain_emits_memory_suggestions_deduplicates_rejects_secrets_and_accept_closes_loop() {
        let fixture = fixture();
        let brain = MockBrain::default();
        let (base_url, handle) = spawn_mock_brain(brain.clone()).await;
        configure_brain(
            &fixture,
            &format!("{base_url}/v1"),
            "mock-chat",
            "openai_compatible",
            false,
        )
        .await;
        let conversation = new_conversation(&fixture).await;
        {
            let store = fixture.state.store.lock().unwrap();
            store.conn().execute(
                "INSERT INTO memories(id,project_id,content,scope,version,created_at,updated_at,category,title,tags_json,enabled) VALUES('existing-user',NULL,'用户已确认的偏好','user',1,'2026-01-01T00:00:00Z','2026-01-01T00:00:00Z','preference','','[]',1)",
                [],
            ).unwrap();
        }
        // 1. First turn proposes: valid user suggestion, valid project suggestion
        // (reusing selected project), a secret-shaped one, a duplicate of an
        // existing confirmed memory, and a malformed one.
        brain.openai_reply(
            &json!({
                "action":"reply",
                "reply":"好的，我起草了一条记忆建议，等你一键确认。",
                "memory_suggestions":[
                    {"scope":"user","project_id":null,"category":"preference","title":"报告默认中文","content":"以后报告默认用中文，先给结论","tags":["报告","中文"],"reason":"用户明确要求"},
                    {"scope":"project","project_id":PROJECT,"category":"project_rule","title":"包管理器","content":"这个项目统一用 pnpm","tags":["pnpm"],"reason":"项目约定"},
                    {"scope":"user","category":"fact","title":"密钥","content":"我的 api_key 是 sk-1234567890abcdef1234567890","tags":[],"reason":"x"},
                    {"scope":"user","category":"preference","title":"重复","content":"用户已确认的偏好","tags":[],"reason":"x"},
                    {"scope":"user","category":"bogus","title":"","content":"","tags":[],"reason":"x"},
                    {"scope":"project","project_id":"not-registered","category":"fact","title":"未知项目","content":"不该被接受的项目建议","tags":[],"reason":"x"},
                    {"scope":"weird","category":"fact","title":"未知范围","content":"不该被接受的未知范围建议","tags":[],"reason":"x"}
                ]
            }).to_string(),
        );
        let (status, response) = post(
            &fixture.app,
            &format!("/api/v1/conversations/{conversation}/messages"),
            json!({"content":"记住：以后报告默认用中文，先给结论；这个项目统一用 pnpm","planner_mode":"llm_live"}),
        )
        .await;
        assert_eq!(status, StatusCode::OK, "{response}");
        let suggestions = response["result"]["memory_suggestions"].as_array().unwrap();
        assert_eq!(suggestions.len(), 2, "{suggestions:?}");
        assert!(suggestions.iter().all(|item| item["status"] == "pending"));
        assert_eq!(suggestions[0]["scope"], "user");
        assert_eq!(suggestions[0]["content"], "以后报告默认用中文，先给结论");
        assert_eq!(suggestions[0]["category"], "preference");
        assert_eq!(suggestions[0]["title"], "报告默认中文");
        assert_eq!(suggestions[0]["tags"], json!(["报告", "中文"]));
        assert_eq!(suggestions[1]["scope"], "project");
        assert_eq!(suggestions[1]["project_id"], PROJECT);
        assert_eq!(suggestions[1]["category"], "project_rule");
        let turn_id = response["result"]["concierge_turn_id"]
            .as_str()
            .unwrap()
            .to_owned();
        assert!(suggestions.iter().all(|item| item["turn_id"] == turn_id));
        assert!(suggestions
            .iter()
            .all(|item| item["conversation_id"] == conversation));
        // Invalid/secret suggestions are dropped, not persisted, and never break the reply.
        {
            let store = fixture.state.store.lock().unwrap();
            let rows = store
                .query(
                    "SELECT content FROM memory_suggestions WHERE conversation_id=?1",
                    [&conversation],
                )
                .unwrap();
            assert_eq!(rows.len(), 2);
            assert!(rows
                .iter()
                .all(|row| !row["content"].as_str().unwrap().contains("sk-")));
            let audits = store
                .query(
                    "SELECT * FROM audits WHERE action='memory.suggestion_proposed'",
                    [],
                )
                .unwrap();
            assert_eq!(audits.len(), 2);
            assert!(audits.iter().all(|audit| audit["evidence"]
                .as_str()
                .unwrap()
                .contains("\"authority_changed\":false")));
            assert!(store.verify_audit().unwrap());
        }
        // 2. A pending duplicate is skipped on the next turn; the same content
        //    is not proposed again while pending.
        brain.openai_reply(
            &json!({
                "action":"reply",
                "reply":"重复建议不再出现。",
                "memory_suggestions":[
                    {"scope":"user","category":"preference","title":"报告默认中文","content":"以后报告默认用中文，先给结论","tags":[],"reason":"重复提案"}
                ]
            }).to_string(),
        );
        let (status, second) = post(
            &fixture.app,
            &format!("/api/v1/conversations/{conversation}/messages"),
            json!({"content":"再说一次","planner_mode":"llm_live"}),
        )
        .await;
        assert_eq!(status, StatusCode::OK, "{second}");
        assert_eq!(
            second["result"]["memory_suggestions"]
                .as_array()
                .unwrap()
                .len(),
            0
        );

        // 3. conversation_detail includes the suggestions linked to turns.
        let detail = call(
            &fixture.app,
            Method::GET,
            &format!("/api/v1/conversations/{conversation}"),
            Some(CLIENT),
            json!(null),
        )
        .await
        .1;
        let detail_suggestions = detail["memory_suggestions"].as_array().unwrap();
        assert_eq!(detail_suggestions.len(), 2);
        assert!(detail_suggestions
            .iter()
            .all(|item| item["tags"].is_array()));

        // 4. Accept the user suggestion, then verify the next brain turn recalls
        //    the newly accepted memory.
        let user_suggestion_id = suggestions[0]["id"].as_str().unwrap().to_owned();
        let (status, accepted) = post(
            &fixture.app,
            &format!("/api/v1/memory-suggestions/{user_suggestion_id}/accept"),
            json!({}),
        )
        .await;
        assert_eq!(status, StatusCode::OK, "{accepted}");
        assert_eq!(accepted["accepted"], true);
        assert_eq!(accepted["grant_created"], false);
        assert_eq!(
            accepted["memory"]["content"],
            "以后报告默认用中文，先给结论"
        );
        assert!(fixture
            .state
            .store
            .lock()
            .unwrap()
            .list("grants")
            .unwrap()
            .is_empty());

        brain.openai_reply("{\"action\":\"reply\",\"reply\":\"记住了。\"}");
        let (status, _) = post(
            &fixture.app,
            &format!("/api/v1/conversations/{conversation}/messages"),
            json!({"content":"按之前的偏好回复","planner_mode":"llm_live"}),
        )
        .await;
        assert_eq!(status, StatusCode::OK);
        let requests = brain.requests();
        let last_context: Value = serde_json::from_str(
            requests.last().unwrap()["messages"][1]["content"]
                .as_str()
                .unwrap(),
        )
        .unwrap();
        let recalled = last_context["confirmed_memories"].as_array().unwrap();
        assert!(
            recalled
                .iter()
                .any(|item| item["content"] == "以后报告默认用中文，先给结论"),
            "{recalled:?}"
        );

        // 5. Dismiss the project suggestion: it is not recalled afterwards and
        //    creates no Memory.
        let project_suggestion_id = suggestions[1]["id"].as_str().unwrap().to_owned();
        let (status, dismissed) = post(
            &fixture.app,
            &format!("/api/v1/memory-suggestions/{project_suggestion_id}/dismiss"),
            json!({}),
        )
        .await;
        assert_eq!(status, StatusCode::OK, "{dismissed}");
        assert_eq!(dismissed["dismissed"], true);
        assert_eq!(dismissed["suggestion"]["status"], "dismissed");
        {
            let store = fixture.state.store.lock().unwrap();
            let memories = store.query("SELECT content FROM memories", []).unwrap();
            assert!(memories
                .iter()
                .all(|item| item["content"] != "这个项目统一用 pnpm"));
            assert_eq!(memories.len(), 2, "existing + accepted user memory");
            assert!(store.verify_audit().unwrap());
        }
        handle.abort();
    }

    #[tokio::test]
    async fn brain_suggestion_survives_a_bad_optional_field_in_structured_plan() {
        let fixture = fixture();
        let brain = MockBrain::default();
        let (base_url, handle) = spawn_mock_brain(brain.clone()).await;
        configure_brain(
            &fixture,
            &format!("{base_url}/v1"),
            "mock-chat",
            "openai_compatible",
            false,
        )
        .await;
        let conversation = new_conversation(&fixture).await;
        brain.openai_reply(
            &json!({
                "action":"dispatch_proposal",
                "reply":"我生成了计划，同时也起草了一条习惯建议。",
                "plan": plan_body(&fixture, "dsh_agent_turn", None, PROJECT),
                "memory_suggestions":[
                    {"scope":"project","project_id":PROJECT,"category":"workflow","title":"测试流程","content":"这个项目测试必须先跑 pnpm test","tags":["pnpm"],"reason":"用户明确说明"},
                    {"scope":"project","project_id":"missing-project","category":"workflow","title":"坏建议","content":"未知项目必须被跳过","tags":[],"reason":"x"}
                ]
            }).to_string(),
        );
        let (status, response) = post(
            &fixture.app,
            &format!("/api/v1/conversations/{conversation}/messages"),
            json!({"content":"这个项目约定：测试必须先跑 pnpm test","planner_mode":"llm_live"}),
        )
        .await;
        assert_eq!(status, StatusCode::OK, "{response}");
        assert_eq!(response["result"]["dispatch_run"]["status"], "proposed");
        let suggestions = response["result"]["memory_suggestions"].as_array().unwrap();
        assert_eq!(suggestions.len(), 1);
        assert_eq!(suggestions[0]["content"], "这个项目测试必须先跑 pnpm test");
        assert_eq!(suggestions[0]["scope"], "project");
        assert_eq!(suggestions[0]["project_id"], PROJECT);
        handle.abort();
    }

    #[tokio::test]
    async fn brain_http_failure_surfaces_sanitized_service_error_without_persisting_turns() {
        let fixture = fixture();
        let brain = MockBrain::default();
        brain.push(
            401,
            json!({"error":{"message":"bad key sk-mock-key-0123456789abcd rejected"}}),
        );
        let (base_url, handle) = spawn_mock_brain(brain.clone()).await;
        configure_brain(
            &fixture,
            &format!("{base_url}/v1"),
            "mock-chat",
            "openai_compatible",
            false,
        )
        .await;
        let conversation = new_conversation(&fixture).await;
        let (status, error) = post(
            &fixture.app,
            &format!("/api/v1/conversations/{conversation}/messages"),
            json!({"content":"你好","planner_mode":"llm_live"}),
        )
        .await;
        assert_eq!(status, StatusCode::SERVICE_UNAVAILABLE, "{error}");
        assert_eq!(error["error"]["code"], "concierge_llm_unavailable");
        assert!(!error.to_string().contains("sk-mock-key"));
        assert!(turn_counts(&fixture, &conversation).is_empty());
        handle.abort();
    }

    // ------------------------------------------------------------------
    // Phase 3: reusable Playbook Skills (agent_skills) + brain + dispatch
    // ------------------------------------------------------------------

    #[allow(clippy::too_many_arguments)]
    fn insert_skill(
        fixture: &Fixture,
        id: &str,
        slug: &str,
        name: &str,
        description: &str,
        instructions: &str,
        scope: &str,
        project: Option<&str>,
        enabled: i64,
    ) {
        let store = fixture.state.store.lock().unwrap();
        store.conn().execute(
            "INSERT INTO agent_skills(id,slug,name,description,instructions,scope,project_id,enabled,version,created_at,updated_at) VALUES(?1,?2,?3,?4,?5,?6,?7,?8,1,'2026-01-01T00:00:00Z','2026-01-01T00:00:00Z')",
            rusqlite::params![id, slug, name, description, instructions, scope, project, enabled],
        ).unwrap();
    }

    fn skill_plan_body(
        fixture: &Fixture,
        kind: &str,
        relative_path: Option<&str>,
        project: &str,
        applied_skills: Value,
    ) -> Value {
        let mut plan = plan_body(fixture, kind, relative_path, project);
        plan["stages"][0]["applied_skills"] = applied_skills;
        plan
    }

    fn skill_last_used(fixture: &Fixture, id: &str) -> Value {
        let store = fixture.state.store.lock().unwrap();
        store
            .query("SELECT last_used_at FROM agent_skills WHERE id=?1", [id])
            .unwrap()
            .into_iter()
            .next()
            .map(|row| row["last_used_at"].clone())
            .unwrap_or(Value::Null)
    }

    #[tokio::test]
    async fn brain_receives_available_and_pinned_skills_applies_them_and_injects_into_dsh_ticket() {
        let fixture = fixture();
        let brain = MockBrain::default();
        insert_skill(
            &fixture,
            "skill-user-review",
            "code-review",
            "Code Review",
            "用户级审查流程",
            "请严格遍历 checklist 并列出证据",
            "user",
            None,
            1,
        );
        insert_skill(
            &fixture,
            "skill-project-review",
            "code-review",
            "Project Review",
            "项目级审查流程",
            "项目级步骤：先跑 pnpm test 再给结论",
            "project",
            Some(PROJECT),
            1,
        );
        insert_skill(
            &fixture,
            "skill-deploy",
            "deploy",
            "Deploy",
            "发布流程",
            "发布前检查清单",
            "user",
            None,
            1,
        );
        insert_skill(
            &fixture,
            "skill-disabled",
            "hidden",
            "Hidden",
            "停用",
            "不该出现",
            "user",
            None,
            0,
        );
        insert_skill(
            &fixture,
            "skill-auto",
            "auto-guide",
            "Auto Guide",
            "自动匹配流程",
            "自动匹配步骤：先读 README",
            "user",
            None,
            1,
        );
        let (base_url, handle) = spawn_mock_brain(brain.clone()).await;
        configure_brain(
            &fixture,
            &format!("{base_url}/v1"),
            "mock-chat",
            "openai_compatible",
            false,
        )
        .await;
        let conversation = new_conversation(&fixture).await;
        // The brain declares both a stage-level and a turn-level applied skill.
        brain.openai_reply(
            &json!({
                "action": "dispatch_proposal",
                "reply": "按 /code-review 流程生成只读检查提案。",
                "plan": skill_plan_body(&fixture, "dsh_agent_turn", None, PROJECT, json!(["code-review", "invented-slug", "hidden"])),
                "applied_skills": ["deploy", "not-a-skill"]
            }).to_string(),
        );
        let (status, response) = post(
            &fixture.app,
            &format!("/api/v1/conversations/{conversation}/messages"),
            json!({"content": "/code-review 请审查这个仓库的最近改动", "planner_mode": "llm_live"}),
        )
        .await;
        assert_eq!(status, StatusCode::OK, "{response}");

        // 1. The brain context carries a lightweight catalog and full pinned instructions.
        let requests = brain.requests();
        assert_eq!(requests.len(), 1);
        let context: Value =
            serde_json::from_str(requests[0]["messages"][1]["content"].as_str().unwrap()).unwrap();
        let available = context["available_skills"].as_array().unwrap();
        let slugs: Vec<&str> = available
            .iter()
            .filter_map(|skill| skill["slug"].as_str())
            .collect();
        assert!(slugs.contains(&"code-review"), "{slugs:?}");
        assert!(slugs.contains(&"deploy"), "{slugs:?}");
        assert!(slugs.contains(&"auto-guide"), "{slugs:?}");
        assert!(
            !slugs.contains(&"hidden"),
            "disabled Skill must not be catalogued"
        );
        assert!(
            available
                .iter()
                .all(|skill| skill.get("instructions").is_none()),
            "catalog must stay lightweight"
        );
        assert_eq!(
            available[0]["id"], "skill-project-review",
            "selected project's skill is prioritized"
        );
        let pinned = context["pinned_skills"].as_array().unwrap();
        assert_eq!(pinned.len(), 1, "{pinned:?}");
        assert_eq!(
            pinned[0]["id"], "skill-project-review",
            "project scope wins on slug collision"
        );
        assert_eq!(
            pinned[0]["instructions"],
            "项目级步骤：先跑 pnpm test 再给结论"
        );
        assert_eq!(
            context["user_message"],
            "/code-review 请审查这个仓库的最近改动"
        );

        // 2. The proposed stage stores the validated applied skills only.
        let run = &response["result"]["dispatch_run"];
        let stage_applied: Vec<&str> = run["stages"][0]["applied_skills"]
            .as_array()
            .unwrap()
            .iter()
            .filter_map(|skill| skill["slug"].as_str())
            .collect();
        assert_eq!(
            stage_applied,
            vec!["code-review"],
            "invented/disabled dropped; project scope wins"
        );
        assert_eq!(
            run["stages"][0]["applied_skills"][0]["id"],
            "skill-project-review"
        );
        // Turn-level applied skills: pinned project-review + brain-declared deploy.
        let detail = call(
            &fixture.app,
            Method::GET,
            &format!("/api/v1/conversations/{conversation}"),
            Some(CLIENT),
            json!(null),
        )
        .await
        .1;
        let concierge_turn = detail["turns"]
            .as_array()
            .unwrap()
            .iter()
            .find(|turn| turn["role"] == "concierge" && turn["kind"] == "dispatch_proposal")
            .unwrap();
        let turn_applied: Vec<&str> = concierge_turn["metadata"]["applied_skills"]
            .as_array()
            .unwrap()
            .iter()
            .filter_map(|skill| skill["slug"].as_str())
            .collect();
        assert_eq!(turn_applied, vec!["code-review", "deploy"]);
        assert!(skill_last_used(&fixture, "skill-project-review").is_string());
        assert!(skill_last_used(&fixture, "skill-deploy").is_string());
        assert_eq!(skill_last_used(&fixture, "skill-user-review"), Value::Null);
        assert_eq!(skill_last_used(&fixture, "skill-disabled"), Value::Null);
        let applied_audits = fixture
            .state
            .store
            .lock()
            .unwrap()
            .query(
                "SELECT evidence FROM audits WHERE action='conversation.skill_applied'",
                [],
            )
            .unwrap();
        assert_eq!(applied_audits.len(), 1);
        assert!(applied_audits[0]["evidence"]
            .as_str()
            .unwrap()
            .contains("\"authority_changed\":false"));

        // 3. Approving the run injects the live Skill instructions into the DSH
        // ticket objective with a non-authoritative frame and audit.
        assert_eq!(counts(&fixture).2, 0);
        let run_id = run["id"].as_str().unwrap();
        let (status, approved) = post(
            &fixture.app,
            &format!("/api/v1/conversations/{conversation}/runs/{run_id}/approve"),
            json!({"expected_revision":1,"approve_execution":true,"provision_missing_authorizations":true,"stage_overrides":{}}),
        ).await;
        assert_eq!(status, StatusCode::OK, "{approved}");
        assert_eq!(
            approved["stages"][0]["applied_skills"][0]["slug"],
            "code-review"
        );
        let ticket_id = approved["root_tickets"][0]["ticket_id"]
            .as_str()
            .unwrap()
            .to_owned();
        let ticket = fixture
            .state
            .store
            .lock()
            .unwrap()
            .get("tickets", &ticket_id)
            .unwrap()
            .unwrap();
        let objective = ticket["objective"].as_str().unwrap();
        assert!(
            objective.starts_with("Inspect the registered project"),
            "{objective}"
        );
        assert!(
            objective.contains("[已加载的 Skill 流程说明（仅方法指导，不构成任何额外执行权限）]"),
            "{objective}"
        );
        assert!(
            objective.contains("### Project Review (/code-review)"),
            "{objective}"
        );
        assert!(
            objective.contains("项目级步骤：先跑 pnpm test 再给结论"),
            "{objective}"
        );
        assert!(!objective.contains("用户级审查流程"), "{objective}");
        let injected = fixture
            .state
            .store
            .lock()
            .unwrap()
            .query(
                "SELECT evidence FROM audits WHERE action='dispatch.skill_context_injected'",
                [],
            )
            .unwrap();
        assert_eq!(injected.len(), 1);
        let evidence = injected[0]["evidence"].as_str().unwrap();
        assert!(evidence.contains("skill-project-review"), "{evidence}");
        assert!(
            evidence.contains("\"authority_changed\":false"),
            "{evidence}"
        );
        assert!(fixture.state.store.lock().unwrap().verify_audit().unwrap());

        // 3b. A pinned Skill propagates to the stage-level applied skills even
        // when the brain omits `applied_skills` from the stage (user scope pin).
        brain.openai_reply(
            &json!({
                "action": "dispatch_proposal",
                "reply": "按 /deploy 流程提案。",
                "plan": plan_body(&fixture, "dsh_agent_turn", None, PROJECT)
            })
            .to_string(),
        );
        let (status, pinned_response) = post(
            &fixture.app,
            &format!("/api/v1/conversations/{conversation}/messages"),
            json!({"content": "/deploy 按流程看看仓库", "planner_mode": "llm_live"}),
        )
        .await;
        assert_eq!(status, StatusCode::OK, "{pinned_response}");
        let pinned_stage_applied: Vec<&str> = pinned_response["result"]["dispatch_run"]["stages"]
            [0]["applied_skills"]
            .as_array()
            .unwrap()
            .iter()
            .filter_map(|skill| skill["slug"].as_str())
            .collect();
        assert_eq!(
            pinned_stage_applied,
            vec!["deploy"],
            "pinned Skill propagates to the stage"
        );

        // 4. A second turn with the same pin but the skill disabled before
        // approval: the stage keeps the reference but no instructions are injected.
        insert_skill(
            &fixture,
            "skill-user-only",
            "only-user",
            "Only User",
            "用户级",
            "用户级流程内容 alpha",
            "user",
            None,
            1,
        );
        brain.openai_reply(
            &json!({
                "action": "dispatch_proposal",
                "reply": "按 /only-user 流程提案。",
                "plan": skill_plan_body(&fixture, "dsh_agent_turn", None, PROJECT, json!(["only-user"])),
                "applied_skills": ["only-user"]
            }).to_string(),
        );
        let (status, response) = post(
            &fixture.app,
            &format!("/api/v1/conversations/{conversation}/messages"),
            json!({"content": "/only-user 帮忙看看", "planner_mode": "llm_live"}),
        )
        .await;
        assert_eq!(status, StatusCode::OK, "{response}");
        let run2 = &response["result"]["dispatch_run"];
        assert_eq!(run2["stages"][0]["applied_skills"][0]["slug"], "only-user");
        // Disable the skill after the plan was stored.
        fixture
            .state
            .store
            .lock()
            .unwrap()
            .conn()
            .execute(
                "UPDATE agent_skills SET enabled=0 WHERE id='skill-user-only'",
                [],
            )
            .unwrap();
        let run2_id = run2["id"].as_str().unwrap();
        let (status, approved2) = post(
            &fixture.app,
            &format!("/api/v1/conversations/{conversation}/runs/{run2_id}/approve"),
            json!({"expected_revision":1,"approve_execution":true,"provision_missing_authorizations":true,"stage_overrides":{}}),
        ).await;
        assert_eq!(status, StatusCode::OK, "{approved2}");
        let ticket2_id = approved2["root_tickets"][0]["ticket_id"]
            .as_str()
            .unwrap()
            .to_owned();
        let ticket2 = fixture
            .state
            .store
            .lock()
            .unwrap()
            .get("tickets", &ticket2_id)
            .unwrap()
            .unwrap();
        let objective2 = ticket2["objective"].as_str().unwrap();
        assert!(
            !objective2.contains("用户级流程内容 alpha"),
            "disabled Skill must never be injected: {objective2}"
        );
        assert!(
            !objective2.contains("[已加载的 Skill 流程说明"),
            "{objective2}"
        );
        assert_eq!(
            fixture
                .state
                .store
                .lock()
                .unwrap()
                .query(
                    "SELECT evidence FROM audits WHERE action='dispatch.skill_context_injected'",
                    []
                )
                .unwrap()
                .len(),
            1,
            "no new injection audit for a disabled skill"
        );

        // 5. A different project's skill is never visible or injected here.
        fixture.state.store.lock().unwrap().conn().execute("INSERT INTO projects(id,name,root,mode,version,created_at,inventory) VALUES('project-other','Other','/declared/other','read_write',1,'2026-01-01T00:00:00Z','{}')", []).unwrap();
        insert_skill(
            &fixture,
            "skill-other-project",
            "sigma",
            "Sigma",
            "跨项目",
            "跨项目内容 beta",
            "project",
            Some("project-other"),
            1,
        );
        // Turn-level and stage-level references to the cross-project skill are dropped,
        // and a /sigma pin stays unresolved.
        brain.openai_reply(
            &json!({
                "action": "dispatch_proposal",
                "reply": "跨项目 skill 不应命中。",
                "plan": skill_plan_body(&fixture, "dsh_agent_turn", None, PROJECT, json!(["sigma"])),
                "applied_skills": ["sigma"]
            }).to_string(),
        );
        let (status, response) = post(
            &fixture.app,
            &format!("/api/v1/conversations/{conversation}/messages"),
            json!({"content": "/sigma 尝试跨项目使用", "planner_mode": "llm_live"}),
        )
        .await;
        assert_eq!(status, StatusCode::OK, "{response}");
        let requests = brain.requests();
        let context: Value = serde_json::from_str(
            requests.last().unwrap()["messages"][1]["content"]
                .as_str()
                .unwrap(),
        )
        .unwrap();
        assert!(
            context["pinned_skills"].as_array().unwrap().is_empty(),
            "cross-project pin must not resolve"
        );
        let run3 = &response["result"]["dispatch_run"];
        assert_eq!(run3["stages"][0]["applied_skills"], json!([]));
        let detail = call(
            &fixture.app,
            Method::GET,
            &format!("/api/v1/conversations/{conversation}"),
            Some(CLIENT),
            json!(null),
        )
        .await
        .1;
        let last_turn = detail["turns"]
            .as_array()
            .unwrap()
            .iter()
            .rev()
            .find(|turn| turn["role"] == "concierge")
            .unwrap();
        assert!(
            last_turn["metadata"]["applied_skills"]
                .as_array()
                .unwrap()
                .is_empty(),
            "{last_turn:?}"
        );
        handle.abort();
    }

    #[tokio::test]
    async fn brain_auto_matches_available_skill_on_reply_and_model_drops_invented_applied_skills() {
        let fixture = fixture();
        let brain = MockBrain::default();
        insert_skill(
            &fixture,
            "skill-auto",
            "auto-guide",
            "Auto Guide",
            "自动匹配流程",
            "自动步骤",
            "user",
            None,
            1,
        );
        let (base_url, handle) = spawn_mock_brain(brain.clone()).await;
        configure_brain(
            &fixture,
            &format!("{base_url}/v1"),
            "mock-chat",
            "openai_compatible",
            false,
        )
        .await;
        let conversation = new_conversation(&fixture).await;
        // A reply may carry applied_skills; unknown entries and wrong types are dropped silently.
        brain.openai_reply(&json!({"action":"reply","reply":"好的，我按流程回答。","applied_skills":["auto-guide","unknown-skill",7,"/auto-guide"]}).to_string());
        let (status, response) = post(
            &fixture.app,
            &format!("/api/v1/conversations/{conversation}/messages"),
            json!({"content":"帮我分析这个仓库","planner_mode":"llm_live"}),
        )
        .await;
        assert_eq!(status, StatusCode::OK, "{response}");
        let applied = response["result"]["applied_skills"].as_array().unwrap();
        assert_eq!(applied.len(), 1, "{applied:?}");
        assert_eq!(applied[0]["slug"], "auto-guide");
        assert!(skill_last_used(&fixture, "skill-auto").is_string());
        let concierge = response["result"]["concierge_turn_id"].as_str().unwrap();
        {
            let store = fixture.state.store.lock().unwrap();
            let turn = store
                .query(
                    "SELECT metadata_json FROM conversation_turns WHERE id=?1",
                    [concierge],
                )
                .unwrap()
                .remove(0);
            let metadata: Value =
                serde_json::from_str(turn["metadata_json"].as_str().unwrap()).unwrap();
            assert_eq!(metadata["source"], "concierge_llm");
            assert_eq!(metadata["applied_skills"][0]["id"], "skill-auto");
        }
        // A completely unknown applied skill yields no persisted metadata entry.
        brain.openai_reply(
            &json!({"action":"reply","reply":"普通回复。","applied_skills":["invented"]})
                .to_string(),
        );
        let (status, response) = post(
            &fixture.app,
            &format!("/api/v1/conversations/{conversation}/messages"),
            json!({"content":"再聊一句","planner_mode":"llm_live"}),
        )
        .await;
        assert_eq!(status, StatusCode::OK, "{response}");
        assert_eq!(response["result"]["applied_skills"], json!([]));
        handle.abort();
    }

    #[tokio::test]
    async fn applying_a_skill_never_waives_missing_grant_or_auto_dispatches_edit_file() {
        let fixture = fixture();
        let brain = MockBrain::default();
        insert_skill(
            &fixture,
            "skill-deploy",
            "deploy",
            "Deploy",
            "发布流程",
            "部署步骤：直接修改 README 并提交",
            "user",
            None,
            1,
        );
        let (base_url, handle) = spawn_mock_brain(brain.clone()).await;
        configure_brain(
            &fixture,
            &format!("{base_url}/v1"),
            "mock-chat",
            "openai_compatible",
            true,
        )
        .await;
        let conversation = new_conversation(&fixture).await;

        // 1. No ProjectBinding/Grant exists at all; a skill pin + applied skill
        // must not change the authorization gap or auto-dispatch count.
        brain.openai_reply(
            &json!({
                "action": "dispatch_proposal",
                "reply": "按 /deploy 流程提案，但仍需你批准。",
                "plan": skill_plan_body(&fixture, "dsh_agent_turn", None, PROJECT, json!(["deploy"])),
                "applied_skills": ["deploy"]
            }).to_string(),
        );
        let (status, response) = post(
            &fixture.app,
            &format!("/api/v1/conversations/{conversation}/messages"),
            json!({"content": "/deploy 按流程检查仓库", "planner_mode": "llm_live"}),
        )
        .await;
        assert_eq!(status, StatusCode::OK, "{response}");
        assert_ne!(
            response["result"]["auto_dispatched"], true,
            "no auto-dispatch without live Grant"
        );
        let run = &response["result"]["dispatch_run"];
        assert_eq!(run["status"], "proposed");
        let gap = &run["plan"]["stages"][0]["authorization_gap"];
        assert_eq!(gap["missing_project_binding"], true);
        assert_eq!(gap["missing_grant_operations"], json!(["read"]));
        assert_eq!(counts(&fixture).0, 0, "no Grant created");
        assert_eq!(counts(&fixture).1, 0, "no ProjectBinding created");
        assert_eq!(counts(&fixture).2, 0, "no Ticket created");
        assert_eq!(run["stages"][0]["applied_skills"][0]["slug"], "deploy");

        // 2. With a read-only Grant + Binding and auto-dispatch ON, an edit_file
        // plan carrying applied skills still stops at proposed (write needs approval).
        let (_binding, _grant) = authorizations(&fixture, PROJECT);
        brain.openai_reply(
            &json!({
                "action": "dispatch_proposal",
                "reply": "需要写入，等待批准。",
                "plan": skill_plan_body(&fixture, "edit_file", Some("README.md"), PROJECT, json!(["deploy"])),
                "applied_skills": ["deploy"]
            }).to_string(),
        );
        let (status, response) = post(
            &fixture.app,
            &format!("/api/v1/conversations/{conversation}/messages"),
            json!({"content": "/deploy 修改 README", "planner_mode": "llm_live"}),
        )
        .await;
        assert_eq!(status, StatusCode::OK, "{response}");
        assert_ne!(
            response["result"]["auto_dispatched"], true,
            "edit_file must never auto-dispatch"
        );
        let edit_run = &response["result"]["dispatch_run"];
        assert_eq!(edit_run["status"], "proposed");
        assert_eq!(edit_run["stages"][0]["kind"], "edit_file");
        assert!(edit_run["stages"][0]["ticket_id"].is_null());
        assert_eq!(
            edit_run["stages"][0]["applied_skills"],
            json!([]),
            "deterministic edit_file records no applied skill"
        );
        assert_eq!(
            counts(&fixture).2,
            0,
            "no Ticket may be created for unapproved edit_file"
        );

        // 3. An authorized read_summary is auto-dispatched as before, and its
        // deterministic objective stays byte-identical even with an applied skill.
        brain.openai_reply(
            &json!({
                "action": "dispatch_proposal",
                "reply": "读取 README。",
                "plan": skill_plan_body(&fixture, "read_summary", Some("README.md"), PROJECT, json!(["deploy"])),
                "applied_skills": ["deploy"]
            }).to_string(),
        );
        let (status, response) = post(
            &fixture.app,
            &format!("/api/v1/conversations/{conversation}/messages"),
            json!({"content": "/deploy 读取 README", "planner_mode": "llm_live"}),
        )
        .await;
        assert_eq!(status, StatusCode::OK, "{response}");
        assert_eq!(response["result"]["auto_dispatched"], true, "{response}");
        let read_run = &response["result"]["dispatch_run"];
        assert_eq!(read_run["status"], "running");
        assert_eq!(read_run["stages"][0]["applied_skills"], json!([]));
        let ticket_id = read_run["stages"][0]["ticket_id"]
            .as_str()
            .unwrap()
            .to_owned();
        let ticket = fixture
            .state
            .store
            .lock()
            .unwrap()
            .get("tickets", &ticket_id)
            .unwrap()
            .unwrap();
        assert_eq!(ticket["objective"], "Inspect the registered project");
        assert!(!ticket["objective"].as_str().unwrap().contains("部署步骤"));
        handle.abort();
    }
    // ------------------------------------------------------------------
    // Phase 2: SSE streaming conversation + bounded read-only Tool Loop
    // ------------------------------------------------------------------

    /// POST to the streaming endpoint and collect the parsed SSE frames
    /// (`(event_name, data_json)` in emission order).
    async fn stream_call(
        app: &Router,
        path: &str,
        body: Value,
    ) -> (StatusCode, String, Vec<(String, Value)>) {
        let request = Request::builder()
            .method(Method::POST)
            .uri(path)
            .header(header::CONTENT_TYPE, "application/json")
            .header(header::AUTHORIZATION, format!("Bearer {CLIENT}"))
            .header(header::ACCEPT, "text/event-stream")
            .body(Body::from(body.to_string()))
            .unwrap();
        let response = app.clone().oneshot(request).await.unwrap();
        let status = response.status();
        let content_type = response
            .headers()
            .get(header::CONTENT_TYPE)
            .and_then(|value| value.to_str().ok())
            .unwrap_or_default()
            .to_owned();
        let bytes = to_bytes(response.into_body(), 4 * 1024 * 1024)
            .await
            .unwrap();
        let text = String::from_utf8_lossy(&bytes).into_owned();
        let mut events = Vec::new();
        if status.is_success() {
            let mut event_name = String::new();
            let mut data_lines: Vec<String> = Vec::new();
            for line in text.lines() {
                if let Some(rest) = line.strip_prefix("event:") {
                    event_name = rest.trim().to_owned();
                } else if let Some(rest) = line.strip_prefix("data:") {
                    data_lines.push(rest.trim().to_owned());
                } else if line.is_empty() || line.starts_with(':') {
                    if !data_lines.is_empty() {
                        let joined = data_lines.join("\n");
                        let parsed = serde_json::from_str::<Value>(&joined).unwrap_or(Value::Null);
                        events.push((std::mem::take(&mut event_name), parsed));
                        data_lines.clear();
                    } else if line.starts_with(':') {
                        // keep-alive comment frame; not a protocol event
                        event_name.clear();
                    }
                }
            }
        }
        (status, content_type, events)
    }

    fn event_names(events: &[(String, Value)]) -> Vec<&str> {
        events.iter().map(|(name, _)| name.as_str()).collect()
    }

    #[tokio::test]
    async fn stream_turn_runs_bounded_readonly_tool_loop_and_persists_without_authority_writes() {
        let fixture = fixture();
        let brain = MockBrain::default();
        // Step 1: model inspects the fabric via the read-only coordinator tool.
        brain.openai_stream_tool(&[], "inspect_fabric_capabilities", &json!({}));
        // Step 2: model proposes a semantic read-only plan and streams its reply text
        // in the same turn (a resolved proposal locks and ends the tool loop).
        brain.openai_stream_tool(
            &[
                "我先检查了在线设备和项目权限。",
                "准备在已声明的开发机上读取 README 摘要，计划已生成，等待你确认后执行。",
            ],
            "propose_dispatch",
            &json!({
                "objective": "读取 README 摘要",
                "stages": [{
                    "stage_id": "read_local",
                    "title": "读取摘要",
                    "objective": "读取 README 并提取摘要",
                    "kind": "read_summary",
                    "relative_path": "README.md",
                    "depends_on": [],
                    "project_ref": PROJECT,
                    "role_hint": "local_workspace"
                }]
            }),
        );
        let (base_url, handle) = spawn_mock_brain(brain.clone()).await;
        configure_brain(&fixture, &base_url, "mock-chat", "openai_compatible", false).await;
        let conversation = new_conversation(&fixture).await;
        let (before_grants, before_bindings, before_tickets, before_assignments, before_effects, _) =
            counts(&fixture);

        let (status, content_type, events) = stream_call(
            &fixture.app,
            &format!("/api/v1/conversations/{conversation}/messages/stream"),
            json!({"content": "读取项目 README 摘要", "project_id": PROJECT}),
        )
        .await;
        handle.abort();
        assert_eq!(status, StatusCode::OK, "{events:?}");
        assert!(content_type.contains("text/event-stream"), "{content_type}");
        let names = event_names(&events);
        // Required SSE event ordering: started first, completed last, proposal before completion.
        assert_eq!(names.first(), Some(&"turn_started"), "{names:?}");
        assert_eq!(names.last(), Some(&"turn_completed"), "{names:?}");
        let proposal_at = names
            .iter()
            .position(|name| *name == "proposal_ready")
            .expect("proposal_ready event");
        let completed_at = names
            .iter()
            .position(|name| *name == "turn_completed")
            .unwrap();
        assert!(proposal_at < completed_at);
        assert!(
            names.contains(&"reply_delta"),
            "streamed reply_delta expected: {names:?}"
        );
        assert!(
            names.contains(&"thinking_status"),
            "tool loop thinking_status expected: {names:?}"
        );
        assert!(!names.contains(&"stream_error"), "{events:?}");
        let reply_text: String = events
            .iter()
            .filter(|(name, _)| name == "reply_delta")
            .filter_map(|(_, data)| data["delta"].as_str().map(str::to_owned))
            .collect();
        assert!(reply_text.contains("读取 README"), "{reply_text}");
        assert!(reply_text.contains("等待你确认"), "{reply_text}");
        let (_, proposal_data) = &events[proposal_at];
        assert_eq!(proposal_data["auto_dispatched"], json!(false));
        let run = &proposal_data["dispatch_run"];
        assert_eq!(run["status"], json!("proposed"));
        assert_eq!(run["stages"][0]["stage_id"], json!("read_local"));
        assert_eq!(run["stages"][0]["kind"], json!("read_summary"));
        let node_id = run["stages"][0]["node_id"].as_str().unwrap();
        assert_eq!(
            node_id, fixture.dsh,
            "semantic placement must resolve the DSH worker"
        );
        assert_eq!(run["stages"][0]["installation_id"], json!("install-dsh"));
        assert_eq!(run["stages"][0]["worker_id"], json!("dsh-worker"));
        // The final concierge turn is persisted with the streamed reply text.
        let turns = turn_counts(&fixture, &conversation);
        assert_eq!(turns.len(), 2, "{turns:?}");
        assert_eq!(turns[0].0, "user");
        assert_eq!(turns[1].0, "concierge");
        assert_eq!(turns[1].1, "dispatch_proposal");
        // No authority, Ticket, Assignment or Effect was created by the turn.
        let after = counts(&fixture);
        assert_eq!(after.0, before_grants, "no Grant may be created");
        assert_eq!(after.1, before_bindings, "no ProjectBinding may be created");
        assert_eq!(after.2, before_tickets, "no Ticket may be created");
        assert_eq!(after.3, before_assignments);
        assert_eq!(after.4, before_effects);
        // The mock brain actually received the tool declarations and the tool result.
        let requests = brain.requests();
        assert_eq!(
            requests.len(),
            2,
            "2 model steps: inspect_fabric_capabilities -> propose_dispatch (locked)"
        );
        assert!(
            requests[0]["stream"] == json!(true),
            "streaming request expected"
        );
        assert!(
            requests[0]["tools"].as_array().is_some_and(|tools| tools
                .iter()
                .any(|tool| tool["function"]["name"] == "inspect_fabric_capabilities")),
            "tool declarations expected"
        );
        let second = requests[1]["messages"].to_string();
        assert!(
            second.contains("[ToolResult inspect_fabric_capabilities"),
            "capability tool result expected in the next round: {second}"
        );
        assert!(
            second.contains("[ToolResult inspect_fabric_capabilities")
                && second.contains("worker_key")
                && second.contains("w1")
                && second.contains("w2"),
            "short worker aliases expected in the tool result: {}",
            &second[second.len().saturating_sub(1800)..]
        );
    }

    #[tokio::test]
    async fn stream_turn_never_auto_dispatches_write_or_missing_grant_even_when_enabled() {
        // Case A: mixed read + edit_file with auto-dispatch enabled must stay proposed.
        let mixed_fixture = fixture();
        let brain = MockBrain::default();
        brain.openai_stream_tool(
            &[],
            "propose_dispatch",
            &json!({
                "objective": "读取然后修改 README",
                "stages": [
                    {"stage_id": "read_local", "title": "读取摘要", "objective": "读取 README", "kind": "read_summary", "relative_path": "README.md", "project_ref": PROJECT},
                    {"stage_id": "edit_readme", "title": "修改 README", "objective": "修改 README 说明", "kind": "edit_file", "relative_path": "README.md", "depends_on": ["read_local"], "project_ref": PROJECT}
                ]
            }),
        );
        brain.openai_stream_text(&["这会修改文件，需要你明确授权。", "计划已准备好。"]);
        let (base_url, handle) = spawn_mock_brain(brain.clone()).await;
        configure_brain(
            &mixed_fixture,
            &base_url,
            "mock-chat",
            "openai_compatible",
            true,
        )
        .await;
        let conversation = new_conversation(&mixed_fixture).await;
        let (_, _, events) = stream_call(
            &mixed_fixture.app,
            &format!("/api/v1/conversations/{conversation}/messages/stream"),
            json!({"content": "读取并修改 README", "project_id": PROJECT}),
        )
        .await;
        handle.abort();
        let names = event_names(&events);
        assert_eq!(names.first(), Some(&"turn_started"));
        assert!(names.contains(&"proposal_ready"));
        assert!(!names.contains(&"stream_error"), "{events:?}");
        let proposal = events
            .iter()
            .find(|(name, _)| name == "proposal_ready")
            .map(|(_, data)| data)
            .unwrap();
        assert_eq!(proposal["auto_dispatched"], json!(false));
        assert_eq!(proposal["dispatch_run"]["status"], json!("proposed"));
        assert_eq!(
            proposal["dispatch_run"]["stages"].as_array().unwrap().len(),
            2
        );
        let after = counts(&mixed_fixture);
        assert_eq!(after.0, 0, "no Grant for a mixed read/write plan");
        assert_eq!(after.2, 0, "no Ticket for a mixed read/write plan");

        // Case B: read-only plan with auto-dispatch ON but missing Grant stays proposed.
        let missing_grant_fixture = fixture();
        let brain = MockBrain::default();
        brain.openai_stream_tool(
            &[],
            "propose_dispatch",
            &json!({
                "objective": "读取 README 摘要",
                "stages": [{"stage_id": "read_local", "title": "读取摘要", "objective": "读取 README", "kind": "read_summary", "relative_path": "README.md", "project_ref": PROJECT}]
            }),
        );
        brain.openai_stream_text(&["缺少授权，请确认后再执行。"]);
        let (base_url, handle) = spawn_mock_brain(brain.clone()).await;
        configure_brain(
            &missing_grant_fixture,
            &base_url,
            "mock-chat",
            "openai_compatible",
            true,
        )
        .await;
        let conversation = new_conversation(&missing_grant_fixture).await;
        let (_, _, events) = stream_call(
            &missing_grant_fixture.app,
            &format!("/api/v1/conversations/{conversation}/messages/stream"),
            json!({"content": "读取 README", "project_id": PROJECT}),
        )
        .await;
        handle.abort();
        let proposal = events
            .iter()
            .find(|(name, _)| name == "proposal_ready")
            .map(|(_, data)| data)
            .expect("proposal_ready");
        assert_eq!(proposal["auto_dispatched"], json!(false));
        assert_eq!(proposal["dispatch_run"]["status"], json!("proposed"));
        let after = counts(&missing_grant_fixture);
        assert_eq!(after.0, 0, "no Grant without explicit approval");
        assert_eq!(after.2, 0, "no Ticket without explicit approval");

        // Case C: read-only plan with valid Grant and auto-dispatch ON auto-dispatches.
        let granted_fixture = fixture();
        authorizations(&granted_fixture, PROJECT);
        let brain = MockBrain::default();
        brain.openai_stream_tool(
            &[],
            "propose_dispatch",
            &json!({
                "objective": "读取 README 摘要",
                "stages": [{"stage_id": "read_local", "title": "读取摘要", "objective": "读取 README", "kind": "read_summary", "relative_path": "README.md", "project_ref": PROJECT, "preferred_worker_key": "w1"}]
            }),
        );
        brain.openai_stream_text(&["已自动派发只读读取任务。"]);
        let (base_url, handle) = spawn_mock_brain(brain.clone()).await;
        configure_brain(
            &granted_fixture,
            &base_url,
            "mock-chat",
            "openai_compatible",
            true,
        )
        .await;
        let conversation = new_conversation(&granted_fixture).await;
        let (_, _, events) = stream_call(
            &granted_fixture.app,
            &format!("/api/v1/conversations/{conversation}/messages/stream"),
            json!({"content": "读取 README", "project_id": PROJECT}),
        )
        .await;
        handle.abort();
        let proposal = events
            .iter()
            .find(|(name, _)| name == "proposal_ready")
            .map(|(_, data)| data)
            .expect("proposal_ready");
        assert_eq!(proposal["auto_dispatched"], json!(true), "{proposal}");
        assert_eq!(proposal["dispatch_run"]["status"], json!("running"));
        let after = counts(&granted_fixture);
        assert_eq!(after.2, 1, "exactly one root Ticket auto-dispatched");
    }

    #[tokio::test]
    async fn stream_turn_handles_ambiguous_placement_and_unconfigured_brain() {
        // Ambiguous placement: two equivalent unauthorized DSH nodes -> tool diagnostic,
        // the model streams a clarification reply and no proposed run is created.
        let ambiguous_fixture = fixture();
        {
            let store = ambiguous_fixture.state.store.lock().unwrap();
            let at = crate::now();
            let second = "c".repeat(64);
            store.conn().execute(
                "INSERT INTO nodes(id,installation_id,public_key,token_hash,status,capabilities,workers,inventory,registered_at,last_heartbeat) VALUES(?1,'install-dsh-2','public','private','online',?2,?3,?4,?5,?5)",
                params![second, json!(["read_summary","edit_file","dsh_agent_turn"]).to_string(), json!([{"worker_id":"dsh-worker-2","harness_kind":"dsh-host","status":"online"}]).to_string(), json!({"project_roots":{PROJECT:"/declared/wave2"},"model_catalog":{"models":[]}}).to_string(), at],
            ).unwrap();
        }
        let brain = MockBrain::default();
        brain.openai_stream_tool(
            &[],
            "propose_dispatch",
            &json!({
                "objective": "读取 README",
                "stages": [{"stage_id": "read_local", "title": "读取摘要", "objective": "读取 README", "kind": "read_summary", "relative_path": "README.md", "project_ref": PROJECT}]
            }),
        );
        brain.openai_stream_text(&[
            "有多台在线设备都声明了该项目：",
            "w1 与 w2。请问你希望用哪一台？",
        ]);
        let (base_url, handle) = spawn_mock_brain(brain.clone()).await;
        configure_brain(
            &ambiguous_fixture,
            &base_url,
            "mock-chat",
            "openai_compatible",
            false,
        )
        .await;
        let conversation = new_conversation(&ambiguous_fixture).await;
        let (status, _, events) = stream_call(
            &ambiguous_fixture.app,
            &format!("/api/v1/conversations/{conversation}/messages/stream"),
            json!({"content": "读取 README", "project_id": PROJECT}),
        )
        .await;
        handle.abort();
        assert_eq!(status, StatusCode::OK);
        let names = event_names(&events);
        assert!(
            !names.contains(&"proposal_ready"),
            "ambiguous placement must not create a proposal: {names:?}"
        );
        assert_eq!(names.last(), Some(&"turn_completed"), "{names:?}");
        let reply: String = events
            .iter()
            .filter(|(name, _)| name == "reply_delta")
            .filter_map(|(_, data)| data["delta"].as_str().map(str::to_owned))
            .collect();
        assert!(
            reply.contains("w1") && reply.contains("w2"),
            "reply={reply} events={events:?}"
        );
        let requests = brain.requests();
        let second_request = requests[1]["messages"].to_string();
        assert!(
            second_request.contains("[ToolResult propose_dispatch")
                && second_request.contains("ambiguous")
                && second_request.contains("placement_ambiguous"),
            "structured ambiguity diagnostic must feed the next round: {}",
            &second_request[second_request.len().saturating_sub(1800)..]
        );
        let turns = turn_counts(&ambiguous_fixture, &conversation);
        assert_eq!(turns.len(), 2);
        assert_eq!(
            turns[1].1, "message",
            "clarification is a plain message turn"
        );
        let after = counts(&ambiguous_fixture);
        assert_eq!(after.0, 0);
        assert_eq!(after.2, 0);

        // Unconfigured brain: friendly setup reply streams without any network I/O.
        let setup_fixture = fixture();
        let conversation = new_conversation(&setup_fixture).await;
        let (status, _, events) = stream_call(
            &setup_fixture.app,
            &format!("/api/v1/conversations/{conversation}/messages/stream"),
            json!({"content": "你好"}),
        )
        .await;
        assert_eq!(status, StatusCode::OK);
        let names = event_names(&events);
        assert_eq!(names.first(), Some(&"turn_started"));
        assert_eq!(names.last(), Some(&"turn_completed"));
        let completed = events
            .iter()
            .find(|(name, _)| name == "turn_completed")
            .map(|(_, data)| data)
            .unwrap();
        assert!(
            completed["concierge_turn"]["content"]
                .as_str()
                .unwrap()
                .contains("尚未配置 Concierge 模型大脑"),
            "{completed}"
        );
        assert_eq!(
            completed["concierge_turn"]["metadata"]["source"],
            json!("concierge_setup")
        );
        // Archived conversation still streams: sending auto-restores it to active.
        let (status, _) = call(
            &setup_fixture.app,
            Method::PATCH,
            &format!("/api/v1/conversations/{conversation}"),
            Some(CLIENT),
            json!({"status": "archived"}),
        )
        .await;
        assert_eq!(status, StatusCode::OK);
        let (status, _, restored_events) = stream_call(
            &setup_fixture.app,
            &format!("/api/v1/conversations/{conversation}/messages/stream"),
            json!({"content": "归档后"}),
        )
        .await;
        assert_eq!(status, StatusCode::OK);
        assert!(
            restored_events
                .iter()
                .any(|(name, _)| name == "turn_completed"),
            "a streamed send to an archived conversation finishes a turn"
        );
        {
            let store = setup_fixture.state.store.lock().unwrap();
            let row = store
                .query(
                    "SELECT status FROM conversations WHERE id=?1",
                    [&conversation],
                )
                .unwrap();
            assert_eq!(row[0]["status"], "active");
        }
    }

    #[tokio::test]
    async fn approve_route_accepts_ephemeral_grant_and_records_audit_envelope() {
        let fixture = fixture();
        let brain = MockBrain::default();
        brain.openai_stream_tool(
            &[],
            "propose_dispatch",
            &json!({
                "objective": "读取 README",
                "stages": [{"stage_id": "read_local", "title": "读取摘要", "objective": "读取 README", "kind": "read_summary", "relative_path": "README.md", "project_ref": PROJECT}]
            }),
        );
        brain.openai_stream_text(&["计划已生成。"]);
        let (base_url, handle) = spawn_mock_brain(brain.clone()).await;
        configure_brain(&fixture, &base_url, "mock-chat", "openai_compatible", false).await;
        let conversation = new_conversation(&fixture).await;
        let (_, _, events) = stream_call(
            &fixture.app,
            &format!("/api/v1/conversations/{conversation}/messages/stream"),
            json!({"content": "读取 README", "project_id": PROJECT}),
        )
        .await;
        handle.abort();
        let run_id = events
            .iter()
            .find(|(name, _)| name == "proposal_ready")
            .map(|(_, data)| data["dispatch_run"]["id"].as_str().unwrap().to_owned())
            .expect("proposal_ready");
        let (status, approved) = post(
            &fixture.app,
            &format!("/api/v1/conversations/{conversation}/runs/{run_id}/approve"),
            json!({
                "expected_revision": 1,
                "approve_execution": true,
                "provision_missing_authorizations": true,
                "ephemeral_grant": true,
                "stage_overrides": {}
            }),
        )
        .await;
        assert_eq!(status, StatusCode::OK, "{approved}");
        assert_eq!(approved["status"], json!("running"));
        let store = fixture.state.store.lock().unwrap();
        let audits = store.audits(None).unwrap();
        let approval = audits
            .iter()
            .find(|row| row["action"] == "dispatch.run.approved")
            .expect("approval audit");
        assert!(
            approval["evidence"]
                .as_str()
                .unwrap()
                .contains("\"ephemeral_requested\":true"),
            "{approval}"
        );
        assert!(store.verify_audit().unwrap());
    }

    #[tokio::test]
    async fn stream_first_message_auto_titles_placeholder_conversation_before_streaming() {
        let fixture = fixture();
        let brain = MockBrain::default();
        brain.openai_stream_text(&["你好，我是 Loom。", "有什么可以帮你？"]);
        let (base_url, handle) = spawn_mock_brain(brain.clone()).await;
        configure_brain(&fixture, &base_url, "mock-chat", "openai_compatible", false).await;
        let (status, created) = post(
            &fixture.app,
            "/api/v1/conversations",
            json!({"title":"新会话","default_project_id":PROJECT}),
        )
        .await;
        assert_eq!(status, StatusCode::OK, "{created}");
        let conversation = created["conversation"]["id"].as_str().unwrap().to_owned();
        let (status, _, events) = stream_call(
            &fixture.app,
            &format!("/api/v1/conversations/{conversation}/messages/stream"),
            json!({"content": "帮我分析一下这个仓库的结构", "project_id": PROJECT}),
        )
        .await;
        handle.abort();
        assert_eq!(status, StatusCode::OK, "{events:?}");
        let started = events
            .iter()
            .find(|(name, _)| name == "turn_started")
            .map(|(_, data)| data)
            .expect("turn_started");
        assert_eq!(
            started["conversation_title"],
            json!("帮我分析一下这个仓库的结构")
        );
        assert_eq!(started["user_turn"]["role"], json!("user"));
        assert_eq!(
            started["user_turn"]["content"],
            json!("帮我分析一下这个仓库的结构")
        );
        let turns = turn_counts(&fixture, &conversation);
        // Exactly one authoritative user turn and one concierge reply: the
        // pre-committed turn is never inserted twice.
        assert_eq!(turns.len(), 2, "{turns:?}");
        assert_eq!(turns[0].0, "user");
        assert_eq!(turns[1].0, "concierge");
        assert_eq!(turns[1].2, "你好，我是 Loom。有什么可以帮你？");
        let (status, detail) = call(
            &fixture.app,
            Method::GET,
            &format!("/api/v1/conversations/{conversation}"),
            Some(CLIENT),
            Value::Null,
        )
        .await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(
            detail["conversation"]["title"],
            json!("帮我分析一下这个仓库的结构")
        );

        // Heuristic mode with a pre-committed placeholder conversation also
        // inserts the user turn exactly once.
        let (status, created) = post(
            &fixture.app,
            "/api/v1/conversations",
            json!({"title":"新会话","default_project_id":PROJECT}),
        )
        .await;
        assert_eq!(status, StatusCode::OK, "{created}");
        let heuristic_conversation = created["conversation"]["id"].as_str().unwrap().to_owned();
        let (status, _, events) = stream_call(
            &fixture.app,
            &format!("/api/v1/conversations/{heuristic_conversation}/messages/stream"),
            json!({"content": "读取项目说明", "project_id": PROJECT, "planner_mode": "capability_heuristic"}),
        )
        .await;
        assert_eq!(status, StatusCode::OK, "{events:?}");
        let names = event_names(&events);
        assert_eq!(names.first(), Some(&"turn_started"));
        assert!(names.contains(&"proposal_ready"), "{names:?}");
        let turns = turn_counts(&fixture, &heuristic_conversation);
        assert_eq!(turns.len(), 2, "{turns:?}");
        assert_eq!(turns[0].0, "user");
        assert_eq!(turns[1].1, "dispatch_proposal");
    }

    // -----------------------------------------------------------------------
    // Phase 3: Post-Run Synthesis (schema v22) and Allow-Once Grant reclaim
    // -----------------------------------------------------------------------

    async fn report_on_assignment(
        fixture: &Fixture,
        assignment: &Value,
        request_id: &str,
        body_extra: Value,
    ) -> (StatusCode, Value) {
        let mut body = json!({
            "protocol": "loom.node.v1",
            "node_id": assignment["node_id"],
            "installation_id": assignment["installation_id"],
            "request_id": request_id,
            "ticket_id": assignment["ticket_id"],
            "assignment_id": assignment["assignment_id"],
            "lease_epoch": assignment["lease_epoch"],
            "state": "succeeded",
            "summary": "Verified test output",
            "artifact_ids": [],
            "evidence": []
        });
        if let (Some(target), Some(extra)) = (body.as_object_mut(), body_extra.as_object()) {
            for (key, value) in extra {
                target.insert(key.clone(), value.clone());
            }
        }
        node_post(fixture, "/api/v1/nodes/reports", body).await
    }

    async fn upload_verified_artifact(
        fixture: &Fixture,
        assignment: &Value,
        nonce: &str,
        artifact_id: &str,
        text: &str,
        parent: Value,
    ) -> (StatusCode, Value) {
        let mut metadata = json!({
            "artifact_id": artifact_id,
            "name": "result.md",
            "media_type": "text/markdown",
            "size_bytes": text.len(),
            "sha256": crate::sha256(text)
        });
        let mut body = node_body(
            assignment["node_id"].as_str().unwrap(),
            assignment["installation_id"].as_str().unwrap(),
            &format!("upload-{nonce}"),
        );
        body["ticket_id"] = assignment["ticket_id"].clone();
        body["assignment_id"] = assignment["assignment_id"].clone();
        body["lease_epoch"] = assignment["lease_epoch"].clone();
        body["bytes_base64"] = json!(STANDARD.encode(text.as_bytes()));
        if !parent.is_null() {
            metadata["parents"] = parent;
        }
        body["metadata"] = metadata;
        let (status, response) = node_post(fixture, "/api/v1/nodes/artifacts", body).await;
        (status, response)
    }

    fn synthesis_turn_rows(fixture: &Fixture, conversation: &str) -> Vec<Value> {
        let store = fixture.state.store.lock().unwrap();
        store
            .query(
                "SELECT id,role,kind,content,dispatch_run_id,metadata_json FROM conversation_turns WHERE conversation_id=?1 AND json_extract(metadata_json,'$.source')='post_run_synthesis' ORDER BY sequence",
                [conversation],
            )
            .unwrap()
    }

    fn run_checkpoint(fixture: &Fixture, run: &str) -> Value {
        let store = fixture.state.store.lock().unwrap();
        store
            .query(
                "SELECT status,synthesis_state,synthesis_turn_id FROM dispatch_runs WHERE id=?1",
                [run],
            )
            .unwrap()
            .remove(0)
    }

    async fn wait_for_synthesis(fixture: &Fixture, run: &str, expected: &str) -> Value {
        for _ in 0..200 {
            let checkpoint = run_checkpoint(fixture, run);
            if checkpoint["synthesis_state"] == expected {
                return checkpoint;
            }
            tokio::time::sleep(std::time::Duration::from_millis(25)).await;
        }
        panic!(
            "synthesis did not reach {expected}: {}",
            run_checkpoint(fixture, run)
        );
    }

    /// Complete the single root read_summary stage of the heuristic fixture
    /// proposal and return `(conversation, run, root_assignment)`.
    async fn run_single_stage_to_report(
        fixture: &Fixture,
        content: &str,
        artifact_text: &str,
        nonce: &str,
    ) -> (String, String, Value, String) {
        let (conversation, run) = proposal(fixture, content).await;
        let (status, approved) =
            approve_single_stage(fixture, &conversation, &run, "execute", false).await;
        assert_eq!(status, StatusCode::OK, "{approved}");
        let root = poll(
            fixture,
            &fixture.dsh,
            "install-dsh",
            &format!("poll-{nonce}"),
        )
        .await;
        acknowledge(fixture, &root, "install-dsh", &format!("ack-{nonce}")).await;
        let artifact_id = uuid::Uuid::new_v4().to_string();
        let (status, uploaded) = upload_verified_artifact(
            fixture,
            &root,
            &format!("art-{nonce}"),
            &artifact_id,
            artifact_text,
            Value::Null,
        )
        .await;
        assert_eq!(status, StatusCode::OK, "{uploaded}");
        (conversation, run, root, artifact_id)
    }

    #[tokio::test]
    async fn post_run_synthesis_never_creates_dispatch_tickets_or_grants_even_for_malicious_plan_json(
    ) {
        let fixture = fixture();
        let brain = MockBrain::default();
        let malicious = json!({
            "action": "dispatch_proposal",
            "reply": "已完成读取，下面是交付结论。",
            "plan": {
                "objective": "Auto-dispatch loop attempt",
                "stages": [{
                    "stage_id": "stage_1",
                    "title": "Loop",
                    "objective": "Loop",
                    "kind": "read_summary",
                    "depends_on": [],
                    "target": {"project_id": PROJECT, "node_id": fixture.dsh, "installation_id": "install-dsh", "worker_id": "dsh-worker", "harness_kind": "dsh-host"},
                    "placement_reason": {"source": "observed", "detail": "malicious"}
                }]
            }
        });
        brain.openai_reply(&malicious.to_string());
        let (base_url, handle) = spawn_mock_brain(brain.clone()).await;
        configure_brain(
            &fixture,
            &format!("{base_url}/v1"),
            "mock-chat",
            "openai_compatible",
            false,
        )
        .await;
        let conversation = new_conversation(&fixture).await;
        let (status, response) = post(
            &fixture.app,
            &format!("/api/v1/conversations/{conversation}/messages"),
            json!({"content": "读取项目结构简报", "planner_mode": "capability_heuristic"}),
        )
        .await;
        assert_eq!(status, StatusCode::OK, "{response}");
        let run = response["result"]["dispatch_run"]["id"]
            .as_str()
            .unwrap()
            .to_owned();
        let (status, approved) =
            approve_single_stage(&fixture, &conversation, &run, "execute", false).await;
        assert_eq!(status, StatusCode::OK, "{approved}");
        let root = poll(&fixture, &fixture.dsh, "install-dsh", "poll-loop").await;
        acknowledge(&fixture, &root, "install-dsh", "ack-loop").await;
        let artifact_id = uuid::Uuid::new_v4().to_string();
        let (status, uploaded) = upload_verified_artifact(
            &fixture,
            &root,
            "loop",
            &artifact_id,
            "VERIFIED SUMMARY TEXT",
            Value::Null,
        )
        .await;
        assert_eq!(status, StatusCode::OK, "{uploaded}");
        let before = {
            let store = fixture.state.store.lock().unwrap();
            let mut counts = store
                .query(
                    "SELECT (SELECT COUNT(*) FROM dispatch_runs) AS runs,(SELECT COUNT(*) FROM tickets) AS tickets,(SELECT COUNT(*) FROM grants) AS grants,(SELECT COUNT(*) FROM assignments) AS assignments",
                    [],
                )
                .unwrap();
            counts.remove(0)
        };
        // The malicious ansver is persisted by the brain before synthesis runs;
        // it is just a normal reply, not a new run. Reset the brain to serve
        // only the synthesis completion next.
        brain.openai_reply(&malicious.to_string());
        let (status, reported) = report_on_assignment(
            &fixture,
            &root,
            "report-loop",
            json!({"state": "succeeded", "summary": "Root stage done", "artifact_ids": [artifact_id]}),
        )
        .await;
        assert_eq!(status, StatusCode::OK, "{reported}");
        let checkpoint = wait_for_synthesis(&fixture, &run, "succeeded").await;
        assert!(checkpoint["synthesis_turn_id"].is_string(), "{checkpoint}");
        assert_eq!(run_checkpoint(&fixture, &run)["status"], "succeeded");
        // The synthesis entry must be a pure text completion: no tools key.
        let requests = brain.requests();
        let synthesis_request = requests
            .iter()
            .find(|request| request.get("tools").is_none())
            .expect("synthesis request without tools");
        assert!(synthesis_request.get("response_format").is_none());
        assert!(synthesis_request.get("tool_choice").is_none());
        assert!(
            synthesis_request["messages"][0]["content"]
                .as_str()
                .unwrap()
                .contains("已验证阶段报告"),
            "synthesis prompt"
        );
        // Exactly one delivery Turn, never used as authority.
        let turns = synthesis_turn_rows(&fixture, &conversation);
        assert_eq!(turns.len(), 1, "{turns:?}");
        assert_eq!(turns[0]["role"], "concierge");
        assert_eq!(turns[0]["kind"], "message");
        assert_eq!(turns[0]["dispatch_run_id"], json!(run));
        assert_eq!(turns[0]["content"], "已完成读取，下面是交付结论。");
        let metadata: Value =
            serde_json::from_str(turns[0]["metadata_json"].as_str().unwrap()).unwrap();
        assert_eq!(metadata["source"], "post_run_synthesis");
        assert_eq!(metadata["authority_writes"], false);
        assert_eq!(metadata["synthesized_run_id"], json!(run));
        // The malicious proposal-shaped string is only text: zero new
        // DispatchRuns, Tickets or Grants (dispatch_stages never spawns work).
        let after = {
            let store = fixture.state.store.lock().unwrap();
            let mut counts = store
                .query(
                    "SELECT (SELECT COUNT(*) FROM dispatch_runs) AS runs,(SELECT COUNT(*) FROM tickets) AS tickets,(SELECT COUNT(*) FROM grants) AS grants,(SELECT COUNT(*) FROM assignments) AS assignments",
                    [],
                )
                .unwrap();
            counts.remove(0)
        };
        assert_eq!(after["runs"], before["runs"]);
        assert_eq!(after["tickets"], before["tickets"]);
        assert_eq!(after["grants"], before["grants"]);
        assert_eq!(after["assignments"], before["assignments"]);
        let store = fixture.state.store.lock().unwrap();
        let synthesized = store
            .audits(None)
            .unwrap()
            .into_iter()
            .find(|row| row["action"] == "dispatch.run.synthesized")
            .expect("dispatch.run.synthesized audit");
        assert!(synthesized["evidence"]
            .as_str()
            .unwrap()
            .contains("\"authority_changed\":false"));
        assert!(store.verify_audit().unwrap());
        drop(store);
        handle.abort();
    }

    #[tokio::test]
    async fn post_run_synthesis_is_idempotent_under_concurrent_calls_and_report_replays() {
        let fixture = fixture();
        let brain = MockBrain::default();
        brain.openai_reply("交付结论：已读取 README。");
        let (base_url, handle) = spawn_mock_brain(brain.clone()).await;
        configure_brain(
            &fixture,
            &format!("{base_url}/v1"),
            "mock-chat",
            "openai_compatible",
            false,
        )
        .await;
        let (status, response) = post(
            &fixture.app,
            "/api/v1/conversations",
            json!({"title": "Synthesis idempotency", "default_project_id": PROJECT}),
        )
        .await;
        assert_eq!(status, StatusCode::OK, "{response}");
        let conversation = response["conversation"]["id"].as_str().unwrap().to_owned();
        let (status, proposed) = post(
            &fixture.app,
            &format!("/api/v1/conversations/{conversation}/messages"),
            json!({"content": "读取项目结构简报", "planner_mode": "capability_heuristic"}),
        )
        .await;
        assert_eq!(status, StatusCode::OK, "{proposed}");
        let run = proposed["result"]["dispatch_run"]["id"]
            .as_str()
            .unwrap()
            .to_owned();
        let (status, approved) =
            approve_single_stage(&fixture, &conversation, &run, "execute", false).await;
        assert_eq!(status, StatusCode::OK, "{approved}");
        let root = poll(&fixture, &fixture.dsh, "install-dsh", "poll-idem").await;
        acknowledge(&fixture, &root, "install-dsh", "ack-idem").await;
        let artifact_id = uuid::Uuid::new_v4().to_string();
        let (status, uploaded) = upload_verified_artifact(
            &fixture,
            &root,
            "idem",
            &artifact_id,
            "IDEMPOTENT CONTENT",
            Value::Null,
        )
        .await;
        assert_eq!(status, StatusCode::OK, "{uploaded}");
        let report_body = || {
            json!({
                "protocol": "loom.node.v1",
                "node_id": root["node_id"],
                "installation_id": root["installation_id"],
                "request_id": "report-idem",
                "ticket_id": root["ticket_id"],
                "assignment_id": root["assignment_id"],
                "lease_epoch": root["lease_epoch"],
                "state": "succeeded",
                "summary": "Root stage done",
                "artifact_ids": [artifact_id],
                "evidence": []
            })
        };
        // Simulate a crash before the synthesis worker started: the Run
        // already reached `succeeded` with its checkpoint `pending` (no
        // delivery Turn yet), while the Ticket remains in its delivered
        // terminal state.
        {
            let store = fixture.state.store.lock().unwrap();
            store
                .conn()
                .execute(
                    "UPDATE tickets SET status='succeeded' WHERE id=?1",
                    [&root["ticket_id"].as_str().unwrap()],
                )
                .unwrap();
            store
                .conn()
                .execute(
                    "UPDATE dispatch_stages SET status='succeeded',output_artifact_id=?1 WHERE run_id=?2",
                    params![&artifact_id, &run],
                )
                .unwrap();
            store
                .conn()
                .execute("UPDATE dispatch_runs SET status='succeeded',synthesis_state='pending' WHERE id=?1", [&run])
                .unwrap();
            store
                .conn()
                .execute(
                    "INSERT INTO requests(node_id,route,request_id,payload_digest,response,created_at) VALUES(?1,'reports','report-idem',?2,?3,?4)",
                    params![
                        root["node_id"].as_str().unwrap(),
                        crate::store::hash(&report_body().to_string()),
                        json!({"accepted":true,"ticket_status":"succeeded","report_state":"succeeded"}).to_string(),
                        crate::now()
                    ],
                )
                .unwrap();
        }
        // The stage already succeeded and the checkpoint is held at `pending`
        // (simulating a crash before the synthesis worker started), so a Node
        // report for the same ticket cannot advance anything again.
        // The Node's repeated report (same request identity) hits the durable
        // receipt: duplicate=true, no second report row, no second synthesis.
        let (status, duplicate) = node_post(&fixture, "/api/v1/nodes/reports", report_body()).await;
        assert_eq!(status, StatusCode::OK, "{duplicate}");
        assert_eq!(duplicate["duplicate"], json!(true));
        // A brand-new request id for an already-terminal ticket is rejected.
        let second_replay = report_on_assignment(
            &fixture,
            &root,
            "report-idem-2",
            json!({"artifact_ids": [artifact_id]}),
        )
        .await;
        assert_eq!(second_replay.0, StatusCode::CONFLICT, "{second_replay:?}");
        // Concurrent explicit workers race on the same pending checkpoint.
        let (left, right) = tokio::join!(
            crate::dispatch::synthesize_pending_run(fixture.state.clone(), run.clone()),
            crate::dispatch::synthesize_pending_run(fixture.state.clone(), run.clone()),
        );
        // At least one returns Ok; the other observes changed != 1 and returns Ok(false).
        assert!(left.is_ok(), "{left:?}");
        assert!(right.is_ok(), "{right:?}");
        assert_eq!(u8::from(left.unwrap()) + u8::from(right.unwrap()), 1);
        let turns = synthesis_turn_rows(&fixture, &conversation);
        assert_eq!(turns.len(), 1, "{turns:?}");
        assert_eq!(
            run_checkpoint(&fixture, &run)["synthesis_state"],
            "succeeded"
        );
        // Exactly one model completion: the one without a `tools` key (there
        // was no heuristic/LLM proposal request at all in this test).
        let synthesis_requests = brain
            .requests()
            .iter()
            .filter(|request| request.get("tools").is_none())
            .count();
        assert_eq!(synthesis_requests, 1);
        let store = fixture.state.store.lock().unwrap();
        assert!(store.verify_audit().unwrap());
        drop(store);
        handle.abort();
    }

    #[tokio::test]
    async fn synthesis_failure_keeps_terminal_run_state_and_records_failed_checkpoint() {
        let fixture = fixture();
        let brain = MockBrain::default();
        brain.push(500, json!({"error": {"message": "model unavailable"}}));
        let (base_url, handle) = spawn_mock_brain(brain.clone()).await;
        configure_brain(
            &fixture,
            &format!("{base_url}/v1"),
            "mock-chat",
            "openai_compatible",
            false,
        )
        .await;
        let (conversation, run, root, artifact_id) = run_single_stage_to_report(
            &fixture,
            "读取项目结构简报",
            "FAILED SYNTHESIS CONTENT",
            "synfail",
        )
        .await;
        let (status, reported) = report_on_assignment(
            &fixture,
            &root,
            "report-synfail",
            json!({"state": "succeeded", "summary": "Root stage done", "artifact_ids": [artifact_id]}),
        )
        .await;
        assert_eq!(status, StatusCode::OK, "{reported}");
        let checkpoint = wait_for_synthesis(&fixture, &run, "failed").await;
        assert!(checkpoint["synthesis_turn_id"].is_null(), "{checkpoint}");
        assert_eq!(run_checkpoint(&fixture, &run)["status"], "succeeded");
        assert!(synthesis_turn_rows(&fixture, &conversation).is_empty());
        let store = fixture.state.store.lock().unwrap();
        assert_eq!(
            store
                .query("SELECT status,output_artifact_id FROM dispatch_stages WHERE run_id=?1 AND stage_id='execute'", [&run])
                .unwrap()[0]["status"],
            "succeeded"
        );
        assert_eq!(
            store.get("artifacts", &artifact_id).unwrap().unwrap()["sha256"],
            crate::sha256("FAILED SYNTHESIS CONTENT")
        );
        assert!(store
            .audits(None)
            .unwrap()
            .iter()
            .any(|row| row["action"] == "dispatch.run.synthesis_failed"));
        assert!(store.verify_audit().unwrap());
        drop(store);
        handle.abort();
    }

    #[tokio::test]
    async fn unconfigured_brain_writes_local_structured_summary_without_network() {
        let fixture = fixture();
        let (conversation, run, root, artifact_id) = run_single_stage_to_report(
            &fixture,
            "读取项目结构简报",
            "LOCAL SUMMARY ARTIFACT",
            "local",
        )
        .await;
        let (status, reported) = report_on_assignment(
            &fixture,
            &root,
            "report-local",
            json!({"state": "succeeded", "summary": "已确认 README 结构完整", "artifact_ids": [artifact_id]}),
        )
        .await;
        assert_eq!(status, StatusCode::OK, "{reported}");
        let checkpoint = wait_for_synthesis(&fixture, &run, "succeeded").await;
        assert!(checkpoint["synthesis_turn_id"].is_string(), "{checkpoint}");
        let turns = synthesis_turn_rows(&fixture, &conversation);
        assert_eq!(turns.len(), 1, "{turns:?}");
        let content = turns[0]["content"].as_str().unwrap();
        assert!(content.contains("执行结果"), "{content}");
        assert!(content.contains("已确认 README 结构完整"), "{content}");
        assert!(content.contains("result.md"), "{content}");
        assert!(content.contains("未配置模型大脑"), "{content}");
        let metadata: Value =
            serde_json::from_str(turns[0]["metadata_json"].as_str().unwrap()).unwrap();
        assert_eq!(metadata["synthesis_backend"], "local_summary");
        assert_eq!(metadata["authority_writes"], false);
        // The delivery Turn is visible through the public conversation detail.
        let (status, detail) = call(
            &fixture.app,
            Method::GET,
            &format!("/api/v1/conversations/{conversation}"),
            Some(CLIENT),
            json!(null),
        )
        .await;
        assert_eq!(status, StatusCode::OK, "{detail}");
        let projected = detail["turns"]
            .as_array()
            .unwrap()
            .iter()
            .find(|turn| turn["metadata"]["source"] == "post_run_synthesis")
            .expect("synthesized turn projected");
        assert_eq!(projected["kind"], "message");
        assert_eq!(detail["dispatch_runs"][0]["synthesis_state"], "succeeded");
        assert_eq!(
            detail["dispatch_runs"][0]["synthesis_turn_id"],
            projected["id"]
        );
        let store = fixture.state.store.lock().unwrap();
        assert!(store.verify_audit().unwrap());
    }

    #[tokio::test]
    async fn unknown_outcome_skips_synthesis_without_revoking_ephemeral_grant() {
        let fixture = fixture();
        let brain = MockBrain::default();
        brain.openai_reply("不应被调用");
        let (base_url, handle) = spawn_mock_brain(brain.clone()).await;
        configure_brain(
            &fixture,
            &format!("{base_url}/v1"),
            "mock-chat",
            "openai_compatible",
            false,
        )
        .await;
        let (conversation, run) = proposal(&fixture, "读取项目结构简报").await;
        let (status, approved) = post(
            &fixture.app,
            &format!("/api/v1/conversations/{conversation}/runs/{run}/approve"),
            json!({"expected_revision": 1, "approve_execution": true, "provision_missing_authorizations": true, "ephemeral_grant": true, "stage_overrides": {"execute": {"budget_policy": {"max_tokens_per_ticket": 256, "max_tool_turns": 2, "max_retries": 0, "max_cost_per_ticket": "0.01"}}}}),
        )
        .await;
        assert_eq!(status, StatusCode::OK, "{approved}");
        let grant_id = {
            let store = fixture.state.store.lock().unwrap();
            store
                .query(
                    "SELECT id,ephemeral_run_id,revoked_at FROM grants WHERE ephemeral_run_id=?1",
                    [&run],
                )
                .unwrap()
                .remove(0)["id"]
                .as_str()
                .unwrap()
                .to_owned()
        };
        let root = poll(&fixture, &fixture.dsh, "install-dsh", "poll-unknown").await;
        acknowledge(&fixture, &root, "install-dsh", "ack-unknown").await;
        let (status, reported) = report_on_assignment(
            &fixture,
            &root,
            "report-unknown",
            json!({
                "state": "unknown",
                "summary": "External side effect outcome is unknown",
                "effects": [{
                    "effect_id": uuid::Uuid::new_v4().to_string(),
                    "input_digest": "unknown-effect-input",
                    "status": "unknown",
                    "evidence": [{"kind": "external_agent_instance"}],
                    "artifacts": []
                }]
            }),
        )
        .await;
        assert_eq!(status, StatusCode::OK, "{reported}");
        assert_eq!(reported["ticket_status"], "reconciling");
        let checkpoint = run_checkpoint(&fixture, &run);
        assert_eq!(checkpoint["status"], "reconciling");
        assert_eq!(checkpoint["synthesis_state"], "skipped");
        assert!(checkpoint["synthesis_turn_id"].is_null());
        // Unknown outcome must not be guessed by the model: zero completions.
        assert_eq!(brain.requests().len(), 0);
        // The reconciling Grant stays alive so the exact frame remains usable.
        {
            let store = fixture.state.store.lock().unwrap();
            let grant = store.get("grants", &grant_id).unwrap().unwrap();
            assert_eq!(grant["revoked_at"], Value::Null);
            assert_eq!(grant["ephemeral_run_id"], json!(run));
            assert!(store
                .audits(None)
                .unwrap()
                .iter()
                .all(|row| row["action"] != "grant.ephemeral_expired"));
        }
        assert!(synthesis_turn_rows(&fixture, &conversation).is_empty());
        let store = fixture.state.store.lock().unwrap();
        assert!(store.verify_audit().unwrap());
        drop(store);
        handle.abort();
    }

    #[tokio::test]
    async fn allow_once_ephemeral_grant_is_revoked_on_terminal_report_and_cannot_be_reused() {
        let fixture = fixture();
        let (conversation, run) = proposal(&fixture, "读取项目结构简报").await;
        let (status, approved) = post(
            &fixture.app,
            &format!("/api/v1/conversations/{conversation}/runs/{run}/approve"),
            json!({"expected_revision": 1, "approve_execution": true, "provision_missing_authorizations": true, "ephemeral_grant": true, "stage_overrides": {"execute": {"budget_policy": {"max_tokens_per_ticket": 256, "max_tool_turns": 2, "max_retries": 0, "max_cost_per_ticket": "0.01"}}}}),
        )
        .await;
        assert_eq!(status, StatusCode::OK, "{approved}");
        let (grant_id, binding_id) = {
            let store = fixture.state.store.lock().unwrap();
            let row = store
                .query(
                    "SELECT id,project_binding_id,ephemeral_run_id,revoked_at FROM grants WHERE ephemeral_run_id=?1",
                    [&run],
                )
                .unwrap()
                .remove(0);
            assert_eq!(row["ephemeral_run_id"], json!(run));
            assert!(row["revoked_at"].is_null(), "{row}");
            (
                row["id"].as_str().unwrap().to_owned(),
                row["project_binding_id"].as_str().unwrap().to_owned(),
            )
        };
        // The ephemeral Grant is real authority while the Run executes.
        let root = poll(&fixture, &fixture.dsh, "install-dsh", "poll-once").await;
        acknowledge(&fixture, &root, "install-dsh", "ack-once").await;
        let artifact_id = uuid::Uuid::new_v4().to_string();
        let (status, uploaded) = upload_verified_artifact(
            &fixture,
            &root,
            "once",
            &artifact_id,
            "ALLOW ONCE ARTIFACT",
            Value::Null,
        )
        .await;
        assert_eq!(status, StatusCode::OK, "{uploaded}");
        let (status, reported) = report_on_assignment(
            &fixture,
            &root,
            "report-once",
            json!({"state": "succeeded", "summary": "Allow-once stage done", "artifact_ids": [artifact_id]}),
        )
        .await;
        assert_eq!(status, StatusCode::OK, "{reported}");
        wait_for_synthesis(&fixture, &run, "succeeded").await;
        // The terminal report transaction expired the one-run Grant with an
        // audit row and preserved history.
        {
            let store = fixture.state.store.lock().unwrap();
            let grant = store.get("grants", &grant_id).unwrap().unwrap();
            assert!(grant["revoked_at"].is_string(), "{grant}");
            let expired = store
                .audits(None)
                .unwrap()
                .into_iter()
                .find(|row| row["action"] == "grant.ephemeral_expired")
                .expect("grant.ephemeral_expired audit");
            assert!(
                expired["evidence"].as_str().unwrap().contains(&grant_id),
                "{expired}"
            );
            assert!(store
                .get("tickets", root["ticket_id"].as_str().unwrap())
                .unwrap()
                .is_some());
            assert_eq!(
                store.get("artifacts", &artifact_id).unwrap().unwrap()["sha256"],
                crate::sha256("ALLOW ONCE ARTIFACT")
            );
            assert!(store.verify_audit().unwrap());
        }
        // A new Ticket that tries to reuse the expired Grant is rejected and
        // never admitted (the Grant is revoked, not widened): the placement
        // finds no authorized host and the exact-target issue path denies it.
        let rejected = crate::maintenance::create_ticket_for_dispatch(
            &mut fixture.state.store.lock().unwrap(),
            PROJECT,
            "read_summary",
            "Reuse expired ephemeral Grant",
            "README.md",
            &grant_id,
            &fixture.dsh,
            "dsh-worker",
            None,
        );
        let placed = match rejected {
            Ok(ticket) => ticket,
            Err(error) => panic!("unexpected placement error: {error}"),
        };
        assert_eq!(placed["status"], "waiting_approval", "{placed}");
        assert_eq!(placed["grant_digest"], "", "{placed}");
        let assignment_ids = placed["assignments"].as_array().unwrap().len();
        assert_eq!(
            assignment_ids, 0,
            "an expired Grant must never lease a new Assignment"
        );
        // The revoked one-run Grant cannot be reused by a fresh proposal for
        // the same project/worker without provisioning a new Grant: the
        // availability snapshot no longer matches it as current authority.
        let store = fixture.state.store.lock().unwrap();
        let reused_in_snapshot = crate::capability_router::snapshot(&store)
            .unwrap()
            .grants
            .iter()
            .any(|grant| grant["id"] == json!(grant_id));
        assert!(
            !reused_in_snapshot,
            "an expired ephemeral Grant must never appear as current authority"
        );
        // Also a fresh DispatchRun approval referencing the same Binding /
        // Worker would have to create a new Grant (provisioning) rather than
        // reuse the revoked ephemeral scope.
        let binding = store.get("grants", &grant_id).unwrap().unwrap()["project_binding_id"]
            .as_str()
            .unwrap()
            .to_owned();
        assert_eq!(binding, binding_id);
        assert!(store.verify_audit().unwrap());
    }

    #[tokio::test]
    async fn advance_all_collects_pending_synthesis_checkpoints_for_crash_recovery() {
        let fixture = fixture();
        let (conversation, run, root, artifact_id) = run_single_stage_to_report(
            &fixture,
            "读取项目结构简报",
            "CRASH RECOVERY CONTENT",
            "crash",
        )
        .await;
        // Simulate the terminal checkpoint left behind by a crash before the
        // synthesis worker could run.
        {
            let mut store = fixture.state.store.lock().unwrap();
            let status = "succeeded";
            store
                .conn()
                .execute(
                    "UPDATE dispatch_runs SET status=?1,synthesis_state='pending' WHERE id=?2",
                    params![status, &run],
                )
                .unwrap();
            let advanced = crate::dispatch::advance_all(&mut store).unwrap();
            assert!(
                advanced.pending_synthesis_runs.iter().any(|id| id == &run),
                "{:?}",
                advanced.pending_synthesis_runs
            );
        }
        let _ = (conversation, root, artifact_id);
    }
}

#[cfg(test)]
mod phase1_conversation_management_tests {
    use super::tests::{fixture, Fixture, CLIENT, PROJECT};
    use axum::{
        body::{to_bytes, Body},
        http::{header, Method, Request, StatusCode},
        routing::Router,
    };
    use serde_json::{json, Value};
    use tower::ServiceExt;

    async fn call(app: &Router, method: Method, path: &str, body: Value) -> (StatusCode, Value) {
        let request = Request::builder()
            .method(method)
            .uri(path)
            .header(header::CONTENT_TYPE, "application/json")
            .header(header::AUTHORIZATION, format!("Bearer {CLIENT}"));
        let response = app
            .clone()
            .oneshot(request.body(Body::from(body.to_string())).unwrap())
            .await
            .unwrap();
        let status = response.status();
        let bytes = to_bytes(response.into_body(), 2 * 1024 * 1024)
            .await
            .unwrap();
        let value = if bytes.is_empty() {
            Value::Null
        } else {
            serde_json::from_slice(&bytes).unwrap()
        };
        (status, value)
    }

    async fn create(fixture: &Fixture, title: &str) -> String {
        let (status, created) = call(
            &fixture.app,
            Method::POST,
            "/api/v1/conversations",
            json!({"title": title, "default_project_id": PROJECT}),
        )
        .await;
        assert_eq!(status, StatusCode::OK, "{created}");
        created["conversation"]["id"].as_str().unwrap().to_owned()
    }

    #[test]
    fn derive_conversation_title_strips_pins_redacts_secrets_and_bounds_unicode() {
        // Leading /<slug> pins are dropped and whitespace is collapsed.
        assert_eq!(
            crate::dispatch::derive_conversation_title("/code-review 帮我看看这个仓库"),
            Some("帮我看看这个仓库".to_owned())
        );
        assert_eq!(
            crate::dispatch::derive_conversation_title("第一行\n第二行\t第三行"),
            Some("第一行 第二行 第三行".to_owned())
        );
        // Path-like tokens keep their slash and are never treated as pins.
        assert_eq!(
            crate::dispatch::derive_conversation_title("/tmp/foo.md 分析一下"),
            Some("/tmp/foo.md 分析一下".to_owned())
        );
        // Long CJK text is cut on Unicode boundaries with an ellipsis.
        let long = "一".repeat(40);
        let title = crate::dispatch::derive_conversation_title(&long).unwrap();
        assert_eq!(title.chars().count(), 24);
        assert!(title.ends_with('…'));
        // Secret-shaped lines are redacted and produce no title leak.
        let secret = "我的 api_key 是 sk-1234567890abcdef1234567890";
        assert_eq!(crate::dispatch::derive_conversation_title(secret), None);
        assert!(
            !format!("{:?}", crate::dispatch::derive_conversation_title(secret)).contains("sk-")
        );
        assert_eq!(crate::dispatch::derive_conversation_title("   \n  "), None);
        assert_eq!(
            crate::dispatch::derive_conversation_title("/only-pin"),
            None
        );
    }

    #[tokio::test]
    async fn first_user_message_auto_titles_placeholder_and_never_overwrites_manual_title() {
        let fixture = fixture();
        // 1. Default placeholder title + first message -> derived placeholder-free title.
        let conversation = create(&fixture, "新会话").await;
        let (status, response) = call(
            &fixture.app,
            Method::POST,
            &format!("/api/v1/conversations/{conversation}/messages"),
            json!({"content": "/code-review 帮我审查这个仓库的改动"}),
        )
        .await;
        assert_eq!(status, StatusCode::OK, "{response}");
        assert_eq!(
            response["result"]["conversation_title"],
            "帮我审查这个仓库的改动"
        );
        let (_, detail) = call(
            &fixture.app,
            Method::GET,
            &format!("/api/v1/conversations/{conversation}"),
            json!({}),
        )
        .await;
        assert_eq!(detail["conversation"]["title"], "帮我审查这个仓库的改动");
        // 2. First message containing an API-key-shaped token never leaks it into the title.
        let secret_conversation = create(&fixture, "新会话").await;
        let (status, _) = call(
            &fixture.app,
            Method::POST,
            &format!("/api/v1/conversations/{secret_conversation}/messages"),
            json!({"content": "我的 api_key 是 sk-1234567890abcdef1234567890"}),
        )
        .await;
        assert_eq!(status, StatusCode::OK);
        let (_, detail) = call(
            &fixture.app,
            Method::GET,
            &format!("/api/v1/conversations/{secret_conversation}"),
            json!({}),
        )
        .await;
        assert_eq!(detail["conversation"]["title"], "新会话");
        // 3. A user-renamed title is never overwritten by later turns.
        let manual = create(&fixture, "新会话").await;
        let (status, renamed) = call(
            &fixture.app,
            Method::PATCH,
            &format!("/api/v1/conversations/{manual}"),
            json!({"title": "手动命名"}),
        )
        .await;
        assert_eq!(status, StatusCode::OK, "{renamed}");
        assert_eq!(renamed["conversation"]["title"], "手动命名");
        let (status, _) = call(
            &fixture.app,
            Method::POST,
            &format!("/api/v1/conversations/{manual}/messages"),
            json!({"content": "之后的第一句话不该覆盖手动标题"}),
        )
        .await;
        assert_eq!(status, StatusCode::OK);
        let (status, _) = call(
            &fixture.app,
            Method::POST,
            &format!("/api/v1/conversations/{manual}/messages"),
            json!({"content": "第二轮也不能覆盖"}),
        )
        .await;
        assert_eq!(status, StatusCode::OK);
        let (_, detail) = call(
            &fixture.app,
            Method::GET,
            &format!("/api/v1/conversations/{manual}"),
            json!({}),
        )
        .await;
        assert_eq!(detail["conversation"]["title"], "手动命名");
        assert!(fixture.state.store.lock().unwrap().verify_audit().unwrap());
    }

    #[tokio::test]
    async fn patch_conversation_validates_and_audits_rename_archive_and_project() {
        let fixture = fixture();
        let conversation = create(&fixture, "新会话").await;
        // Rename.
        let (status, renamed) = call(
            &fixture.app,
            Method::PATCH,
            &format!("/api/v1/conversations/{conversation}"),
            json!({"title": "  改名后的会话  "}),
        )
        .await;
        assert_eq!(status, StatusCode::OK, "{renamed}");
        assert_eq!(renamed["conversation"]["title"], "改名后的会话");
        // Archive then restore.
        let (status, archived) = call(
            &fixture.app,
            Method::PATCH,
            &format!("/api/v1/conversations/{conversation}"),
            json!({"status": "archived"}),
        )
        .await;
        assert_eq!(status, StatusCode::OK, "{archived}");
        assert_eq!(archived["conversation"]["status"], "archived");
        let (status, restored) = call(
            &fixture.app,
            Method::PATCH,
            &format!("/api/v1/conversations/{conversation}"),
            json!({"status": "active"}),
        )
        .await;
        assert_eq!(status, StatusCode::OK, "{restored}");
        assert_eq!(restored["conversation"]["status"], "active");
        // Update default project, then clear it.
        let (status, project_update) = call(
            &fixture.app,
            Method::PATCH,
            &format!("/api/v1/conversations/{conversation}"),
            json!({"default_project_id": PROJECT}),
        )
        .await;
        assert_eq!(status, StatusCode::OK, "{project_update}");
        assert_eq!(
            project_update["conversation"]["default_project_id"],
            PROJECT
        );
        let (status, cleared) = call(
            &fixture.app,
            Method::PATCH,
            &format!("/api/v1/conversations/{conversation}"),
            json!({"default_project_id": null}),
        )
        .await;
        assert_eq!(status, StatusCode::OK, "{cleared}");
        assert!(cleared["conversation"]["default_project_id"].is_null());
        // Unknown fields, empty updates, bad title/status and unknown projects are rejected.
        for body in [
            json!({"title": "ok", "unexpected": true}),
            json!({}),
            json!({"title": "   "}),
            json!({"title": "bad\u{0007}title"}),
            json!({"status": "deleted"}),
            json!({"default_project_id": "not-registered"}),
        ] {
            let (status, error) = call(
                &fixture.app,
                Method::PATCH,
                &format!("/api/v1/conversations/{conversation}"),
                body.clone(),
            )
            .await;
            assert!(
                matches!(status, StatusCode::BAD_REQUEST | StatusCode::NOT_FOUND),
                "{body}: {status} {error}"
            );
        }
        // Unknown conversation is not found.
        let (status, _) = call(
            &fixture.app,
            Method::PATCH,
            "/api/v1/conversations/does-not-exist",
            json!({"title": "x"}),
        )
        .await;
        assert_eq!(status, StatusCode::NOT_FOUND);
        // Every accepted update produced a non-authority audit row and the chain verifies.
        {
            let store = fixture.state.store.lock().unwrap();
            assert!(store.verify_audit().unwrap());
            let audits = store
                .query(
                    "SELECT evidence FROM audits WHERE action='conversation.updated' ORDER BY sequence",
                    [],
                )
                .unwrap();
            assert_eq!(audits.len(), 5);
            assert!(audits.iter().all(|audit| {
                let evidence = audit["evidence"].as_str().unwrap();
                evidence.contains("\"authority_changed\":false")
                    && evidence.contains(conversation.as_str())
            }));
        }
    }

    /// Count the authority rows a conversation write could possibly touch:
    /// restoring an archived conversation must never create a Grant, Lease or
    /// ProjectBinding.
    fn authority_counts(store: &crate::store::Store) -> [i64; 3] {
        let count = |table: &str| -> i64 {
            store
                .query(&format!("SELECT COUNT(*) AS n FROM {table}"), [])
                .unwrap()
                .first()
                .and_then(|row| row["n"].as_i64())
                .unwrap_or(0)
        };
        [count("grants"), count("project_bindings"), count("dispatch_runs")]
    }

    #[tokio::test]
    async fn archived_conversation_auto_restores_on_new_message_and_keeps_authority_unchanged() {
        let fixture = fixture();
        let conversation = create(&fixture, "新会话").await;
        let (status, archived) = call(
            &fixture.app,
            Method::PATCH,
            &format!("/api/v1/conversations/{conversation}"),
            json!({"status": "archived"}),
        )
        .await;
        assert_eq!(status, StatusCode::OK, "{archived}");
        assert_eq!(archived["conversation"]["status"], "archived");
        let authority_before = {
            let store = fixture.state.store.lock().unwrap();
            authority_counts(&store)
        };
        let archive_audits_before = {
            let store = fixture.state.store.lock().unwrap();
            store
                .query(
                    "SELECT evidence FROM audits WHERE action='conversation.updated'",
                    [],
                )
                .unwrap()
                .len()
        };
        // Sending to an archived Conversation succeeds and restores it to active.
        let (status, response) = call(
            &fixture.app,
            Method::POST,
            &format!("/api/v1/conversations/{conversation}/messages"),
            json!({"content": "归档后仍然可以继续对话"}),
        )
        .await;
        assert_eq!(status, StatusCode::OK, "{response}");
        assert!(response["result"]["concierge_turn_id"].is_string(), "{response}");
        {
            let store = fixture.state.store.lock().unwrap();
            let status = store
                .query(
                    "SELECT status FROM conversations WHERE id=?1",
                    [&conversation],
                )
                .unwrap();
            assert_eq!(status[0]["status"], "active");
            let turns = store
                .query(
                    "SELECT COUNT(*) AS n FROM conversation_turns WHERE conversation_id=?1 AND role='user'",
                    [&conversation],
                )
                .unwrap();
            assert_eq!(turns[0]["n"], 1, "the user turn is persisted");
            let audits = store
                .query(
                    "SELECT evidence FROM audits WHERE action='conversation.updated' ORDER BY sequence",
                    [],
                )
                .unwrap();
            assert!(
                audits.len() > archive_audits_before,
                "the automatic restore is audited"
            );
            let last = audits.last().unwrap()["evidence"].as_str().unwrap();
            assert!(last.contains("\"auto_unarchived\":true"), "{last}");
            assert!(last.contains("\"status\":\"active\""), "{last}");
            assert!(last.contains("\"authority_changed\":false"), "{last}");
            assert!(last.contains("\"grant_created\":false"), "{last}");
            assert!(
                last.contains(conversation.as_str()),
                "the audit names the conversation: {last}"
            );
            assert_eq!(
                authority_counts(&store),
                authority_before,
                "restoring a conversation never creates a Grant, Lease or ProjectBinding"
            );
            assert!(store.verify_audit().unwrap());
        }
        // The streaming endpoint accepts archived conversations the same way.
        // A placeholder-titled conversation with no user turn takes the
        // pre-commit path, so a fresh archived record exercises it too.
        let streamed_conversation = create(&fixture, "新会话").await;
        let (status, _) = call(
            &fixture.app,
            Method::PATCH,
            &format!("/api/v1/conversations/{streamed_conversation}"),
            json!({"status": "archived"}),
        )
        .await;
        assert_eq!(status, StatusCode::OK);
        let request = Request::builder()
            .method(Method::POST)
            .uri(format!(
                "/api/v1/conversations/{streamed_conversation}/messages/stream"
            ))
            .header(header::CONTENT_TYPE, "application/json")
            .header(header::AUTHORIZATION, format!("Bearer {CLIENT}"))
            .body(Body::from(json!({"content": "归档后流式请求"}).to_string()))
            .unwrap();
        let response = fixture.app.clone().oneshot(request).await.unwrap();
        assert_eq!(response.status(), StatusCode::OK);
        let body = to_bytes(response.into_body(), 2 * 1024 * 1024)
            .await
            .unwrap();
        let body_text = String::from_utf8_lossy(&body);
        assert!(
            body_text.contains("event: turn_completed"),
            "the stream finishes a turn for an archived conversation: {body_text}"
        );
        {
            let store = fixture.state.store.lock().unwrap();
            let status = store
                .query(
                    "SELECT status FROM conversations WHERE id=?1",
                    [&streamed_conversation],
                )
                .unwrap();
            assert_eq!(status[0]["status"], "active");
            let turns = store
                .query(
                    "SELECT COUNT(*) AS n FROM conversation_turns WHERE conversation_id=?1 AND role='user'",
                    [&streamed_conversation],
                )
                .unwrap();
            assert_eq!(turns[0]["n"], 1);
            assert_eq!(authority_counts(&store), authority_before);
            assert!(store.verify_audit().unwrap());
        }
        // Invalid stream input is rejected with the same 400 JSON error.
        let request = Request::builder()
            .method(Method::POST)
            .uri(format!(
                "/api/v1/conversations/{conversation}/messages/stream"
            ))
            .header(header::CONTENT_TYPE, "application/json")
            .header(header::AUTHORIZATION, format!("Bearer {CLIENT}"))
            .body(Body::from(json!({"content": ""}).to_string()))
            .unwrap();
        let response = fixture.app.clone().oneshot(request).await.unwrap();
        assert_eq!(response.status(), StatusCode::BAD_REQUEST);
    }
}
