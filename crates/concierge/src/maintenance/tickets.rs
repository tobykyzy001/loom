use super::shared::SourceWork;
use crate::store::Store;
use crate::*;
use anyhow::{bail, Context, Result};
use rusqlite::params;
use serde_json::{json, Value};

fn valid_model_route(provider: &str, model: &str) -> bool {
    [provider, model].into_iter().all(|value| {
        !value.is_empty()
            && value.len() <= 160
            && value.chars().next().is_some_and(|c| c.is_ascii_lowercase())
            && value
                .chars()
                .last()
                .is_some_and(|c| c.is_ascii_alphanumeric())
            && value.chars().all(|c| {
                c.is_ascii_lowercase() || c.is_ascii_digit() || matches!(c, '-' | '_' | '.' | ':')
            })
            && !["token", "secret", "api_key", "password", "credential"]
                .iter()
                .any(|part| value.contains(part))
    })
}

pub fn grant_binding_for_placement(store: &Store, grant_id: &str) -> Result<Option<String>> {
    let Some(grant) = store.get("grants", grant_id)? else {
        return Ok(None);
    };
    let binding = grant["project_binding_id"]
        .as_str()
        .unwrap_or_default()
        .to_owned();
    if binding.is_empty() {
        return Ok(None);
    }
    let root = store.query(
        "SELECT id FROM project_bindings WHERE id=?1 AND revoked_at IS NULL",
        [&binding],
    )?;
    if root.len() == 1 {
        Ok(Some(binding))
    } else {
        Ok(None)
    }
}

pub fn matching_physical_node(
    store: &Store,
    capability: &str,
    preferred: Option<&str>,
    grant: &Value,
    worker: &str,
) -> Result<Option<Value>> {
    let nodes = store.list("nodes")?;
    Ok(nodes.into_iter().find(|node| {
        if node["revoked_at"] != Value::Null {
            return false;
        }
        if preferred.is_some_and(|wanted| wanted != node["id"].as_str().unwrap_or_default()) {
            return false;
        }
        if node["status"] == "offline" {
            return false;
        }
        if grant["revoked_at"] != Value::Null {
            return false;
        }
        if grant["node_id"] != "auto" && grant["node_id"] != node["id"] {
            return false;
        }
        if grant["installation_id"].as_str().is_some_and(|id| {
            id != "*" && id != node["installation_id"].as_str().unwrap_or_default()
        }) {
            return false;
        }
        if node["last_heartbeat"]
            .as_str()
            .and_then(|t| crate::parse_time(t).ok())
            .is_none_or(|t| chrono::Utc::now() - t >= chrono::Duration::seconds(90))
        {
            return false;
        }
        let worker_matches = grant["worker_id"]
            .as_str()
            .filter(|id| !id.is_empty())
            .is_none_or(|_| {
                node["workers"].as_array().is_some_and(|workers| {
                    workers.iter().any(|candidate| {
                        candidate
                            .get("worker_id")
                            .or_else(|| candidate.get("id"))
                            .and_then(Value::as_str)
                            == Some(worker)
                            && candidate["status"] != "offline"
                    })
                }) || worker == "default"
                    && node["workers"]
                        .as_array()
                        .is_none_or(|workers| workers.is_empty())
            });
        if !worker_matches {
            return false;
        }
        let declared_on_worker = node["workers"].as_array().is_some_and(|workers| {
            workers.iter().any(|candidate| {
                if candidate
                    .get("worker_id")
                    .or_else(|| candidate.get("id"))
                    .and_then(Value::as_str)
                    != Some(worker)
                {
                    return false;
                }
                // A Worker's own declaration is authoritative. A legacy
                // single-worker registration may only declare capabilities at
                // the Node level; that fallback is preserved, but it never
                // widens a multi-Worker Host Node (where every Worker must
                // declare its own exact capabilities).
                let own = candidate.get("capabilities").and_then(Value::as_array);
                let effective = match own {
                    Some(values) => Some(values),
                    None if node["workers"]
                        .as_array()
                        .is_some_and(|workers| workers.len() <= 1) =>
                    {
                        node["capabilities"].as_array()
                    }
                    None => None,
                };
                effective.is_some_and(|values| {
                    values.iter().any(|value| {
                        value
                            .as_str()
                            .or_else(|| value.get("ticket_kind").and_then(Value::as_str))
                            .map(|cap| cap.strip_prefix("file:").unwrap_or(cap))
                            == Some(capability)
                    })
                })
            })
        });
        let declared_on_node = node["capabilities"].as_array().is_some_and(|values| {
            values.iter().any(|value| {
                value
                    .get("ticket_kind")
                    .and_then(Value::as_str)
                    .or_else(|| value.as_str())
                    .map(|cap| cap.strip_prefix("file:").unwrap_or(cap))
                    == Some(capability)
            })
        });
        if node["workers"]
            .as_array()
            .is_some_and(|workers| !workers.is_empty())
        {
            declared_on_worker
        } else {
            declared_on_node
        }
    }))
}

#[allow(clippy::too_many_arguments)]
pub fn create_ticket(
    store: &mut Store,
    project_id: &str,
    kind: &str,
    objective: &str,
    path: &str,
    content: Option<&str>,
    grant_id: &str,
    preferred: Option<&str>,
    worker: Option<&str>,
    capability: Option<&str>,
    model_resource: Option<(&str, &str, Option<Value>)>,
    source_work: Option<SourceWork>,
    priority: i64,
) -> Result<Value> {
    create_ticket_inner(
        store,
        project_id,
        kind,
        objective,
        path,
        content,
        grant_id,
        preferred,
        worker,
        capability,
        model_resource,
        source_work,
        priority,
        None,
    )
}

/// Dispatch Tickets deliberately use bare UUID identities because their
/// cross-machine ArtifactRef is the strongly typed protocol DTO. Existing
/// prefixed Ticket IDs remain untouched by this dispatch-only projection path.
#[allow(clippy::too_many_arguments)]
pub fn create_ticket_for_dispatch(
    store: &mut Store,
    project_id: &str,
    kind: &str,
    objective: &str,
    path: &str,
    grant_id: &str,
    node_id: &str,
    worker_id: &str,
    model_resource: Option<(&str, &str, Option<Value>)>,
) -> Result<Value> {
    let ticket_id = uuid::Uuid::new_v4().to_string();
    create_ticket_inner(
        store,
        project_id,
        kind,
        objective,
        path,
        None,
        grant_id,
        Some(node_id),
        Some(worker_id),
        Some(kind),
        model_resource,
        None,
        0,
        Some(&ticket_id),
    )
}

#[allow(clippy::too_many_arguments)]
fn create_ticket_inner(
    store: &mut Store,
    project_id: &str,
    kind: &str,
    objective: &str,
    path: &str,
    content: Option<&str>,
    grant_id: &str,
    preferred: Option<&str>,
    worker: Option<&str>,
    capability: Option<&str>,
    model_resource: Option<(&str, &str, Option<Value>)>,
    source_work: Option<SourceWork>,
    priority: i64,
    explicit_bare_ticket_id: Option<&str>,
) -> Result<Value> {
    if explicit_bare_ticket_id.is_some_and(|ticket| {
        source_work.is_some()
            || uuid::Uuid::parse_str(ticket).is_err()
            || kind.starts_with("dispatch_")
    }) {
        bail!("A dispatch Ticket needs one new bare UUID and no legacy Source relation");
    }
    if !(-100..=100).contains(&priority) {
        bail!("Ticket priority must be an integer between -100 and 100");
    }
    if let Some(work) = &source_work {
        if kind != "read_summary"
            || content.is_some()
            || model_resource.is_some()
            || preferred != Some(work.spec.value["node_id"].as_str().unwrap_or_default())
            || capability != Some("read_summary")
            || worker != Some(work.spec.value["worker_id"].as_str().unwrap_or_default())
            || work.project != project_id
            || work.objective != objective
            || work.path != path
            || work.event_digest
                != work.spec.value["event_request_digest"]
                    .as_str()
                    .unwrap_or_default()
            || work.spec.value["grant_id"] != grant_id
            || priority != 0
        {
            bail!("The frozen Source task specification does not match this Ticket request");
        }
    }
    let node_id = matching_physical_node(
        store,
        capability.unwrap_or(kind),
        preferred,
        &store.get("grants", grant_id)?.context("Grant not found")?,
        worker.unwrap_or("default"),
    )?;
    let model_content = if let Some((provider, model, ref binding)) = model_resource {
        let binding = binding.as_ref().ok_or_else(|| {
            anyhow::anyhow!("A registered model binding is mandatory for model_text")
        })?;
        let direct_dispatch =
            explicit_bare_ticket_id.is_some() && binding["schema"] == "loom.dispatch-model-text.v1";
        let schema = if direct_dispatch {
            binding["schema"].as_str().unwrap_or("loom.model-text.v1")
        } else {
            "loom.model-text.v1"
        };
        Some(json!({"schema":schema,"objective":objective,"provider":provider,"model":model,"model_binding":binding}).to_string())
    } else {
        None
    };
    if kind == "model_text" {
        let request: Value = serde_json::from_str(model_content.as_deref().unwrap_or_default())?;
        if request["model_binding"]
            != model_resource
                .as_ref()
                .map_or(Value::Null, |(_, _, binding)| {
                    binding.clone().unwrap_or(Value::Null)
                })
            || !request["model_binding"].is_object()
        {
            bail!("A registered immutable model binding is mandatory for model_text");
        }
    }
    let content = model_content.as_deref().or(content);
    if (kind == "model_text") != model_resource.is_some() {
        bail!(
            "Each text-model Ticket must have its explicit resource and no other kind may carry it"
        );
    }
    if kind == "model_text" {
        let Some((provider, model, _)) = model_resource else {
            bail!("model_text must have an explicit provider/model resource");
        };
        if !valid_model_route(provider, model) {
            bail!("model_text requires bounded public provider/model identifiers");
        }
    }
    let now = crate::now();
    let ticket = source_work
        .as_ref()
        .and_then(|work| work.spec.value["ticket_id"].as_str().map(ToOwned::to_owned))
        .or_else(|| explicit_bare_ticket_id.map(ToOwned::to_owned))
        .unwrap_or_else(|| id("tkt"));
    let binding = grant_binding_for_placement(store, grant_id)?;
    let mut placement = if let Some(binding_id) = &binding {
        crate::inventory::decide_placement(
            store,
            &crate::inventory::PlacementRequest {
                project_id: project_id.to_owned(),
                capability: capability.unwrap_or(kind).to_owned(),
                worker_id: worker.unwrap_or("default").to_owned(),
                preferred_node_id: preferred.map(ToOwned::to_owned),
                grant_id: grant_id.to_owned(),
                project_binding_id: binding_id.clone(),
                evaluated_at: chrono::Utc::now(),
                hardware: None,
            },
        )?
    } else {
        crate::inventory::PlacementDecision {
            schema: crate::inventory::INVENTORY_SCHEMA.to_owned(),
            selected: None,
            waiting: vec![],
            explanation: "No authorized ProjectBinding covers this placement.".to_owned(),
            existing_grant_matching_passed: false,
            permission_boundary: crate::inventory::DISCOVERY_BOUNDARY.to_owned(),
        }
    };
    placement.explanation = if binding.is_some() {
        placement.explanation
    } else {
        "No exact, authorized ProjectBinding covers this task.".to_owned()
    };
    let Some(node_id) = node_id else {
        let worker = worker.unwrap_or("default");
        let node = preferred.unwrap_or("waiting_for_host");
        let placement_node = if let Some(work) = &source_work {
            if work.event_digest
                != work.spec.value["event_request_digest"]
                    .as_str()
                    .unwrap_or_default()
                || work.spec.value["grant_digest"]
                    .as_str()
                    .unwrap_or_default()
                    .is_empty()
                || work.spec.value["installation_id"]
                    .as_str()
                    .unwrap_or_default()
                    .is_empty()
                || work.spec.value["grant_id"] != grant_id
                || work.spec.value["project_id"] != project_id
                || work.spec.value["node_id"] != node
                || work.spec.value["worker_id"] != worker
            {
                bail!("The actual Node cannot mutate the frozen Source work specification");
            }
            work.spec.value["node_id"].as_str().unwrap_or_default()
        } else {
            node
        };
        let tx = store.conn_mut().savepoint()?;
        tx.execute("INSERT INTO tickets(id,project_id,objective,kind,relative_path,content,status,grant_id,grant_digest,node_id,installation_id,worker_id,created_at,updated_at,priority) VALUES(?1,?2,?3,?4,?5,?6,'waiting_approval',?7,?8,?9,?10,?11,?12,?12,?13)",params![ticket,project_id,objective,kind,path,content,grant_id,source_work.as_ref().map(|work| work.spec.value["grant_digest"].as_str().unwrap_or_default()).unwrap_or_default(),placement_node,source_work.as_ref().map(|work| work.spec.value["installation_id"].as_str().unwrap_or_default()).unwrap_or_default(),worker,now,priority])?;
        crate::store::audit_tx(
            &tx,
            Some(&ticket),
            "controller",
            "assignment.waiting",
            &json!({"required_capability":capability.unwrap_or(kind),"grant_id":grant_id,"priority":priority,"hint":"Wait for a covered node or explicitly reassign with a new Grant.","placement":&placement}),
        )?;
        if let Some(work) = source_work {
            crate::source_events::attach_event_to_ticket(&tx, &work)
                .map_err(|error| anyhow::anyhow!(error.message))?;
        }
        tx.commit()?;
        return store.detail(&ticket).context("new queued ticket");
    };
    let grant = store.get("grants", grant_id)?.context("Grant not found")?;
    let worker = worker.unwrap_or("default");
    if let Some(bound_worker) = grant["worker_id"].as_str().filter(|root| !root.is_empty()) {
        if bound_worker != worker {
            bail!("Worker placement exceeds Grant scope")
        }
    }
    let assignment = explicit_bare_ticket_id
        .map(|_| uuid::Uuid::new_v4().to_string())
        .unwrap_or_else(|| id("asg"));
    let at = now;
    let expires = (chrono::Utc::now() + chrono::Duration::seconds(75)).to_rfc3339();
    let tx = store.conn_mut().savepoint()?;
    tx.execute("INSERT INTO tickets(id,project_id,objective,kind,relative_path,content,status,grant_id,grant_digest,node_id,installation_id,worker_id,attempt,created_at,updated_at,priority) VALUES(?1,?2,?3,?4,?5,?6,'running',?7,(SELECT digest FROM grants WHERE id=?7),?8,?9,?10,1,?11,?11,?12)",params![ticket,project_id,objective,kind,path,content,grant_id,node_id["id"].as_str(),node_id["installation_id"].as_str(),worker,at,priority])?;
    tx.execute("INSERT INTO assignments(id,ticket_id,node_id,worker_id,attempt,lease_id,lease_epoch,lease_expires_at,created_at) VALUES(?1,?2,?3,?4,1,?5,1,?6,?7)",params![assignment,ticket,node_id["id"].as_str(),worker,id("lease"),expires,at])?;
    tx.execute("INSERT INTO messages(id,ticket_id,sender,recipient,kind,content,visibility,created_at) VALUES(?1,?2,'user','concierge','activity',?3,'summary',?4)",params![crate::id("msg"),ticket,"Ticket saved; an authorized assignment and lease were issued.",at])?;
    crate::store::audit_tx(
        &tx,
        Some(&ticket),
        "controller",
        "assignment.leased",
        &json!({"assignment_id":assignment,"node_id":node_id["id"],"grant_id":grant_id,"priority":priority,"placement":&placement}),
    )?;
    if let Some(work) = source_work {
        if work.event_digest
            != work.spec.value["event_request_digest"]
                .as_str()
                .unwrap_or_default()
            || work.spec.value["node_id"] != node_id["id"]
            || work.spec.value["installation_id"] != node_id["installation_id"]
        {
            bail!("The selected host or event no longer matches the immutable Source spec");
        }
        crate::source_events::attach_event_to_ticket(&tx, &work)
            .map_err(|error| anyhow::anyhow!(error.message))?;
        crate::store::audit_tx(
            &tx,
            Some(&ticket),
            "client",
            "source.ticket.linked",
            &json!({"source_event_id":work.event_id,"ticket_id":ticket,"task_digest":work.spec.digest,"binding":"independently_authorized_new_task"}),
        )?;
    }
    tx.commit()?;
    store.detail(&ticket)
}

const ELIGIBLE_ASSIGNMENTS: &str = r#"
WITH eligible AS (
    SELECT t.id AS ticket_id,t.project_id,t.kind,t.objective,t.relative_path,t.content,
           t.status,t.node_id,t.installation_id,t.worker_id,t.attempt,t.grant_digest,
           t.cancel_requested,t.priority,a.id AS assignment_id,a.lease_id,a.lease_epoch,
           a.lease_expires_at,g.operations AS grant_operations,
           g.revoked_at AS grant_revoked_at,a.created_at AS assignment_created_at,
           a.acknowledged_at
    FROM assignments a
    JOIN tickets t ON t.id=a.ticket_id
    JOIN grants g ON g.id=t.grant_id
    WHERE a.node_id=?1 AND t.attempt=a.lease_epoch
      AND (t.status IN ('running','cancel_requested')
           OR (t.status IN ('reconciling') AND a.last_report_at IS NULL))
      AND (g.revoked_at IS NULL
           -- Revocation can win the race with the ordinary ACK: the local effect
           -- exists but acknowledged_at is still NULL. Admit only this unreported,
           -- bounded edit for reconciliation, regardless of its ACK timestamp.
           -- A v2 Grant alone proves no local completion. The Node must prove that
           -- from its own evidence or reject the frame, never rerun the edit.
           OR (t.status='reconciling' AND t.kind='edit_file' AND t.cancel_requested=0
               AND a.last_report_at IS NULL
               AND g.version=2 AND t.grant_digest=g.digest))
      AND (a.acknowledged_at IS NULL OR t.cancel_requested=1 OR t.status='reconciling')
      /* Ordinary execute excludes offline Workers only in its own candidate query. */
 )
SELECT ticket_id,project_id,kind,objective,relative_path,content,status,node_id,
       installation_id,worker_id,attempt,grant_digest,cancel_requested,assignment_id,
       lease_id,lease_epoch,lease_expires_at,grant_operations,grant_revoked_at
FROM eligible
 WHERE TRUE"#;

/// Availability is not an artefact of parsing legacy storage in JSON table functions.
/// Only an exact, explicitly-offline declaration excludes a fresh ordinary execute.
fn ordinary_execute_worker_offline(
    store: &Store,
    node_id: &str,
    candidate: &Value,
) -> Result<bool> {
    let loader = candidate["ticket_id"].as_str().unwrap_or_default();
    let records = store.query(
        "SELECT n.workers FROM grants g JOIN nodes n ON n.id=?2 AND (n.installation_id=g.installation_id OR g.installation_id IN ('','*') OR g.installation_id IS NULL) WHERE g.id=(SELECT grant_id FROM tickets WHERE id=?1) AND g.node_id=?2 AND (?3='' OR n.installation_id=?3)",
        params![
            loader,
            node_id,
            candidate["installation_id"].as_str().unwrap_or_default()
        ],
    )?;
    let requested = candidate["worker_id"].as_str().unwrap_or("default");
    Ok(records.iter().any(|record| {
        record["workers"].as_array().is_some_and(|workers| {
            workers.iter().any(|worker| {
                worker
                    .get("worker_id")
                    .or_else(|| worker.get("id"))
                    .and_then(Value::as_str)
                    == Some(requested)
                    && worker["status"] == "offline"
            })
        })
    }))
}

pub fn assignment_for_poll(store: &mut Store, node_id: &str) -> Result<Option<Value>> {
    crate::dispatch::advance_all(store)?;
    crate::pipeline::advance_all(store)?;
    let stop = store.query(
        &format!("{ELIGIBLE_ASSIGNMENTS} AND (status='reconciling' OR cancel_requested=1) ORDER BY cancel_requested=1 DESC, acknowledged_at IS NULL, assignment_created_at DESC LIMIT 1"),
        [node_id],
    )?;
    let assignment = if let Some(stop) = stop.into_iter().next() {
        Some(stop)
    } else {
        let candidates = store.query(
            &format!("{ELIGIBLE_ASSIGNMENTS} AND acknowledged_at IS NULL AND status='running' AND cancel_requested=0 ORDER BY priority DESC,assignment_created_at DESC"),
            [node_id],
        )?;
        let mut selected = None;
        for candidate in candidates {
            if !ordinary_execute_worker_offline(store, node_id, &candidate)? {
                selected = Some(candidate);
                break;
            }
        }
        selected
    };
    if let Some(mut assignment) = assignment {
        // The ordinary execute selection above excludes only explicit offline
        // Workers. Legacy empty worker declarations have no such status to reject;
        // reconcile and stop frames retain their own existing permission path.
        crate::source_events::ensure_source_work_approval(
            store,
            assignment["ticket_id"].as_str().unwrap_or_default(),
        )?;
        let current = assignment["lease_epoch"].as_i64().unwrap_or(0);
        let id = assignment["assignment_id"]
            .as_str()
            .unwrap_or_default()
            .to_owned();
        if assignment["status"] == "running" {
            let ticket_id = assignment["ticket_id"].as_str().unwrap_or_default();
            let dispatched = store.query(
                "SELECT 1 AS present FROM dispatch_stages WHERE ticket_id=?1 LIMIT 1",
                [ticket_id],
            )?;
            // A dispatch root may pay isolated DSH process/Profile cold-start
            // before its first outbound execution. This is still a finite Lease,
            // never longer Report validity or a replacement Grant/binding.
            let lease_seconds = if dispatched.is_empty() { 45 } else { 120 };
            store.conn().execute(
                "UPDATE assignments SET lease_expires_at=?1 WHERE id=?2 AND lease_epoch=?3",
                params![
                    (chrono::Utc::now() + chrono::Duration::seconds(lease_seconds)).to_rfc3339(),
                    id,
                    current
                ],
            )?;
            assignment["lease_expires_at"] =
                json!((chrono::Utc::now() + chrono::Duration::seconds(lease_seconds)).to_rfc3339());
        }
        assignment["purpose"] = json!(if assignment["status"] == "reconciling" {
            "reconcile"
        } else {
            "execute"
        });
        assignment["protocol"] = json!("loom.node.v1");
        assignment["id"] = assignment["assignment_id"].clone();
        assignment["node_id"] = json!(node_id);
        // Multi-Worker Host Nodes route the Assignment to exactly the Worker
        // named by the current Ticket/Grant; never silently fall back to
        // "default" when an ACP Worker was targeted.
        if assignment["worker_id"].as_str().is_none_or(str::is_empty) {
            assignment["worker_id"] = json!("default");
        }
        assignment["grant_status"] = json!(true);
        assignment["operation"] = json!({"kind":assignment["kind"],"path":assignment["relative_path"],"write":assignment["kind"]=="edit_file" || assignment["kind"]=="acp_agent_edit"});
        if assignment["kind"] == "model_text" {
            let input: Value = serde_json::from_str(
                assignment["content"]
                    .as_str()
                    .context("A text-model Ticket must contain its bounded immutable request")?,
            )?;
            let direct_dispatch = input["schema"] == "loom.dispatch-model-text.v1";
            if (!direct_dispatch && input["schema"] != "loom.model-text.v1")
                || input["objective"] != assignment["objective"]
                || !valid_model_route(
                    input["provider"].as_str().unwrap_or_default(),
                    input["model"].as_str().unwrap_or_default(),
                )
            {
                bail!("Text-model request metadata changed or has no valid public route");
            }
            assignment["provider"] = input["provider"].clone();
            assignment["model"] = input["model"].clone();
            assignment["model_binding"] = input["model_binding"].clone();
            assignment["dispatch_model"] = json!(direct_dispatch);
            if !assignment["model_binding"].is_object() {
                bail!("A registered model binding is required for every text-model Assignment");
            }
            if direct_dispatch {
                let binding = &assignment["model_binding"];
                let node = store.query(
                    "SELECT n.workers FROM nodes n WHERE n.id=?1 AND n.installation_id=?2 AND n.revoked_at IS NULL",
                    params![binding["node_id"].as_str().unwrap_or_default(),binding["installation_id"].as_str().unwrap_or_default()],
                )?;
                if binding["schema"] != "loom.dispatch-model-text.v1"
                    || binding["provider"] != assignment["provider"]
                    || binding["model"] != assignment["model"]
                    || binding["node_id"] != assignment["node_id"]
                    || binding["installation_id"] != assignment["installation_id"]
                    || binding["worker_id"] != assignment["worker_id"]
                    || binding["project_id"] != assignment["project_id"]
                    || node.len() != 1
                {
                    bail!("Direct dispatch model input no longer matches its exact current Node identity");
                }
            }
        }
        if assignment["kind"] == "credential_ref" {
            let ticket = store
                .get(
                    "tickets",
                    assignment["ticket_id"].as_str().unwrap_or_default(),
                )?
                .ok_or_else(|| anyhow::anyhow!("Credential task Ticket is absent"))?;
            let verified = crate::credential_ref::authority(
                store,
                assignment["ticket_id"].as_str().unwrap_or_default(),
                &assignment,
            )?;
            assignment["project_id"] = ticket["project_id"].clone();
            assignment["installation_id"] = ticket["installation_id"].clone();
            assignment["credential_ref"] = verified["credential_ref"].clone();
            assignment["grant_credential_ref"] = verified["grant_credential_ref"].clone();
            assignment["credential_revoke_expected"] =
                verified["credential_revoke_expected"].clone();
            assignment["credential_action"] = verified["action"].clone();
        }
        assignment["grant"] = json!(store
            .query(
                "SELECT * FROM grants WHERE id=(SELECT grant_id FROM tickets WHERE id=?1)",
                [assignment["ticket_id"].as_str().unwrap_or_default()]
            )?
            .into_iter()
            .next());
        let revoked_stop = !assignment["grant_revoked_at"].is_null();
        // Grants are created at version 1. The sole production version mutation is
        // revoke_grant's single increment, and the revoked selection above also
        // requires the Ticket's original digest to match. Preserve that admitted
        // version for the node-side identity fence; the Grant object separately
        // exposes its current version and revoked status. Never infer other deltas.
        assignment["grant_version"] = if revoked_stop {
            json!(1)
        } else {
            assignment["grant"]["version"].clone()
        };
        assignment["grant_digest"] = assignment["grant"]["digest"].clone();
        assignment["grants"] = json!([assignment["grant"]]);
        if assignment["kind"] == "model_text" {
            if assignment["dispatch_model"] != true {
                let verified = crate::model_registry::bound_for_invocation(store, &assignment)?;
                if verified["placement_auditable"] != true {
                    bail!("The invocation did not produce an auditable current placement binding");
                }
            }
            if assignment["dispatch_model"] != true {
                let place_grant = store
                    .get(
                        "grants",
                        assignment["model_binding"]["placement_grant_id"]
                            .as_str()
                            .unwrap_or_default(),
                    )?
                    .ok_or_else(|| anyhow::anyhow!("The current placement Grant is absent"))?;
                assignment["grants"] = json!([assignment["grant"], place_grant]);
            }
        }
        let binding = store.query(
            "SELECT root_scope,project_id,node_id,installation_id,worker_id FROM project_bindings WHERE id=?1 AND revoked_at IS NULL",
            [assignment["grant"]["project_binding_id"].as_str().unwrap_or_default()],
        )?.into_iter().next().ok_or_else(|| anyhow::anyhow!("The assignment's exact project binding is gone"))?;
        if revoked_stop {
            let exact_physical_binding = [
                ("project_id", "project_id"),
                ("node_id", "node_id"),
                ("installation_id", "installation_id"),
                ("worker_id", "worker_id"),
            ]
            .into_iter()
            .all(|(binding_key, ticket_key)| binding[binding_key] == assignment[ticket_key]);
            let root = binding["root_scope"].as_str().unwrap_or_default();
            if !exact_physical_binding || !root.starts_with('/') || root == "/" {
                bail!("A revoked assignment requires its original exact physical project binding");
            }
            // This stop is only for deterministic file work, not the reissued
            // source-input or special model/credential authority paths.
            if crate::pipeline::input_for_assignment(
                store,
                assignment["ticket_id"].as_str().unwrap_or_default(),
            )?
            .is_some()
            {
                bail!("A revoked stop cannot carry a derived source-work authority path");
            }
        }
        if assignment["kind"] != "credential_ref" {
            assignment["grant"]["project_root"] = binding["root_scope"].clone();
        }
        assignment["resource"] = binding;
        if let Some(source) = crate::pipeline::input_for_assignment(
            store,
            assignment["ticket_id"].as_str().unwrap_or_default(),
        )? {
            assignment["artifact_input"] = source;
        }
        if assignment["purpose"] == "execute" && assignment["status"] == "running" {
            if let Some(input) = crate::dispatch::input_for_assignment(
                store,
                assignment["ticket_id"].as_str().unwrap_or_default(),
            )? {
                // ACP Agent stages consume the SHA-256 verified upstream input
                // through the generic `upstream_input` wire field; the
                // DSH-native plugin keeps its established `dispatch_input`.
                let is_acp = assignment["kind"]
                    .as_str()
                    .is_some_and(|kind| kind.starts_with("acp_"));
                assignment["dispatch_input"] = serde_json::to_value(input.clone())?;
                if is_acp && !input.depends_on.is_empty() {
                    assignment["upstream_input"] = serde_json::to_value(input)?;
                }
            }
        }
        assignment["grant_status"] = json!(assignment["grant"]["revoked_at"].is_null());
        Ok(Some(assignment))
    } else {
        Ok(None)
    }
}

#[cfg(test)]
mod priority_tests {
    use super::super::lifecycle::cancel;
    use super::*;

    struct Fixture {
        _directory: tempfile::TempDir,
        store: Store,
    }

    fn insert_ticket(store: &Store, id: &str, priority: i64) {
        store
            .conn()
            .execute(
                "INSERT INTO tickets(id,project_id,objective,kind,relative_path,content,status,grant_id,grant_digest,node_id,installation_id,worker_id,attempt,cancel_requested,created_at,updated_at,priority) VALUES(?1,'project',?1,'read_summary','README.md',NULL,'running','grant','grant-digest','node','installation','default',1,0,?2,?2,?3)",
                params![id, format!("2026-01-01T00:00:{id}Z"), priority],
            )
            .unwrap();
        store
            .conn()
            .execute(
                "INSERT INTO assignments(id,ticket_id,node_id,worker_id,attempt,lease_id,lease_epoch,lease_expires_at,created_at) SELECT 'assignment-' || id,id,'node','default',1,'lease-' || id,1,'2100-01-01T00:00:00Z',created_at FROM tickets WHERE id=?1",
                [id],
            )
            .unwrap();
    }

    fn fixture() -> Fixture {
        let directory = tempfile::tempdir().unwrap();
        let store = Store::open(directory.path()).unwrap();
        let at = crate::now();
        store.conn().execute_batch("INSERT INTO projects(id,name,root,mode,version,created_at,inventory) VALUES('project','Priority fixture','/owned/priority','read_only',1,'2026-01-01T00:00:00Z','{}'); INSERT INTO project_bindings(id,project_id,node_id,installation_id,worker_id,root_scope,binding_digest,approved_at) VALUES('binding','project','node','installation','default','/owned/priority','binding-digest','2026-01-01T00:00:00Z'); INSERT INTO grants(id,project_id,node_id,worker_id,installation_id,operations,version,digest,created_at,project_binding_id) VALUES('grant','project','node','default','installation','[\"read\"]',1,'grant-digest','2026-01-01T00:00:00Z','binding');").unwrap();
        store
            .conn()
            .execute("INSERT INTO nodes(id,installation_id,public_key,token_hash,status,capabilities,workers,inventory,registered_at,last_heartbeat) VALUES('node','installation','public','token','online','[\"read_summary\"]','[]','{}',?1,?1)", [&at])
            .unwrap();
        Fixture {
            _directory: directory,
            store,
        }
    }

    fn acknowledge(store: &Store, assignment: &Value) {
        assert_eq!(
            store
                .conn()
                .execute(
                    "UPDATE assignments SET acknowledged_at=?1 WHERE id=?2 AND acknowledged_at IS NULL",
                    params![crate::now(), assignment["assignment_id"].as_str().unwrap()],
                )
                .unwrap(),
            1
        );
    }

    #[test]
    fn priority_orders_only_unacknowledged_normal_assignments_with_zero_tie_unchanged() {
        let mut fixture = fixture();
        insert_ticket(&fixture.store, "01", 80);
        insert_ticket(&fixture.store, "02", 0);
        insert_ticket(&fixture.store, "03", 0);
        let selected = assignment_for_poll(&mut fixture.store, "node")
            .unwrap()
            .unwrap();
        assert_eq!(selected["ticket_id"], "01");
        assert!(selected.get("priority").is_none());
        assert!(selected["operation"].get("priority").is_none());
        acknowledge(&fixture.store, &selected);
        let selected = assignment_for_poll(&mut fixture.store, "node")
            .unwrap()
            .unwrap();
        assert_eq!(
            selected["ticket_id"], "03",
            "newer zero remains newest first"
        );
        acknowledge(&fixture.store, &selected);
        let selected = assignment_for_poll(&mut fixture.store, "node")
            .unwrap()
            .unwrap();
        assert_eq!(selected["ticket_id"], "02");
        acknowledge(&fixture.store, &selected);
        assert!(assignment_for_poll(&mut fixture.store, "node")
            .unwrap()
            .is_none());
    }

    #[test]
    fn offline_exact_worker_blocks_new_execute_without_suppressing_later_stop() {
        let mut fixture = fixture();
        insert_ticket(&fixture.store, "01", 80);
        // A second independently authorized healthy candidate must not be
        // starved by an offline higher-priority candidate on the same Node.
        insert_ticket(&fixture.store, "02", -100);
        fixture.store.conn().execute_batch(
            "INSERT INTO project_bindings(id,project_id,node_id,installation_id,worker_id,root_scope,binding_digest,approved_at) VALUES('standby-binding','project','node','installation','standby','/owned/priority','standby-binding-digest','2026-01-01T00:00:00Z');
             INSERT INTO grants(id,project_id,node_id,worker_id,installation_id,operations,version,digest,created_at,project_binding_id) VALUES('standby-grant','project','node','standby','installation','[\"read\"]',1,'standby-grant-digest','2026-01-01T00:00:00Z','standby-binding');
             UPDATE tickets SET worker_id='standby',grant_id='standby-grant',grant_digest='standby-grant-digest' WHERE id='02';
             UPDATE assignments SET worker_id='standby' WHERE id='assignment-02';"
        ).unwrap();
        assert!(assignment_for_poll(&mut fixture.store, "node").unwrap().is_some(),
            "The original default assignment is valid while both its Worker and its Grant are healthy");
        // Both declarations belong to this exact Node/Installation. The online
        // standby is not a replacement source for the exact default Worker.
        let workers = json!([
            {"worker_id":"default","harness_kind":"dsh-loom","status":"online"},
            {"worker_id":"standby","harness_kind":"dsh-loom","status":"online"}
        ]);
        assert_eq!(
            fixture.store.conn().execute(
                "UPDATE nodes SET workers=?1 WHERE id='node' AND installation_id='installation'",
                [workers.to_string()],
            ).unwrap(),
            1
        );
        let initial = assignment_for_poll(&mut fixture.store, "node")
            .unwrap()
            .expect("the healthy exact Worker must receive its ordinary work");
        assert_eq!(initial["id"], "assignment-01");
        assert_eq!(initial["purpose"], "execute");
        assert_eq!(initial["worker_id"], "default");
        assert_eq!(initial["grant_status"], true);
        assert_eq!(initial["grant"]["id"], "grant");
        assert_eq!(initial["grant"]["digest"], "grant-digest");
        assert_eq!(initial["grant"]["project_root"], "/owned/priority");
        assert_eq!(initial["operation"]["path"], "README.md");
        assert!(initial["grant"]["revoked_at"].is_null());
        assert!(initial.get("artifact_input").is_none());
        eprintln!("HEALTHY ordinary execute: {initial}");

        // Preserve the old Ticket projection's blank installation field from the
        // baseline, while its actual Grant remains the concrete installation identity.
        fixture
            .store
            .conn()
            .execute("UPDATE tickets SET installation_id='' WHERE id='01'", [])
            .unwrap();
        let before_fault = (
            fixture.store.get("projects", "project").unwrap().unwrap(),
            fixture.store.get("grants", "grant").unwrap().unwrap(),
            fixture.store.detail("01").unwrap(),
            fixture
                .store
                .query("SELECT * FROM project_bindings", [])
                .unwrap(),
            fixture.store.query("SELECT * FROM nodes", []).unwrap(),
        );
        let admitted_assignment = before_fault.2["assignments"][0].clone();
        assert_eq!(admitted_assignment["id"], initial["id"]);
        assert_eq!(admitted_assignment["lease_id"], initial["lease_id"]);
        assert!(
            crate::parse_time(admitted_assignment["lease_expires_at"].as_str().unwrap()).is_ok()
        );
        assert!(admitted_assignment["acknowledged_at"].is_null());
        assert!(admitted_assignment["last_report_at"].is_null());
        assert!(admitted_assignment["cancelled_at"].is_null());
        for table in ["reports", "artifacts", "effects"] {
            assert!(fixture
                .store
                .query(&format!("SELECT * FROM {table}"), [])
                .unwrap()
                .is_empty());
        }

        // Preserve every heartbeat, registration, capability and Installation
        // fact: only the exact default Worker's own status changes here.
        assert_eq!(
            fixture.store.conn().execute(
                "UPDATE nodes SET workers=json_set(workers,'$[0].status','offline') WHERE id='node' AND installation_id='installation' AND json_extract(workers,'$[0].worker_id')='default' AND json_extract(workers,'$[1].worker_id')='standby'",
                [],
            ).unwrap(),
            1
        );
        let offline_node = fixture
            .store
            .query("SELECT * FROM nodes", [])
            .unwrap()
            .remove(0);
        for (key, value) in before_fault.4[0].as_object().unwrap() {
            if key != "workers" {
                assert_eq!(offline_node[key], *value, "unexpected Node mutation: {key}");
            }
        }
        assert_eq!(offline_node["workers"][0]["status"], "offline");
        assert_eq!(offline_node["workers"][1]["status"], "online");

        let lease_before_fault_poll = admitted_assignment["lease_expires_at"].clone();
        let faulty = assignment_for_poll(&mut fixture.store, "node").unwrap();
        let after_fault_poll = (
            fixture.store.get("projects", "project").unwrap().unwrap(),
            fixture.store.get("grants", "grant").unwrap().unwrap(),
            fixture.store.detail("01").unwrap(),
            fixture
                .store
                .query("SELECT * FROM project_bindings", [])
                .unwrap(),
        );
        let lease_after_fault_poll =
            after_fault_poll.2["assignments"][0]["lease_expires_at"].clone();
        eprintln!(
            "OFFLINE actual assignment={}; lease before={}, after={}; grant={}; ticket={}; artifacts={}; assignments={}; original target/path/digest={}/{}/{}",
            faulty.as_ref().map_or_else(|| "null".to_owned(), ToString::to_string),
            lease_before_fault_poll,
            lease_after_fault_poll,
            after_fault_poll.1,
            after_fault_poll.2,
            after_fault_poll.2["artifacts"],
            after_fault_poll.2["assignments"],
            initial["operation"]["path"],
            initial["operation"]["path"],
            initial["grant_digest"],
        );
        // Capture the actual bug before its RED assertion stops this focused test.
        assert_eq!(after_fault_poll.0, before_fault.0);
        assert_eq!(after_fault_poll.1, before_fault.1);
        let mut ticket_after = after_fault_poll.2.clone();
        let mut ticket_before = before_fault.2.clone();
        ticket_after["assignments"][0]["lease_expires_at"] = Value::Null;
        ticket_before["assignments"][0]["lease_expires_at"] = Value::Null;
        assert_eq!(ticket_after, ticket_before, "apart from an erroneous delivery's Lease refresh, the Ticket, work, effects and Assignment history must be unchanged");
        assert_eq!(after_fault_poll.3, before_fault.3);
        let standby = faulty.expect(
            "offline top candidate must not hide a different already-authorized healthy task",
        );
        assert_eq!(standby["id"], "assignment-02");
        assert_eq!(standby["ticket_id"], "02");
        assert_eq!(standby["worker_id"], "standby");
        assert_eq!(standby["purpose"], "execute");
        assert_eq!(standby["grant"]["id"], "standby-grant");
        assert_eq!(standby["grant"]["worker_id"], "standby");
        assert_eq!(standby["resource"]["worker_id"], "standby");
        assert_ne!(standby["ticket_id"], initial["ticket_id"], "the healthy candidate is independently authorized, not the offline original Assignment renamed");
        assert_eq!(standby["grant_digest"], "standby-grant-digest");
        assert_eq!(
            fixture.store.detail("02").unwrap()["reports"]
                .as_array()
                .unwrap()
                .len(),
            0
        );
        assert_eq!(
            fixture.store.detail("02").unwrap()["artifacts"]
                .as_array()
                .unwrap()
                .len(),
            0
        );
        assert_eq!(
            fixture.store.detail("02").unwrap()["effects"]
                .as_array()
                .unwrap()
                .len(),
            0
        );
        assert!(assignment_for_poll(&mut fixture.store, "node")
            .unwrap()
            .is_some());
        acknowledge(&fixture.store, &standby);
        assert_eq!(
            lease_after_fault_poll, lease_before_fault_poll,
            "a rejected poll must not renew the existing Lease"
        );

        fixture.store.conn().execute(
            "UPDATE nodes SET workers=json_set(workers,'$[0].status','online') WHERE id='node' AND installation_id='installation'",
            [],
        ).unwrap();
        let recovered = assignment_for_poll(&mut fixture.store, "node")
            .unwrap()
            .unwrap();
        assert_eq!(recovered["purpose"], "execute");
        for key in [
            "id",
            "ticket_id",
            "worker_id",
            "lease_id",
            "lease_epoch",
            "operation",
            "grant_digest",
            "resource",
        ] {
            assert_eq!(recovered[key], initial[key], "{key}");
        }
        acknowledge(&fixture.store, &recovered);
        cancel(&fixture.store, "01").unwrap();
        let before_stop = fixture.store.detail("01").unwrap();
        let stop = assignment_for_poll(&mut fixture.store, "node")
            .unwrap()
            .unwrap();
        assert_eq!(stop["id"], initial["id"]);
        assert_eq!(
            stop["cancel_requested"], true,
            "a valid Grant's stop frame must still reach the restored exact Worker"
        );
        assert_eq!(stop["grant_status"], true);
        assert_eq!(stop["operation"], initial["operation"]);
        assert_eq!(
            fixture.store.detail("01").unwrap(),
            before_stop,
            "stop delivery itself must not create another execution or effect"
        );
        for table in ["reports", "artifacts", "effects"] {
            assert!(fixture
                .store
                .query(&format!("SELECT * FROM {table}"), [])
                .unwrap()
                .is_empty());
        }
        eprintln!("RESTORED ordinary stop remains deliverable: {stop}");
    }

    #[test]
    fn legacy_invalid_worker_metadata_does_not_break_ordinary_candidate_selection() {
        let mut fixture = fixture();
        insert_ticket(&fixture.store, "01", 0);
        for raw in ["[{broken-json", "\"legacy-worker-value\""] {
            fixture.store.conn().execute(
                "UPDATE nodes SET workers=?1 WHERE id='node' AND installation_id='installation'",
                [raw],
            ).unwrap();
            let selected = assignment_for_poll(&mut fixture.store, "node")
                .expect("Undecodable historical worker labels must not abort this established Assignment's poll")
                .expect("This legacy state has no explicit matching worker/offline fact to exclude");
            assert_eq!(selected["id"], "assignment-01");
            assert_eq!(selected["purpose"], "execute");
            assert_eq!(selected["grant"]["digest"], "grant-digest");
            let persisted = fixture
                .store
                .conn()
                .query_row("SELECT workers FROM nodes WHERE id='node'", [], |row| {
                    row.get::<_, String>(0)
                })
                .unwrap();
            assert_eq!(
                persisted, raw,
                "The original historical storage text must not be rewritten"
            );
            let legacy_value = serde_json::from_str(raw).unwrap_or_else(|_| json!(raw));
            assert_eq!(
                fixture.store.get("nodes", "node").unwrap().unwrap()["workers"],
                legacy_value,
                "The established Store projection may decode a bare JSON scalar without turning it into an Array"
            );
            for table in ["reports", "artifacts", "effects"] {
                assert!(fixture
                    .store
                    .query(&format!("SELECT * FROM {table}"), [])
                    .unwrap()
                    .is_empty());
            }
            acknowledge(&fixture.store, &selected);
            fixture
                .store
                .conn()
                .execute(
                    "UPDATE assignments SET acknowledged_at=NULL WHERE id='assignment-01'",
                    [],
                )
                .unwrap();
        }
        fixture.store.conn().execute(
            "UPDATE nodes SET workers='[{\"worker_id\":\"default\",\"status\":\"offline\"}]' WHERE id='node'", [],
        ).unwrap();
        assert!(
            assignment_for_poll(&mut fixture.store, "node")
                .unwrap()
                .is_none(),
            "The array guard still respects a real exact Worker-offline declaration"
        );
    }

    #[test]
    fn a_concrete_ticket_installation_is_not_shadowed_by_another_installation_under_legacy_wildcard_grant(
    ) {
        let mut fixture = fixture();
        insert_ticket(&fixture.store, "01", 0);
        fixture.store.conn().execute_batch(
            "INSERT INTO nodes(id,installation_id,public_key,token_hash,status,capabilities,workers,inventory,registered_at,last_heartbeat) SELECT id,'other-installation',public_key,token_hash,status,capabilities,'[{\"id\":\"default\",\"status\":\"offline\"}]',inventory,registered_at,last_heartbeat FROM nodes WHERE id='node' AND installation_id='installation';
             UPDATE grants SET installation_id='*' WHERE id='grant';"
        ).unwrap();
        let selected = assignment_for_poll(&mut fixture.store, "node")
            .unwrap().expect("The explicitly targeted healthy installation is not the other installation's offline worker");
        assert_eq!(selected["id"], "assignment-01");
        assert_eq!(selected["worker_id"], "default");
        assert_eq!(selected["installation_id"], "installation");
        assert_eq!(selected["grant_digest"], "grant-digest");
        for table in ["reports", "artifacts", "effects"] {
            assert!(fixture
                .store
                .query(&format!("SELECT * FROM {table}"), [])
                .unwrap()
                .is_empty());
        }
    }

    #[test]
    fn explicit_cancel_precedes_an_already_admitted_reconcile_candidate() {
        let mut fixture = fixture();
        insert_ticket(&fixture.store, "01", 0);
        insert_ticket(&fixture.store, "02", 0);
        let admitted = assignment_for_poll(&mut fixture.store, "node")
            .unwrap()
            .unwrap();
        assert_eq!(admitted["ticket_id"], "02");
        acknowledge(&fixture.store, &admitted);
        let acknowledged = fixture
            .store
            .get("assignments", admitted["id"].as_str().unwrap())
            .unwrap()
            .expect("The acknowledged Assignment must still exist");
        assert!(acknowledged["acknowledged_at"].is_string());
        fixture
            .store
            .conn()
            .execute("UPDATE tickets SET status='reconciling' WHERE id='02'", [])
            .unwrap();
        cancel(&fixture.store, "01").unwrap();
        let stopped = assignment_for_poll(&mut fixture.store, "node")
            .unwrap()
            .unwrap();
        assert_eq!(stopped["id"], "assignment-01", "An explicit cancellation must not be hidden by an unrelated acknowledged reconcile candidate");
        assert_eq!(stopped["cancel_requested"], true);
        assert_eq!(
            fixture
                .store
                .get("assignments", admitted["id"].as_str().unwrap())
                .unwrap()
                .expect("Confirmed reconcile history must not vanish behind the explicit stop"),
            acknowledged
        );
        for table in ["reports", "artifacts", "effects"] {
            assert!(fixture
                .store
                .query(&format!("SELECT * FROM {table}"), [])
                .unwrap()
                .is_empty());
        }
    }

    #[test]
    fn stop_first_includes_acknowledged_and_first_delivery_pre_cancel() {
        for acknowledged in [true, false] {
            let mut fixture = fixture();
            insert_ticket(&fixture.store, "01", -100);
            insert_ticket(&fixture.store, "02", 100);
            if acknowledged {
                fixture.store.conn().execute("UPDATE assignments SET acknowledged_at='2026-01-01T00:01:00Z' WHERE ticket_id='01'", []).unwrap();
            }
            fixture
                .store
                .conn()
                .execute(
                    "UPDATE tickets SET status='cancel_requested',cancel_requested=1 WHERE id='01'",
                    [],
                )
                .unwrap();
            let selected = assignment_for_poll(&mut fixture.store, "node")
                .unwrap()
                .unwrap();
            assert_eq!(selected["ticket_id"], "01", "acknowledged={acknowledged}");
            assert_eq!(selected["cancel_requested"], true);
            assert!(selected.get("priority").is_none());
            fixture.store.conn().execute("UPDATE assignments SET last_report_at='2026-01-01T00:02:00Z' WHERE ticket_id='01'", []).unwrap();
            fixture
                .store
                .conn()
                .execute("UPDATE tickets SET status='cancelled' WHERE id='01'", [])
                .unwrap();
            let selected = assignment_for_poll(&mut fixture.store, "node")
                .unwrap()
                .unwrap();
            assert_eq!(selected["ticket_id"], "02");
            assert!(assignment_for_poll(&mut fixture.store, "intruder")
                .unwrap()
                .is_none());
        }
    }
}

#[cfg(test)]
mod revoked_assignment_tests {
    use super::*;
    use std::sync::{Arc, Mutex};

    struct Fixture {
        _directory: tempfile::TempDir,
        store: Store,
    }

    fn fixture(kind: &str) -> Fixture {
        let directory = tempfile::tempdir().unwrap();
        let store = Store::open(directory.path()).unwrap();
        let created = crate::now();
        store.conn().execute("INSERT INTO projects(id,name,root,mode,version,created_at,inventory) VALUES('project','Bounded fixture','/private/poll-fixture','read_write',1,?1,'{}')", [&created]).unwrap();
        store.conn().execute("INSERT INTO project_bindings(id,project_id,node_id,installation_id,worker_id,root_scope,binding_digest,approved_at) VALUES('binding','project','node','installation','default','/private/poll-fixture','binding-digest',?1)", [&created]).unwrap();
        store.conn().execute("INSERT INTO grants(id,project_id,node_id,worker_id,installation_id,operations,version,digest,created_at,project_binding_id) VALUES('grant','project','node','default','installation','[\"write\"]',1,'original-grant-digest',?1,'binding')", [&created]).unwrap();
        store.conn().execute("INSERT INTO tickets(id,project_id,objective,kind,relative_path,content,status,grant_id,grant_digest,node_id,installation_id,worker_id,attempt,created_at,updated_at) VALUES('ticket','project','Bounded original work',?1,'src/calc.js','original task input','running','grant','original-grant-digest','node','installation','default',1,?2,?2)", params![kind,created]).unwrap();
        store.conn().execute("INSERT INTO assignments(id,ticket_id,node_id,worker_id,attempt,lease_id,lease_epoch,lease_expires_at,created_at) VALUES('assignment','ticket','node','default',1,'lease',1,?1,?2)", params![created,created]).unwrap();
        Fixture {
            _directory: directory,
            store,
        }
    }

    // Diagnostic-only SQL control proving the original ACK versus sibling rank.
    // No Worker status, expected ticket status, report, or effect is manipulated.
    const ORIGINAL_STOP_SUFFIX: &str = "AND (status='reconciling' OR cancel_requested=1) ORDER BY assignment_created_at DESC LIMIT 1";

    fn revoke_running(fixture: &Fixture, acknowledged: bool) {
        let at = crate::now();
        fixture
            .store
            .conn()
            .execute(
                "UPDATE grants SET revoked_at=?1,version=version+1 WHERE id='grant'",
                [&at],
            )
            .unwrap();
        fixture
            .store
            .conn()
            .execute(
                "UPDATE tickets SET status='reconciling',updated_at=?1 WHERE id='ticket'",
                [&at],
            )
            .unwrap();
        fixture
            .store
            .conn()
            .execute(
                "UPDATE assignments SET lease_expires_at=?1,acknowledged_at=?2 WHERE id='assignment'",
                params![&at, acknowledged.then_some(&at)],
            )
            .unwrap();
    }

    #[test]
    fn admitted_revoked_edit_file_gets_repeatable_stop_without_lease_or_identity_change() {
        let fixture = fixture("edit_file");
        let mut mutable_store = fixture.store;
        let initial = assignment_for_poll(&mut mutable_store, "node")
            .unwrap()
            .unwrap();
        assert_eq!(initial["purpose"], "execute");
        assert_eq!(initial["grant_status"], true);
        assert_eq!(initial["grant_version"], 1);

        mutable_store
            .conn()
            .execute(
                "UPDATE assignments SET acknowledged_at=?1 WHERE id='assignment'",
                [crate::now()],
            )
            .unwrap();
        let fixture = Fixture {
            _directory: fixture._directory,
            store: mutable_store,
        };
        revoke_running(&fixture, true);
        let expired = fixture
            .store
            .get("assignments", "assignment")
            .unwrap()
            .unwrap()["lease_expires_at"]
            .clone();
        let mut mutable_store = fixture.store;
        let stop = assignment_for_poll(&mut mutable_store, "node")
            .unwrap()
            .unwrap();
        let repeated = assignment_for_poll(&mut mutable_store, "node")
            .unwrap()
            .unwrap();

        for frame in [&stop, &repeated] {
            assert_eq!(initial["id"], frame["id"]);
            assert_eq!(initial["ticket_id"], frame["ticket_id"]);
            assert_eq!(initial["lease_id"], frame["lease_id"]);
            assert_eq!(initial["lease_epoch"], frame["lease_epoch"]);
            assert_eq!(initial["attempt"], frame["attempt"]);
            assert_eq!(initial["objective"], frame["objective"]);
            assert_eq!(initial["content"], frame["content"]);
            assert_eq!(initial["operation"], frame["operation"]);
            assert_eq!(initial["grant_digest"], frame["grant_digest"]);
            assert_eq!(initial["grant_version"], frame["grant_version"]);
            assert_eq!(frame["purpose"], "reconcile");
            assert_eq!(frame["grant_status"], false);
            assert_eq!(frame["cancel_requested"], false);
            assert_eq!(frame["lease_expires_at"], expired);
            assert_eq!(frame["grant"]["version"], 2);
            assert!(frame["grant"]["revoked_at"].is_string());
            assert_eq!(frame["grant"]["project_root"], "/private/poll-fixture");
            assert_eq!(frame["resource"]["node_id"], "node");
            assert_eq!(frame["resource"]["installation_id"], "installation");
            assert_eq!(frame["resource"]["worker_id"], "default");
        }
        assert_eq!(stop, repeated);
        assert_eq!(
            mutable_store
                .get("assignments", "assignment")
                .unwrap()
                .unwrap()["lease_expires_at"],
            expired,
            "the expired revoked lease must not be renewed"
        );
    }

    #[test]
    fn revoked_edit_is_reconciled_before_or_after_ack_but_not_after_report() {
        for acknowledged in [false, true] {
            let fixture = fixture("edit_file");
            revoke_running(&fixture, acknowledged);
            fixture.store.conn()
                .execute(
                    "UPDATE assignments SET cancelled_at='2026-01-01T00:00:00Z' WHERE id='assignment'",
                    [],
                )
                .unwrap();
            let expired = fixture
                .store
                .get("assignments", "assignment")
                .unwrap()
                .unwrap()["lease_expires_at"]
                .clone();
            let mut store = fixture.store;
            let snapshot = assignment_for_poll(&mut store, "node").unwrap().unwrap();
            let repeat = assignment_for_poll(&mut store, "node").unwrap().unwrap();
            for frame in [&snapshot, &repeat] {
                assert_eq!(frame["id"], "assignment");
                assert_eq!(frame["ticket_id"], "ticket");
                assert_eq!(frame["kind"], "edit_file");
                assert_eq!(frame["relative_path"], "src/calc.js");
                assert_eq!(frame["content"], "original task input");
                assert_eq!(frame["objective"], "Bounded original work");
                assert_eq!(frame["grant_digest"], "original-grant-digest");
                assert_eq!(frame["grant_version"], 1);
                assert_eq!(frame["lease_epoch"], 1);
                assert_eq!(frame["attempt"], 1);
                assert_eq!(frame["lease_expires_at"], expired);
                assert_eq!(frame["purpose"], "reconcile");
                assert_eq!(frame["grant_status"], false);
                assert_eq!(frame["cancel_requested"], false);
                assert_eq!(frame["node_id"], "node");
                assert_eq!(frame["worker_id"], "default");
                assert_eq!(frame["grant"]["version"], 2);
                assert!(frame["grant"]["revoked_at"].is_string());
                assert_eq!(frame["grant"]["project_root"], "/private/poll-fixture");
                assert!(frame.get("artifact_input").is_none());
            }
            assert_eq!(snapshot, repeat);
            assert!(assignment_for_poll(&mut store, "other-node")
                .unwrap()
                .is_none());
            store
                .conn()
                .execute(
                    "UPDATE assignments SET last_report_at=?1 WHERE id='assignment'",
                    [crate::now()],
                )
                .unwrap();
            assert!(assignment_for_poll(&mut store, "node").unwrap().is_none());
            assert!(assignment_for_poll(&mut store, "other-node")
                .unwrap()
                .is_none());
            let ticket = store.get("tickets", "ticket").unwrap().unwrap();
            assert_eq!(ticket["status"], "reconciling");
            assert_eq!(ticket["attempt"], 1);
            assert_eq!(ticket["cancel_requested"], false);
            let assignments = store.query("SELECT id FROM assignments", []).unwrap();
            assert_eq!(assignments, [json!({"id":"assignment"})]);
        }
    }

    #[test]
    fn non_edit_and_reported_revoked_work_cannot_use_the_reconcile_selection() {
        for (kind, acknowledged, reported) in [
            ("edit_file", false, true),
            ("edit_file", true, true),
            ("read_summary", false, false),
            ("read_summary", true, false),
            ("model_text", false, false),
            ("model_text", true, false),
            ("model_descriptor", true, false),
            ("credential_ref", true, false),
            ("dsh_agent_turn", true, false),
        ] {
            let fixture = fixture(kind);
            revoke_running(&fixture, acknowledged);
            if reported {
                fixture
                    .store
                    .conn()
                    .execute(
                        "UPDATE assignments SET last_report_at=?1 WHERE id='assignment'",
                        [crate::now()],
                    )
                    .unwrap();
            }
            let mut store = fixture.store;
            assert!(
                assignment_for_poll(&mut store, "node").unwrap().is_none(),
                "kind={kind}, acknowledged={acknowledged}, reported={reported} must not redeliver a revoked Assignment"
            );
            assert_eq!(
                store.get("assignments", "assignment").unwrap().unwrap()["last_report_at"]
                    .is_null(),
                !reported
            );
        }
    }

    #[test]
    fn a_changed_grant_or_explicit_cancel_cannot_become_a_revocation_snapshot() {
        for acknowledged in [false, true] {
            for mutation in [
                "UPDATE grants SET version=3 WHERE id='grant'",
                "UPDATE grants SET digest='changed-grant-digest' WHERE id='grant'",
                "UPDATE tickets SET grant_digest='changed-grant-digest' WHERE id='ticket'",
                "UPDATE tickets SET status='running' WHERE id='ticket'",
                "UPDATE tickets SET status='pending' WHERE id='ticket'",
                "UPDATE tickets SET status='succeeded' WHERE id='ticket'",
                "UPDATE tickets SET status='waiting_approval' WHERE id='ticket'",
                "UPDATE tickets SET cancel_requested=1 WHERE id='ticket'",
                "UPDATE assignments SET lease_epoch=2 WHERE id='assignment'",
            ] {
                let fixture = fixture("edit_file");
                revoke_running(&fixture, acknowledged);
                fixture.store.conn().execute(mutation, []).unwrap();
                let mut store = fixture.store;
                assert!(
                    assignment_for_poll(&mut store, "node").unwrap().is_none(),
                    "acknowledged={acknowledged}, mutation={mutation}"
                );
            }
        }
    }

    #[test]
    fn a_derived_revoked_edit_cannot_fall_back_to_plain_file_work() {
        let fixture = fixture("edit_file");
        revoke_running(&fixture, false);
        let at = crate::now();
        let definition = json!({
            "schema":"loom.document-pipeline.v1",
            "version":1,
            "pipeline_id":"11111111-1111-1111-1111-111111111111",
            "project_id":"project",
            "read":{"stage_id":"source","kind":"read_summary","grant_id":"other-grant","relative_path":"docs/source.txt"},
            "edit":{"stage_id":"derived","kind":"edit_file","grant_id":"grant","relative_path":"docs/result.txt","depends_on":["source"],"transform":"trim"},
        });
        fixture.store.conn()
            .execute(
                "INSERT INTO document_pipeline_runs(id,project_id,name,definition_json,definition_digest,created_at,updated_at) VALUES('pipeline','project','Derived edit',?1,'pipeline-digest',?2,?2)",
                params![definition.to_string(), &at],
            )
            .unwrap();
        fixture.store.conn()
            .execute(
                "INSERT INTO document_pipeline_stages(pipeline_id,stage_id,ticket_id,raw_grant_id,created_at,updated_at) VALUES('pipeline','derived','ticket','grant',?1,?1)",
                [&at],
            )
            .unwrap();
        let mut store = fixture.store;
        let error = assignment_for_poll(&mut store, "node").unwrap_err();
        assert!(
            error.to_string().contains("Source stage is missing"),
            "{error:#}"
        );
    }

    #[tokio::test]
    async fn first_admitted_original_wins_revoke_over_later_unacknowledged_neighbours() {
        const NODE_TOKEN: &str = "revoked-neighbour-node-token";
        let fixture = fixture("edit_file");
        let store = fixture.store;
        store.conn().execute(
            "INSERT INTO nodes(id,installation_id,public_key,token_hash,status,capabilities,workers,inventory,registered_at,last_heartbeat) VALUES('node','installation','fixture-public-key',?1,'online','[]','[{\"worker_id\":\"default\",\"status\":\"online\"}]','{}',?2,?2)",
            params![crate::store::hash(NODE_TOKEN), crate::now()],
        ).unwrap();
        store
            .set_setting(
                "client_token_hash",
                &crate::store::hash("unused-client-token-for-node-only"),
            )
            .unwrap();
        store
            .audit(
                None,
                "controller",
                "fixture.prepared",
                &json!({"scope":"owned unit fixture"}),
            )
            .unwrap();
        let state = Arc::new(crate::api::State {
            store: Arc::new(Mutex::new(store)),
            bootstrap_token: "unused-client-token-for-node-only".into(),
            bootstrap_token_written: false,
            web_dir: None,
            work_changed: Arc::new(tokio::sync::Notify::new()),
        });
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        let server_state = Arc::clone(&state);
        let server = tokio::spawn(async move {
            axum::serve(listener, crate::api::router(server_state))
                .await
                .unwrap();
        });
        let client = reqwest::Client::new();
        let original = {
            let mut store = state.lock().unwrap();
            assignment_for_poll(&mut store, "node").unwrap().unwrap()
        };
        // A single real authenticated ACK is the only admission here. It does
        // not stand in for an Assignment-start event or any work result.
        let ack = client
            .post(format!("http://{address}/api/v1/nodes/acknowledge"))
            .bearer_auth(NODE_TOKEN)
            .json(&json!({
                "protocol":"loom.node.v1", "node_id":"node",
                "installation_id":"installation", "request_id":"original-admission",
                "ticket_id":original["ticket_id"], "assignment_id":original["id"],
                "lease_epoch":original["lease_epoch"], "worker_id":original["worker_id"],
                "accepted":true,
                "reason":"", "cancel_requested":false, "cancellation":false,
            }))
            .send()
            .await
            .unwrap();
        assert_eq!(ack.status(), 200);
        assert_eq!(ack.json::<Value>().await.unwrap()["accepted"], true);

        {
            let store = state.lock().unwrap();
            let original_row = store
                .query(
                    "SELECT created_at FROM assignments WHERE id='assignment'",
                    [],
                )
                .unwrap()[0]["created_at"]
                .as_str()
                .unwrap()
                .to_owned();
            let original_created = chrono::DateTime::parse_from_rfc3339(&original_row).unwrap();
            let original_ack = store.get("assignments", "assignment").unwrap().unwrap()
                ["acknowledged_at"]
                .as_str()
                .unwrap()
                .to_owned();
            assert!(crate::parse_time(&original_ack).is_ok());
            for (index, neighbour) in ["ticket-neighbour-one", "ticket-neighbour-two"]
                .into_iter()
                .enumerate()
            {
                // Make only fixture creation times distinct, exactly as sequential
                // HTTP ticket creation does. No expected ACK/status is manipulated.
                let later =
                    (original_created + chrono::Duration::seconds(index as i64 + 1)).to_rfc3339();
                store.conn().execute(
                    "INSERT INTO tickets(id,project_id,objective,kind,relative_path,content,status,grant_id,grant_digest,node_id,installation_id,worker_id,attempt,created_at,updated_at) SELECT ?1,project_id,objective,kind,relative_path,content,status,grant_id,grant_digest,node_id,installation_id,worker_id,attempt,?2,?2 FROM tickets WHERE id='ticket'",
                    params![neighbour, &later],
                ).unwrap();
                store.conn().execute(
                    "INSERT INTO assignments(id,ticket_id,node_id,worker_id,attempt,lease_id,lease_epoch,lease_expires_at,created_at) SELECT ?1 || '-assignment',id,node_id,worker_id,attempt,?1 || '-lease',attempt,?2,?2 FROM tickets WHERE id=?1",
                    params![neighbour, &later],
                ).unwrap();
            }
            let original_detail = store.detail("ticket").unwrap();
            for table in ["reports", "artifacts", "effects"] {
                assert_eq!(original_detail[table].as_array().unwrap().len(), 0);
            }
        }
        let call_revoke = |request_id: &str| {
            client
                .post(format!("http://{address}/api/v1/grants/grant/revoke"))
                .bearer_auth("unused-client-token-for-node-only")
                .json(&json!({"request_id":request_id}))
        };
        let first = call_revoke("first-revoke").send().await.unwrap();
        assert_eq!(first.status(), 200);
        assert_eq!(first.json::<Value>().await.unwrap()["duplicate"], false);
        let second = call_revoke("duplicate-revoke").send().await.unwrap();
        assert_eq!(second.status(), 200);
        assert_eq!(second.json::<Value>().await.unwrap()["duplicate"], true);
        let current = {
            let store = state.lock().unwrap();
            store.query("SELECT a.id,a.ticket_id,a.acknowledged_at,a.created_at,a.lease_id,a.lease_epoch,t.status,t.cancel_requested,g.version,g.digest,g.revoked_at FROM assignments a JOIN tickets t ON t.id=a.ticket_id JOIN grants g ON g.id=t.grant_id ORDER BY a.rowid", []).unwrap()
        };
        let legacy = {
            let store = state.lock().unwrap();
            let query = format!("{ELIGIBLE_ASSIGNMENTS} {ORIGINAL_STOP_SUFFIX}");
            let candidate = store.query(&query, ["node"]).unwrap();
            assert_eq!(candidate.len(), 1);
            assert_eq!(
                candidate[0]["assignment_id"],
                "ticket-neighbour-two-assignment"
            );
            // A proposal-only ORDER BY control, deliberately not applied here.
            let proposed = query.replace(
                "ORDER BY assignment_created_at DESC LIMIT 1",
                "ORDER BY cancel_requested=1 DESC, acknowledged_at IS NULL, assignment_created_at DESC LIMIT 1",
            );
            (
                candidate[0]["assignment_id"].clone(),
                store.query(&proposed, ["node"]).unwrap()[0]["assignment_id"].clone(),
            )
        };
        eprintln!(
            "STOP_SELECTION_CONTROL original={} proposed={}",
            legacy.0, legacy.1
        );
        let call_poll = || {
            client.post(format!("http://{address}/api/v1/nodes/assignments/poll"))
                .bearer_auth(NODE_TOKEN)
                .json(&json!({"protocol":"loom.node.v1", "node_id":"node", "installation_id":"installation", "request_id":crate::id("poll"), "last_assignment_id":"assignment", "wait_seconds":0}))
        };
        let response = call_poll().send().await.unwrap();
        assert_eq!(response.status(), 200);
        let candidate = response.json::<Value>().await.unwrap()["assignment"].clone();
        eprintln!(
            "REVOKE_ORIGINAL expected={} actual={} legacy={} proposed={} all_rows={}",
            original["id"],
            candidate["id"],
            legacy.0,
            legacy.1,
            Value::Array(current.clone())
        );
        assert_eq!(legacy.1, "assignment");
        assert_eq!(candidate["id"], original["id"],
            "only the original admitted Assignment is eligible; later unacknowledged siblings are not");
        assert_eq!(candidate["ticket_id"], original["ticket_id"]);
        assert_eq!(candidate["lease_id"], original["lease_id"]);
        assert_eq!(candidate["lease_epoch"], original["lease_epoch"]);
        assert_eq!(candidate["grant_digest"], original["grant_digest"]);
        assert_eq!(candidate["purpose"], "reconcile");
        assert_eq!(candidate["grant_version"], 1);
        assert_eq!(candidate["grant"]["version"], 2);
        assert!(candidate["grant"]["revoked_at"].is_string());
        for _ in 0..2 {
            let response = call_poll().send().await.unwrap();
            assert_eq!(response.status(), 200);
            assert_eq!(
                response.json::<Value>().await.unwrap()["assignment"],
                candidate
            );
        }
        {
            let store = state.lock().unwrap();
            for neighbour in ["ticket-neighbour-one", "ticket-neighbour-two"] {
                let sibling = store
                    .get("assignments", &format!("{neighbour}-assignment"))
                    .unwrap()
                    .unwrap();
                assert!(sibling["acknowledged_at"].is_null());
                assert!(sibling["last_report_at"].is_null());
                assert_eq!(store.detail(neighbour).unwrap()["status"], "reconciling");
            }
            for table in ["reports", "artifacts", "effects"] {
                assert!(store
                    .query(&format!("SELECT * FROM {table}"), [])
                    .unwrap()
                    .is_empty());
            }
            assert_eq!(
                store
                    .query(
                        "SELECT COUNT(*) AS n FROM audits WHERE action='assignment.acknowledged'",
                        []
                    )
                    .unwrap(),
                [json!({"n":1})]
            );
            assert_eq!(
                store
                    .query(
                        "SELECT COUNT(*) AS n FROM audits WHERE action='grant.revoked'",
                        []
                    )
                    .unwrap(),
                [json!({"n":1})]
            );
            assert!(store.verify_audit().unwrap());
        }
        server.abort();
        let _ = server.await;
    }

    #[test]
    fn a_changed_physical_binding_cannot_become_a_revocation_snapshot() {
        for mutation in [
            "UPDATE project_bindings SET revoked_at='2026-01-01T00:00:00Z' WHERE id='binding'",
            "UPDATE project_bindings SET root_scope='' WHERE id='binding'",
            "UPDATE project_bindings SET root_scope='/' WHERE id='binding'",
            "UPDATE project_bindings SET root_scope='relative-root' WHERE id='binding'",
            "UPDATE project_bindings SET node_id='other' WHERE id='binding'",
            "UPDATE project_bindings SET installation_id='other' WHERE id='binding'",
            "UPDATE project_bindings SET worker_id='other' WHERE id='binding'",
            "UPDATE grants SET project_binding_id='other' WHERE id='grant'",
            "UPDATE grants SET project_binding_id=NULL WHERE id='grant'",
        ] {
            let fixture = fixture("edit_file");
            revoke_running(&fixture, false);
            fixture.store.conn().execute(mutation, []).unwrap();
            let mut store = fixture.store;
            assert!(
                assignment_for_poll(&mut store, "node").is_err(),
                "mutation={mutation} must fail closed rather than expose a different scope"
            );
        }
    }

    fn acp_routing_fixture() -> Fixture {
        let directory = tempfile::tempdir().unwrap();
        let store = Store::open(directory.path()).unwrap();
        let at = crate::now();
        store.conn().execute_batch("INSERT INTO projects(id,name,root,mode,version,created_at,inventory) VALUES('project','ACP routing fixture','/owned/priority','read_write',1,'2026-01-01T00:00:00Z','{}'); INSERT INTO project_bindings(id,project_id,node_id,installation_id,worker_id,root_scope,binding_digest,approved_at) VALUES('binding','project','node','installation','default','/owned/priority','binding-digest','2026-01-01T00:00:00Z'); INSERT INTO grants(id,project_id,node_id,worker_id,installation_id,operations,version,digest,created_at,project_binding_id) VALUES('grant','project','node','default','installation','[\"read\"]',1,'grant-digest','2026-01-01T00:00:00Z','binding');").unwrap();
        store.conn().execute("INSERT INTO nodes(id,installation_id,public_key,token_hash,status,capabilities,workers,inventory,registered_at,last_heartbeat) VALUES('node','installation','public','token','online','[\"read_summary\"]','[]','{}',?1,?1)", [&at]).unwrap();
        let fixture = Fixture {
            _directory: directory,
            store,
        };
        // One Host Node with two Workers: default deterministic + acp-dsh.
        fixture
            .store
            .conn()
            .execute(
                "UPDATE nodes SET capabilities=?1, workers=?2, last_heartbeat=?3 WHERE id='node' AND installation_id='installation'",
                params![
                    json!([
                        {"ticket_kind":"read_summary"},
                        {"ticket_kind":"edit_file"},
                        {"ticket_kind":"acp_agent_turn"},
                        {"ticket_kind":"acp_agent_edit"}
                    ]).to_string(),
                    json!([
                        {"worker_id":"default","harness_kind":"bare-rust-deterministic","status":"online","capabilities":["read_summary","edit_file"]},
                        {"worker_id":"acp-dsh","harness_kind":"acp:dsh","status":"online","capabilities":["acp_agent_turn","acp_agent_edit"],"supported_effects":["acp.write","file.write"]}
                    ]).to_string(),
                    at,
                ],
            )
            .unwrap();
        fixture.store.conn().execute(
            "INSERT INTO project_bindings(id,project_id,node_id,installation_id,worker_id,root_scope,binding_digest,approved_at) VALUES('binding-acp','project','node','installation','acp-dsh','/owned/priority','binding-digest-acp','2026-01-01T00:00:00Z')",
            [],
        ).unwrap();
        fixture.store.conn().execute(
            "INSERT INTO grants(id,project_id,node_id,worker_id,installation_id,operations,version,digest,created_at,project_binding_id) VALUES('grant-acp','project','node','acp-dsh','installation','[\"read\",\"write\"]',1,'grant-digest-acp','2026-01-01T00:00:00Z','binding-acp')",
            [],
        ).unwrap();
        fixture
    }

    #[test]
    fn multi_worker_node_routes_acp_turn_and_edit_to_the_exact_enabled_worker_id() {
        let mut fixture = acp_routing_fixture();
        let grant = fixture.store.get("grants", "grant-acp").unwrap().unwrap();
        // Exact worker selection resolves to the ACP worker, never default.
        let selected = matching_physical_node(&fixture.store, "acp_agent_turn", Some("node"), &grant, "acp-dsh")
            .unwrap()
            .expect("the exact ACP worker must match");
        assert_eq!(selected["id"], "node");
        assert!(matching_physical_node(&fixture.store, "acp_agent_turn", Some("node"), &grant, "default")
            .unwrap()
            .is_none(),
            "capability declared only by acp-dsh must not match the default worker");
        let ticket = create_ticket_for_dispatch(
            &mut fixture.store,
            "project",
            "acp_agent_turn",
            "Inspect the repository",
            "not-a-file-operation",
            "grant-acp",
            "node",
            "acp-dsh",
            None,
        )
        .unwrap();
        assert_eq!(ticket["kind"], "acp_agent_turn");
        assert_eq!(ticket["worker_id"], "acp-dsh");
        assert_eq!(ticket["node_id"], "node");
        assert_eq!(ticket["installation_id"], "installation");

        let edit_ticket = create_ticket_for_dispatch(
            &mut fixture.store,
            "project",
            "acp_agent_edit",
            "Implement the change",
            "not-a-file-operation",
            "grant-acp",
            "node",
            "acp-dsh",
            None,
        )
        .unwrap();
        assert_eq!(edit_ticket["kind"], "acp_agent_edit");
        assert_eq!(edit_ticket["worker_id"], "acp-dsh");
        // The poll Assignment carries the exact worker_id and mark the ACP edit as write.
        let polled = assignment_for_poll(&mut fixture.store, "node")
            .unwrap()
            .expect("poll returns one launched assignment");
        assert_eq!(polled["worker_id"], "acp-dsh");
        assert!(matches!(
            polled["kind"].as_str(),
            Some("acp_agent_turn" | "acp_agent_edit")
        ));
        assert!(polled["operation"]["write"].is_boolean());
    }
}