use crate::api::*;
use axum::extract::State as AppState;
use axum::http::{HeaderMap, StatusCode};
use axum::Json;
use rusqlite::{params, OptionalExtension};
use serde_json::{json, Value};

/// Projects registered from this exact installation's discovered workspaces,
/// keyed as declared roots only while the node reports the directory as ok.
fn discovered_adopted_roots(
    store: &crate::store::Store,
    node_id: &str,
    installation_id: &str,
    discovered: &Value,
) -> ApiResult<Value> {
    let Ok(workspaces) = serde_json::from_value::<Vec<crate::inventory::DiscoveredWorkspaceView>>(
        discovered.clone(),
    ) else {
        return Ok(json!({}));
    };
    let projects = store.query(
        "SELECT id,root,origin_node_id,origin_installation_id FROM projects WHERE origin_node_id=?1 AND COALESCE(origin_installation_id,'')=?2 ORDER BY id",
        rusqlite::params![node_id, installation_id],
    )?;
    let mut roots = serde_json::Map::new();
    for project in projects {
        let Some(project_id) = project["id"].as_str() else { continue };
        let Some(root) = project["root"].as_str() else { continue };
        let ok = workspaces.iter().any(|workspace| {
            workspace.status == loom_protocol::DiscoveredWorkspaceStatus::Ok
                && workspace.canonical_path == root
        });
        if ok {
            roots.insert(project_id.to_owned(), Value::String(root.to_owned()));
        }
    }
    Ok(Value::Object(roots))
}

pub(crate) async fn nodes(AppState(state): AppState<Arc<State>>) -> ApiResult<Json<Value>> {
    let mut nodes = {
        let store = state.lock()?;
        let mut records = store.list("nodes")?;
        for n in &mut records {
            let project_roots = n["inventory"]["project_roots"].clone();
            let identity = crate::inventory::InstallationIdentity {
                node_id: n["id"].as_str().unwrap_or_default().to_owned(),
                installation_id: n["installation_id"].as_str().unwrap_or_default().to_owned(),
            };
            let view = crate::inventory::trusted_node_view(
                &store,
                &identity,
                Some(n),
                chrono::Utc::now(),
            )?;
            let discovered = serde_json::to_value(&view.discovered_workspaces)
                .map_err(|_| {
                    ApiError::new(
                        StatusCode::INTERNAL_SERVER_ERROR,
                        "inventory_encoding",
                        "Cannot encode node inventory",
                    )
                })?;
            n["inventory"] = serde_json::to_value(view).map_err(|_| {
                ApiError::new(
                    StatusCode::INTERNAL_SERVER_ERROR,
                    "inventory_encoding",
                    "Cannot encode node inventory",
                )
            })?;
            n["inventory"]["project_roots"] = project_roots;
            // Projects adopted from this installation's discovered workspaces:
            // expose their reviewed canonical path through the same declared
            // root projection, but only while the node still reports status ok.
            let adopted_roots = discovered_adopted_roots(
                &store,
                &identity.node_id,
                &identity.installation_id,
                &discovered,
            )?;
            if let Value::Object(map) = adopted_roots {
                if n["inventory"]["project_roots"].is_object() {
                    if let Some(existing) = n["inventory"]["project_roots"].as_object_mut() {
                        for (project, root) in map {
                            existing.entry(project).or_insert(root);
                        }
                    }
                } else {
                    n["inventory"]["project_roots"] = Value::Object(map);
                }
            }
        }
        records
    };
    for n in &mut nodes {
        let declared_roots = n["inventory"]["project_roots"].clone();
        let last = n["last_heartbeat"]
            .as_str()
            .and_then(|s| parse_time(s).ok());
        let online = n["revoked_at"].is_null()
            && n["status"] != "offline"
            && last.is_some_and(|at| chrono::Utc::now() - at < chrono::Duration::seconds(60));
        n["online"] = json!(online);
        n["freshness"] = if online {
            json!("fresh")
        } else {
            json!("stale_offline")
        };
        n["source"] = json!("host_heartbeat");
        if declared_roots.is_object() || n["inventory"]["discovered_workspaces"]
            .as_array()
            .is_some_and(|workspaces| !workspaces.is_empty())
        {
            let canonical_roots: std::collections::BTreeMap<String, String> = declared_roots
                .as_object()
                .into_iter()
                .flatten()
                .filter_map(|(project, root)| Some((project.clone(), root.as_str()?.to_owned())))
                .collect();
            n["inventory"]["project_roots"] = declared_roots;
            // Project creation stores the canonical directory; Host inventory
            // intentionally preserves its exact original declaration. Publish
            // both existing declarations and their independently inspected
            // canonical forms without discarding binding identity or creating a Grant.
            let mut inspected_roots: serde_json::Map<String, Value> = canonical_roots
                .into_iter()
                .map(|(project, root)| match std::fs::canonicalize(root) {
                    Ok(path) if path.is_dir() => {
                        (project, Value::String(path.to_string_lossy().to_string()))
                    }
                    _ => (project, Value::Null),
                })
                .collect();
            if let Some(declared_roots) = n["inventory"]["project_roots"].as_object() {
                for (project, root) in declared_roots {
                    if inspected_roots.contains_key(project) {
                        continue;
                    }
                    let Some(root) = root.as_str() else { continue };
                    let entry = match std::fs::canonicalize(root) {
                        Ok(path) if path.is_dir() => {
                            Value::String(path.to_string_lossy().to_string())
                        }
                        _ => Value::Null,
                    };
                    inspected_roots.insert(project.clone(), entry);
                }
            }
            n["inventory"]["canonical_project_roots"] = Value::Object(inspected_roots);
        }
        if let Value::Array(ref mut workers) = n["workers"] {
            for worker in workers.iter_mut() {
                if let Value::Object(ref mut map) = worker {
                    map.retain(|key, _| {
                        [
                            "id",
                            "worker_id",
                            "profile_id",
                            "harness_kind",
                            "status",
                            "capabilities",
                            "supported_effects",
                        ]
                        .contains(&key.as_str())
                    });
                }
            }
        }
    }
    Ok(Json(json!({"nodes":nodes})))
}
pub(crate) async fn revoke_node(
    AppState(state): AppState<Arc<State>>,
    axum::extract::Path(node): axum::extract::Path<String>,
    body: axum::body::Bytes,
) -> ApiResult<Json<Value>> {
    let body: Value = if body.is_empty() {
        json!({})
    } else {
        serde_json::from_slice(&body)
            .map_err(|_| ApiError::bad("Revocation body must be a JSON object"))?
    };
    let selection = body
        .as_object()
        .ok_or_else(|| ApiError::bad("Revocation body must be a JSON object"))?;
    if selection
        .keys()
        .any(|key| !matches!(key.as_str(), "installation_id" | "revoke_all"))
    {
        return Err(ApiError::bad(
            "Revocation accepts only installation_id and revoke_all",
        ));
    }
    let installation = match body.get("installation_id") {
        None => None,
        Some(Value::String(value)) if !value.trim().is_empty() && value.len() <= 160 => {
            Some(value.clone())
        }
        _ => {
            return Err(ApiError::bad(
                "installation_id must be a bounded, nonempty string",
            ))
        }
    };
    let all = match body.get("revoke_all") {
        None | Some(Value::Bool(false)) => false,
        Some(Value::Bool(true)) => true,
        _ => {
            return Err(ApiError::bad(
                "revoke_all must be a boolean true when explicitly requested",
            ))
        }
    };
    if installation.is_some() && all {
        return Err(ApiError::bad(
            "Select either exact installation_id or explicit revoke_all",
        ));
    }
    let mut store = state.lock()?;
    let records = store.query(
        "SELECT id,installation_id,status,revoked_at FROM nodes WHERE id=?1",
        [&node],
    )?;
    if records.is_empty() {
        return Err(ApiError::missing("Node not found"));
    }
    if let Some(installation) = &installation {
        if !records
            .iter()
            .any(|row| row["installation_id"] == *installation)
        {
            return Err(ApiError::missing("Installation not found"));
        }
    }
    for current in &records {
        if (current["status"] == "revoked" && !current["revoked_at"].is_string())
            || (!current["revoked_at"].is_null()
                && (!current["revoked_at"].is_string() || current["status"] != "revoked"))
        {
            return Err(ApiError::conflict(
                "revocation_state_inconsistent",
                "Node revocation timestamp/state is inconsistent with its durable record",
            ));
        }
    }
    if let Some(current) = installation
        .as_ref()
        .and_then(|id| records.iter().find(|row| row["installation_id"] == *id))
        .filter(|row| row["revoked_at"].is_string())
    {
        // Replaying one exact revocation is independent of whether another
        // installation under the same public Node ID remains active.
        return Ok(Json(json!({
            "revoked":true,"duplicate":true,"node_id":node,
            "installation_id":current["installation_id"],
            "revoked_at":current["revoked_at"],
            "task_outcome":"Unknown active effects enter reconciliation"
        })));
    }
    let active: Vec<&Value> = records
        .iter()
        .filter(|row| row["revoked_at"].is_null())
        .collect();
    if active.is_empty() {
        let current = installation
            .as_ref()
            .and_then(|id| records.iter().find(|row| row["installation_id"] == *id))
            .or_else(|| (records.len() == 1).then(|| &records[0]));
        return Ok(Json(json!({
            "revoked":true,"duplicate":true,"node_id":node,
            "installation_id":installation,
            "revoked_at":current.and_then(|row| row["revoked_at"].as_str()),
            "duplicates":records, "task_outcome":"Unknown active effects enter reconciliation"
        })));
    }
    if active.len() > 1 && installation.is_none() && !all {
        return Err(ApiError::conflict(
            "exact_installation_required",
            "This Node has multiple active installations; select installation_id or explicitly set revoke_all:true",
        ));
    }
    let targets: Vec<&Value> = if all {
        active
    } else if let Some(installation) = &installation {
        active
            .into_iter()
            .filter(|row| row["installation_id"] == *installation)
            .collect()
    } else {
        active
    };
    let revoked_at = now();
    let tx = store
        .conn_mut()
        .transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
    for target in &targets {
        let installation_id = target["installation_id"].as_str().ok_or_else(|| {
            ApiError::conflict(
                "revocation_state_inconsistent",
                "Installation identity is missing",
            )
        })?;
        let changed = tx.execute(
            "UPDATE nodes SET revoked_at=?1,status='revoked' WHERE id=?2 AND installation_id=?3 AND revoked_at IS NULL AND status<>'revoked'",
            params![revoked_at, node, installation_id],
        )?;
        if changed != 1 {
            return Err(ApiError::conflict(
                "revocation_state_changed",
                "The exact installation changed before it could be revoked",
            ));
        }
        tx.execute(
            "UPDATE assignments SET lease_expires_at=?1 WHERE ticket_id IN(SELECT id FROM tickets WHERE node_id=?2 AND installation_id=?3)",
            params![revoked_at, node, installation_id],
        )?;
        store::audit_tx(
            &tx,
            None,
            "client",
            "node.revoked",
            &json!({"node_id":node,"installation_id":installation_id}),
        )?;
    }
    tx.commit()?;
    let installations: Vec<&str> = targets
        .iter()
        .filter_map(|row| row["installation_id"].as_str())
        .collect();
    state.work_changed.notify_waiters();
    state.work_changed.notify_one();
    Ok(Json(json!({
        "revoked":true,"duplicate":false,"node_id":node,
        "installation_id":targets.first().filter(|_| targets.len() == 1).and_then(|row| row["installation_id"].as_str()),
        "revoked_at":revoked_at,"revoked_installations":installations,
        "task_outcome":"Unknown active effects enter reconciliation"
    })))
}
#[derive(serde::Deserialize)]
pub(crate) struct InventorySelector {
    installation_id: Option<String>,
}
pub(crate) async fn node_inventory(
    AppState(state): AppState<Arc<State>>,
    axum::extract::Path(raw_id): axum::extract::Path<String>,
    axum::extract::Query(selector): axum::extract::Query<InventorySelector>,
) -> ApiResult<Json<Value>> {
    let store = state.lock()?;
    let mut candidates = store.query("SELECT id,installation_id,status,capabilities,workers,inventory,last_heartbeat,revoked_at FROM nodes WHERE id=?1", [&raw_id])?;
    if let Some(installation_id) = selector
        .installation_id
        .as_ref()
        .filter(|value| !value.is_empty())
    {
        candidates
            .retain(|node| node["installation_id"].as_str() == Some(installation_id.as_str()));
    }
    if candidates.len() > 1 {
        return Err(ApiError::conflict(
            "exact_installation_required",
            "Select one exact installation instead of mixing worker/profile inventories",
        ));
    }
    let record = candidates.first();
    let installation_id = record
        .map(|row| {
            row["installation_id"]
                .as_str()
                .unwrap_or_default()
                .to_owned()
        })
        .or(selector.installation_id)
        .unwrap_or_default();
    let identity = crate::inventory::InstallationIdentity {
        node_id: raw_id,
        installation_id,
    };
    let view = crate::inventory::trusted_node_view(&store, &identity, record, chrono::Utc::now())?;
    Ok(Json(serde_json::to_value(view).map_err(|_| {
        ApiError::new(
            StatusCode::INTERNAL_SERVER_ERROR,
            "inventory_encoding",
            "Cannot encode resource inventory",
        )
    })?))
}
pub(crate) fn validate_heartbeat_workers(body: &Value) -> ApiResult<()> {
    let Some(workers) = body["workers"].as_array() else {
        return Err(ApiError::bad("Heartbeat workers must be an array"));
    };
    let mut identities = std::collections::BTreeSet::new();
    for worker in workers {
        let Some(_) = worker.as_object() else {
            return Err(ApiError::bad("Heartbeat workers must contain objects"));
        };
        if matches!(
            (
                worker.get("worker_id").and_then(Value::as_str),
                worker.get("id").and_then(Value::as_str),
            ),
            (Some(explicit), Some(alias)) if explicit != alias
        ) {
            return Err(ApiError::bad(
                "Worker id and worker_id must agree when both are present",
            ));
        }
        let Some(id) = worker
            .get("worker_id")
            .or_else(|| worker.get("id"))
            .and_then(Value::as_str)
            .filter(|id| {
                !id.trim().is_empty() && id.len() <= 160 && !id.chars().any(char::is_control)
            })
        else {
            return Err(ApiError::bad(
                "Heartbeat worker_id must be a nonempty bounded string",
            ));
        };
        if !identities.insert(id) {
            return Err(ApiError::bad(
                "Heartbeat workers must not duplicate a worker identity",
            ));
        }
    }
    Ok(())
}

pub(crate) async fn heartbeat(
    AppState(state): AppState<Arc<State>>,
    headers: HeaderMap,
    Json(body): Json<Value>,
) -> ApiResult<Json<Value>> {
    let (node, installation) = node(&state, &headers, &body)?;
    let status = match body.get("status") {
        None => "online",
        Some(Value::String(value))
            if matches!(value.as_str(), "online" | "busy" | "degraded" | "offline") =>
        {
            value.as_str()
        }
        Some(_) => {
            return Err(ApiError::bad(
                "Heartbeat status must be the string online, busy, degraded, or offline",
            ))
        }
    };
    validate_heartbeat_workers(&body)?;
    let capacity = json!(body["capabilities"]);
    let workers = json!(body["workers"]);
    let inventory = body["inventory"].to_string();
    let store = state.lock()?;
    // A token authenticates an exact Node/Installation, not every row sharing
    // its Node ID. Never let another installation's heartbeat replace the
    // inventory, workers, status or liveness that belongs to this one.
    let changed = store.conn().execute("UPDATE nodes SET last_heartbeat=?1,status=?2,inventory=?3,capabilities=?4,workers=?5 WHERE id=?6 AND installation_id=?7 AND revoked_at IS NULL",params![now(),status,inventory,capacity.to_string(),workers.to_string(),node,installation])?;
    if changed != 1 {
        return Err(ApiError::denied(
            "heartbeat_inactive",
            "Heartbeat must belong to an exact active Node installation",
        ));
    }
    Ok(Json(
        json!({"accepted":true,"observed_at":now(),"inventory":"stale_if_heartbeats_exceed_policy"}),
    ))
}
pub(crate) async fn poll(
    AppState(state): AppState<Arc<State>>,
    headers: HeaderMap,
    Json(body): Json<Value>,
) -> ApiResult<Json<Value>> {
    let (node, _) = node(&state, &headers, &body)?;
    let wait = body["wait_seconds"].as_u64().unwrap_or(0).min(20);
    let deadline = tokio::time::Instant::now() + std::time::Duration::from_secs(wait);
    loop {
        if wait > 0 && tokio::time::Instant::now() >= deadline {
            break;
        }
        // Register before the synchronized Store check. A notification committed
        // just after that check releases the lock must still reach this waiter.
        let mut notified = std::pin::pin!(state.work_changed.notified());
        notified.as_mut().enable();
        let value = {
            let mut store = state.lock()?;
            let value = crate::maintenance::assignment_for_poll(&mut store, &node)?;
            if let Some(mut assignment) = value {
                let ticket = assignment["ticket_id"]
                    .as_str()
                    .unwrap_or_default()
                    .to_owned();
                let refreshed = store.refresh_budget_status(&ticket)?;
                if refreshed.status_changed {
                    let snapshot = store.budget_snapshot(&ticket)?;
                    return Ok(Json(json!({
                        "assignment":null,"budget_exceeded":snapshot,"reason":refreshed.reason
                    })));
                }
                let current = store
                    .get("tickets", &ticket)?
                    .ok_or_else(|| ApiError::missing("Ticket not found"))?;
                assignment["budget_policy"] = current["budget"].clone();
                assignment["usage"] = current["usage"].clone();
                assignment["budget_version"] = current["version"].clone();
                return Ok(Json(json!({"assignment":assignment})));
            }
            value
        };
        if value.is_some() {
            unreachable!("assignment responses return after the central budget gate")
        }
        if wait == 0 {
            break;
        }
        tokio::select! {
            _ = &mut notified => {},
            _ = tokio::time::sleep_until(deadline) => break,
        }
    }
    Ok(Json(json!({"assignment":null})))
}
pub(crate) async fn credential_authorize(
    AppState(state): AppState<Arc<State>>,
    headers: HeaderMap,
    Json(body): Json<Value>,
) -> ApiResult<Json<Value>> {
    let (node, installation) = node(&state, &headers, &body)?;
    let store = state.lock()?;
    let (ticket, _, _) = valid_lease(&store, &body, &node, false)?;
    let record = store
        .get("tickets", &ticket)?
        .ok_or_else(|| ApiError::missing("Credential task Ticket not found"))?;
    if record["kind"] != "credential_ref" || record["installation_id"] != installation {
        return Err(ApiError::denied(
            "credential_scope",
            "Credential authorization belongs to the enrolled Installation",
        ));
    }
    let rows = store.query(
        "SELECT * FROM assignments WHERE id=?1 AND ticket_id=?2 AND node_id=?3",
        params![
            body["assignment_id"].as_str().unwrap_or_default(),
            ticket,
            node
        ],
    )?;
    if rows.len() != 1 {
        return Err(ApiError::denied(
            "assignment_owner",
            "Credential authorization requires one current Assignment",
        ));
    }
    let assignment = rows.into_iter().next().unwrap();
    let authority = crate::credential_ref::authority(&store, &ticket, &assignment)?;
    let response = json!({"authorization":authority});
    store.audit(
        Some(&ticket),
        "node",
        "credential.authorization_checked",
        &json!({
            "assignment_id":body["assignment_id"], "action":authority["action"],
            "grant_version":authority["grant"]["version"], "always_short_lived":true
        }),
    )?;
    Ok(Json(response))
}

/// Only the durable Assignment admission pair opens the ordinary-outcome path.
/// A false result is either a not-yet-admitted pair or inconsistent history;
/// callers choose the appropriate existing error for their protocol operation.
pub(crate) fn assignment_admission(
    store: &store::Store,
    ticket: &str,
    assignment: &str,
) -> ApiResult<(bool, Option<String>, bool)> {
    let owned = store.query(
        "SELECT acknowledged_at FROM assignments WHERE id=?1 AND ticket_id=?2",
        params![assignment, ticket],
    )?;
    if owned.len() != 1 {
        return Ok((false, None, false));
    }
    let matching_audits = store
        .audits(Some(ticket))?
        .into_iter()
        .filter(|entry| {
            entry["actor"] == "node"
                && entry["action"] == "assignment.acknowledged"
                && entry["evidence"]
                    .as_str()
                    .and_then(|raw| serde_json::from_str::<Value>(raw).ok())
                    .is_some_and(|envelope| {
                        envelope["evidence"]["assignment_id"].as_str() == Some(assignment)
                            && envelope["evidence"]["delivered_is_not_read"] == true
                    })
        })
        .count();
    let timestamp = owned[0]["acknowledged_at"]
        .as_str()
        .filter(|value| parse_time(value).is_ok())
        .map(str::to_owned);
    match (
        owned[0]["acknowledged_at"].is_null(),
        timestamp,
        matching_audits,
    ) {
        (true, None, 0) => Ok((false, None, false)),
        (false, Some(original), 1) => Ok((true, Some(original), false)),
        _ => Ok((false, None, true)),
    }
}

pub(crate) fn inconsistent_acknowledgement() -> ApiError {
    ApiError::conflict(
        "acknowledgement_inconsistent",
        "A first acknowledgement needs neither timestamp nor audit; a replay needs one valid original timestamp and exactly one matching audit",
    )
}

pub(crate) fn require_assignment_admission(
    store: &store::Store,
    ticket: &str,
    assignment: &str,
) -> ApiResult<()> {
    let (admitted, _, inconsistent) = assignment_admission(store, ticket, assignment)?;
    if admitted {
        return Ok(());
    }
    if inconsistent {
        return Err(inconsistent_acknowledgement());
    }
    Err(ApiError::conflict(
        "assignment_unadmitted",
        "A new ordinary Artifact or Report requires the Assignment's prior Node acknowledgement timestamp and exact matching audit",
    ))
}

pub(crate) async fn acknowledge(
    AppState(state): AppState<Arc<State>>,
    headers: HeaderMap,
    body: Json<Value>,
) -> ApiResult<Json<Value>> {
    let (node, _) = node(&state, &headers, &body)?;
    let store = state.lock()?;
    let (ticket, assignment, _) = valid_lease(
        &store,
        &body,
        &node,
        body["cancel_requested"].as_bool().unwrap_or(false),
    )?;
    // Ordinary retransmission may reread the existing admission. Direct stop
    // acknowledgements remain a distinct transport with their own decisions;
    // terminal completion replay is handled by the coordinator without this ACK.
    if !body["cancel_requested"].as_bool().unwrap_or(false) {
        let (admitted, acknowledged_at, inconsistent) =
            assignment_admission(&store, &ticket, &assignment)?;
        if admitted {
            return Ok(Json(json!({
                "accepted":true,
                "acknowledged_at":acknowledged_at,
                "duplicate":true,
                "delivered_is_not_read":true,
                "report_or_execution_completed":false
            })));
        }
        if inconsistent {
            return Err(inconsistent_acknowledgement());
        }
        // Initial NULL with no exact matching audit is the sole first-write state.
    }
    let mut store = store;
    let acknowledged_at = now();
    let tx = store.conn_mut().transaction()?;
    let result = (|| -> rusqlite::Result<()> {
        tx.execute(
            "UPDATE assignments SET acknowledged_at=?1 WHERE id=?2 AND ticket_id=?3 AND node_id=?4",
            params![acknowledged_at, assignment, ticket, node],
        )?;
        store::audit_tx(
            &tx,
            Some(&ticket),
            "node",
            "assignment.acknowledged",
            &json!({"assignment_id":assignment,"delivered_is_not_read":true}),
        )
        .map_err(|error| {
            rusqlite::Error::ToSqlConversionFailure(Box::new(std::io::Error::other(
                error.to_string(),
            )))
        })?;
        Ok(())
    })();
    result?;
    tx.commit()?;
    Ok(Json(
        json!({"accepted":true,"acknowledged_at":acknowledged_at}),
    ))
}
pub(crate) fn event_idempotency_conflict() -> ApiError {
    ApiError::conflict(
        "idempotency_conflict",
        "The same Node event Request ID cannot carry different immutable event data",
    )
}

pub(crate) fn corrupt_event_receipt() -> ApiError {
    ApiError::new(
        StatusCode::INTERNAL_SERVER_ERROR,
        "receipt_corrupt",
        "Persisted Node event receipt or its message is not readable",
    )
}

pub(crate) fn event_message_matches(
    row: &Value,
    expected: &Value,
    ticket: &str,
    content: &str,
) -> bool {
    row["ticket_id"] == ticket
        && row["sender"] == expected["sender"]
        && row["recipient"] == "concierge"
        && row["kind"] == expected["kind"]
        && row["content"] == content
        && row["visibility"] == "summary"
        && row["session_ref"]
            .as_str()
            .and_then(|stored| serde_json::from_str::<Value>(stored).ok())
            .is_some_and(|stored| stored == expected["session_ref"])
}

pub(crate) fn event_receipt(
    tx: &rusqlite::Transaction<'_>,
    node: &str,
    request_id: &str,
) -> ApiResult<Option<Value>> {
    tx.query_row(
        "SELECT payload_digest,response FROM requests WHERE node_id=?1 AND route='events' AND request_id=?2",
        params![node, request_id],
        store::row_value,
    )
    .optional()
    .map_err(ApiError::from)
}

pub(crate) fn event_message(
    tx: &rusqlite::Transaction<'_>,
    message_id: &str,
    request_id: &str,
) -> ApiResult<Option<Value>> {
    tx.query_row(
        "SELECT id,ticket_id,sender,recipient,kind,content,session_ref,visibility,created_at,request_id
         FROM messages WHERE id=?1 AND request_id=?2 AND source_event_id IS NULL",
        params![message_id, request_id],
        store::row_value,
    )
    .optional()
    .map_err(ApiError::from)
}

pub(crate) fn legacy_event_messages(
    tx: &rusqlite::Transaction<'_>,
    ticket: &str,
    request_id: &str,
) -> ApiResult<Vec<Value>> {
    let mut statement = tx.prepare(
        "SELECT id,ticket_id,sender,recipient,kind,content,session_ref,visibility,created_at,request_id
         FROM messages WHERE ticket_id=?1 AND request_id=?2 AND source_event_id IS NULL
         ORDER BY created_at,id",
    )?;
    let rows = statement
        .query_map(params![ticket, request_id], store::row_value)?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    Ok(rows)
}

pub(crate) async fn event(
    AppState(state): AppState<Arc<State>>,
    headers: HeaderMap,
    Json(body): Json<Value>,
) -> ApiResult<Json<Value>> {
    let (node, _) = node(&state, &headers, &body)?;
    let request_id = required(&body, "request_id", 160)?.to_owned();
    let ticket = required(&body, "ticket_id", 160)?.to_owned();
    let assignment = required(&body, "assignment_id", 160)?;
    let usage = budget_usage_delta(&body)?;
    let content = body["activity"]
        .as_str()
        .or_else(|| body["content"].as_str())
        .filter(|x| x.len() <= 8000 && !x.is_empty())
        .ok_or_else(|| ApiError::bad("A bounded visible event summary is required"))?
        .to_owned();
    let sender = body["sender"].as_str().unwrap_or("worker").to_owned();
    let kind = body["kind"].as_str().unwrap_or("activity").to_owned();
    let mut logical_body = body.clone();
    logical_body
        .as_object_mut()
        .expect("the event is a JSON object after required field validation")
        .remove("request_id");
    let payload_digest = store::hash(
        &loom_protocol::canonical::json(&json!({"logical_fields":logical_body}))
            .map_err(|_| ApiError::bad("Node event body cannot be canonically encoded"))?,
    );
    let mut store = state.lock()?;
    // A receipt does not relax current admission; exact replay reads the retained
    // response only after the same current Lease and Assignment checks as a new event.
    valid_lease(&store, &body, &node, body["kind"] != "session_link")?;
    // Existing receipts and legacy rows compare only their complete historical
    // Session reference. Current parent/source validation belongs to insertion,
    // never to replay of an already immutable accepted event.
    let mut expected = json!({
        "sender":sender, "kind":kind,
        "session_ref":body.get("session_ref").cloned().unwrap_or_else(|| json!({"assignment_id":&assignment})),
    });
    let tx = store
        .conn_mut()
        .transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
    if let Some(receipt) = event_receipt(&tx, &node, &request_id)? {
        // Parsing is mandatory before any new-insert path. A damaged response
        // must never be mistaken for absence of an already admitted event.
        let mut response: Value = serde_json::from_str(
            receipt["response"]
                .as_str()
                .ok_or_else(corrupt_event_receipt)?,
        )
        .map_err(|_| corrupt_event_receipt())?;
        if receipt["payload_digest"].as_str() != Some(payload_digest.as_str()) {
            return Err(event_idempotency_conflict());
        }
        if !response.is_object()
            || response["accepted"] != true
            || response["node_id"] != node
            || response["message_id"].as_str().is_none()
        {
            return Err(corrupt_event_receipt());
        }
        // A validated delegation may be normalized before the message is
        // persisted. Compare its recorded projection, never a self-asserted
        // body substitute, and do not reconstruct its parent during replay.
        expected["session_ref"] = response
            .get("stored_session_ref")
            .cloned()
            .ok_or_else(corrupt_event_receipt)?;
        let message_id = response["message_id"]
            .as_str()
            .ok_or_else(corrupt_event_receipt)?;
        let message =
            event_message(&tx, message_id, &request_id)?.ok_or_else(corrupt_event_receipt)?;
        if !event_message_matches(&message, &expected, &ticket, &content) {
            return Err(corrupt_event_receipt());
        }
        response
            .as_object_mut()
            .ok_or_else(corrupt_event_receipt)?
            .remove("stored_session_ref");
        response["duplicate"] = json!(true);
        // Drop the transaction explicitly before returning a historical response.
        drop(tx);
        return Ok(Json(response));
    }

    // Before receipts existed, Node messages used only this unique legacy key.
    // SourceEvent messages are excluded because their opaque IDs use another
    // namespace (source_id:event_id). Any other collision must be proved, not
    // silently ignored or allowed to acquire another event identity.
    let messages = legacy_event_messages(&tx, &ticket, &request_id)?;
    if !messages.is_empty() {
        if messages.len() == 1 && event_message_matches(&messages[0], &expected, &ticket, &content)
        {
            let message_id = messages[0]["id"].clone();
            drop(tx);
            return Ok(Json(json!({
                "accepted":true,"duplicate":true,"node_id":node,"message_id":message_id
            })));
        }
        return Err(event_idempotency_conflict());
    }

    drop(tx);
    let expected = if let Some(relation) = validated_delegation_relation(&store, &body)? {
        json!({
            "sender":sender, "kind":kind, "session_ref":{
                "harness":"dsh", "session_id":body["session_ref"]["session_id"],
                "protocol":"dsh-session-log", "host_api":body["session_ref"]["host_api"],
                "observed_seq":body["session_ref"]["observed_seq"], "delegated_from":relation,
            }
        })
    } else {
        expected
    };
    let tx = store
        .conn_mut()
        .transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
    if event_receipt(&tx, &node, &request_id)?.is_some()
        || !legacy_event_messages(&tx, &ticket, &request_id)?.is_empty()
    {
        return Err(event_idempotency_conflict());
    }
    let message_id = id("message");
    let created_at = now();
    let mut response = json!({
        "accepted":true,"duplicate":false,"node_id":node,"message_id":message_id
    });
    tx.execute(
        "INSERT INTO messages(id,ticket_id,sender,recipient,kind,content,session_ref,visibility,created_at,request_id) VALUES(?1,?2,?3,'concierge',?4,?5,?6,'summary',?7,?8)",
        params![message_id,ticket,sender,kind,content,expected["session_ref"].to_string(),created_at,request_id],
    )?;
    if let Some(usage) = &usage {
        let application = store::apply_budget_usage_tx(
            &tx,
            &node,
            "events",
            &request_id,
            &ticket,
            usage,
            &payload_digest,
        )?;
        if application.reason.is_some() {
            let current =
                tx.query_row("SELECT status FROM tickets WHERE id=?1", [&ticket], |row| {
                    row.get::<_, String>(0)
                })?;
            let next = if matches!(
                current.as_str(),
                "cancelled" | "cancel_requested" | "reconciling"
            ) {
                None
            } else {
                Some("budget_exceeded")
            };
            store::record_budget_decision_tx(&tx, &ticket, application.reason, next, "node")?;
        }
        response["budget_reason"] = json!(application.reason);
        response["usage_duplicate"] = json!(application.duplicate);
    }
    // This resolved value is server-derived and is not returned as a new
    // worker authority. It is only used to compare an exact historical replay.
    let mut receipt_response = response.clone();
    receipt_response["stored_session_ref"] = expected["session_ref"].clone();
    tx.execute(
        "INSERT INTO requests(node_id,route,request_id,payload_digest,response,created_at) VALUES(?1,'events',?2,?3,?4,?5)",
        params![node,request_id,payload_digest,receipt_response.to_string(),created_at],
    )?;
    tx.commit()?;
    Ok(Json(response))
}

pub(crate) async fn source_input(
    AppState(state): AppState<Arc<State>>,
    headers: HeaderMap,
    Json(body): Json<Value>,
) -> ApiResult<Json<Value>> {
    let (node, _) = node(&state, &headers, &body)?;
    let store = state.lock()?;
    valid_lease(&store, &body, &node, false)?;
    // The center reads its assigned immutable relation, never an arbitrary
    // parent/session supplied by a worker or provider. No administrative token
    // is handed to a Node or exposed in its task tool scope.
    Ok(Json(crate::pipeline::delegated_source_proof(
        &store, &body,
    )?))
}

fn budget_usage_delta(body: &Value) -> ApiResult<Option<loom_protocol::BudgetUsage>> {
    let Some(value) = body.get("usage").filter(|value| !value.is_null()) else {
        return Ok(None);
    };
    let usage: loom_protocol::BudgetUsage = serde_json::from_value(value.clone())
        .map_err(|_| ApiError::bad("usage must be a valid loom.budget-usage.v1 delta"))?;
    usage.validate_delta()?;
    Ok(Some(usage))
}

pub(crate) async fn report(
    AppState(state): AppState<Arc<State>>,
    headers: HeaderMap,
    Json(body): Json<Value>,
) -> ApiResult<Json<Value>> {
    let (node, _) = node(&state, &headers, &body)?;
    let request_id = required(&body, "request_id", 160)?.to_owned();
    let ticket = required(&body, "ticket_id", 160)?.to_owned();
    let assignment = required(&body, "assignment_id", 160)?.to_owned();
    let epoch = body["lease_epoch"]
        .as_i64()
        .ok_or_else(|| ApiError::bad("lease_epoch is required"))?;
    let requested_state = body["state"]
        .as_str()
        .or_else(|| body["status"].as_str())
        .or_else(|| body["requested_state"].as_str())
        .ok_or_else(|| ApiError::bad("A structured Report state is required"))?;
    if !matches!(
        requested_state,
        "running" | "succeeded" | "failed" | "cancelled" | "budget_exceeded" | "unknown"
    ) {
        return Err(ApiError::bad("Report state is not recognized"));
    }
    let usage = budget_usage_delta(&body)?;
    let zero_new_usage = usage
        .as_ref()
        .map(|usage| {
            Ok::<bool, ApiError>(
                usage.tokens == 0
                    && usage.input_tokens == 0
                    && usage.output_tokens == 0
                    && usage.tool_turns == 0
                    && usage.retries == 0
                    && usage.cost_micros()? == Some(0),
            )
        })
        .transpose()?
        .unwrap_or(false);
    let derive_from_persisted_usage =
        requested_state == "budget_exceeded" && (usage.is_none() || zero_new_usage);
    let claimed_budget_reason = if requested_state == "budget_exceeded" {
        Some(
            serde_json::from_value::<loom_protocol::BudgetExceededReason>(
                body["budget_reason"].clone(),
            )
            .map_err(|_| ApiError::bad("A valid independent budget_reason is required"))?,
        )
    } else {
        if !body["budget_reason"].is_null() {
            return Err(ApiError::bad(
                "budget_reason belongs only to budget_exceeded Reports",
            ));
        }
        None
    };
    let mut store = state.lock()?;
    let payload_digest = store::hash(&body.to_string());
    let ownership = store.query(
        "SELECT t.attempt AS ticket_attempt,a.lease_epoch AS lease_epoch,t.status FROM assignments a JOIN tickets t ON t.id=a.ticket_id WHERE a.id=?1 AND a.node_id=?2 AND a.ticket_id=?3",
        params![assignment, node, ticket],
    )?.into_iter().next().ok_or_else(||ApiError::denied("assignment_owner", "A node cannot report against another Assignment"))?;
    if ownership["ticket_attempt"] != epoch || ownership["lease_epoch"] != epoch {
        return Err(ApiError::denied(
            "stale_lease",
            "A report may not belong to a superseded Assignment attempt",
        ));
    }
    // Every replay must be decided before expiry/cancellation/reducer branches. It cannot
    // mutate state twice, but a changed body with the same request identity is a conflict.
    if let Some(receipt) = store.query(
        "SELECT response,payload_digest FROM requests WHERE node_id=?1 AND route='reports' AND request_id=?2",
        params![node,request_id],
    )?.into_iter().next() {
        if receipt["payload_digest"] != payload_digest {
            return Err(ApiError::conflict("idempotency_conflict", "The same Request ID must contain the same structured evidence"));
        }
        let receipt: Value = serde_json::from_str(receipt["response"].as_str().unwrap_or("null"))
            .map_err(|_|ApiError::new(StatusCode::INTERNAL_SERVER_ERROR,"receipt_corrupt","Persisted receipt is not readable"))?;
        return Ok(Json(json!({"duplicate":true,"request_id":request_id,"receipt":receipt})));
    }
    if matches!(
        ownership["status"].as_str(),
        Some("succeeded" | "failed" | "cancelled")
    ) || (ownership["status"] == "budget_exceeded"
        && !matches!(requested_state, "unknown" | "cancelled"))
    {
        return Err(ApiError::conflict(
            "terminal_result",
            "A delivered terminal result cannot be changed by another report",
        ));
    }
    let evidence_only = matches!(requested_state, "unknown" | "cancelled");
    let (ticket, assignment, _) = valid_lease(&store, &body, &node, evidence_only)?;
    // Running and terminal ordinary outcomes both require the durable admission;
    // unknown/cancelled evidence keeps its established independent semantics.
    if !evidence_only {
        require_assignment_admission(&store, &ticket, &assignment)?;
    }
    let ticket_record = store
        .get("tickets", &ticket)?
        .ok_or_else(|| ApiError::missing("Ticket not found"))?;
    let cancelled = ticket_record["cancel_requested"].as_bool().unwrap_or(false);
    if requested_state == "cancelled"
        && (!cancelled || body["cancel_acknowledged"].as_bool() != Some(true))
    {
        return Err(ApiError::conflict("cancel_gate", "Cancellation can only be acknowledged against durable center stop intent and an explicit ack"));
    }
    let artifacts = body["artifact_ids"].as_array().cloned().unwrap_or_else(|| {
        body["artifacts"]
            .as_array()
            .map(|values| {
                values
                    .iter()
                    .map(|entry| entry["artifact_id"].clone())
                    .collect()
            })
            .unwrap_or_default()
    });
    for artifact in &artifacts {
        let id = artifact
            .as_str()
            .ok_or_else(|| ApiError::bad("artifact_ids must be strings"))?;
        let found = store.get("artifacts", id)?.ok_or_else(|| {
            ApiError::denied("artifact_lineage", "Report cites an unknown artifact")
        })?;
        if found["assignment_id"] != assignment
            || found["ticket_id"] != ticket
            || found["origin_node_id"] != node
        {
            return Err(ApiError::denied(
                "artifact_lineage",
                "Report cites an artifact from a different scope",
            ));
        }
    }
    if requested_state == "succeeded" && artifacts.is_empty() {
        return Err(ApiError::bad(
            "Success requires uploaded and verified artifacts",
        ));
    }
    let effects = body["effects"].as_array().cloned().unwrap_or_default();
    if requested_state == "unknown" && effects.is_empty() {
        return Err(ApiError::bad(
            "Unknown outcome requires a structured Effect to reconcile",
        ));
    }
    for effect in &effects {
        if effect["effect_id"].as_str().is_none()
            || effect["effect_id"].as_str().unwrap_or_default().is_empty()
        {
            return Err(ApiError::bad("An effect requires an immutable identity"));
        }
        let effect_status = effect["status"].as_str().unwrap_or("unknown");
        if !matches!(
            effect_status,
            "recorded" | "unknown" | "confirmed" | "needs_person"
        ) {
            return Err(ApiError::bad("Effect status is not recognized"));
        }
        let cancelled_change = requested_state == "unknown"
            && cancelled
            && body["cancel_acknowledged"].as_bool() == Some(true)
            && crate::code_evidence::is_cancelled_change_request(&store, &artifacts, &effects)?;
        let ordinary_confirmed = requested_state == "unknown"
            && crate::ordinary_code_evidence::permits_unknown_confirmed(
                &store, &artifacts, &effects,
            )?;
        if requested_state == "unknown"
            && effect_status == "confirmed"
            && !cancelled_change
            && !ordinary_confirmed
        {
            return Err(ApiError::conflict(
                "effect_unknown",
                "Unknown outcome cannot promote unobserved external effects to confirmed",
            ));
        }
        for reference in effect["artifacts"].as_array().into_iter().flatten() {
            if !artifacts.contains(reference) {
                return Err(ApiError::denied(
                    "effect_lineage",
                    "Effect references an artifact not linked to this Report",
                ));
            }
        }
    }
    if ticket_record["kind"] == "credential_ref" {
        crate::credential_ref::validate_outcome(&store, &ticket, &body)?;
    }
    let mut unseen_effects = std::collections::BTreeSet::new();
    let mut effects_to_insert = Vec::new();
    for effect in &effects {
        let effect_id = effect["effect_id"].as_str().unwrap_or_default();
        if !unseen_effects.insert(effect_id) {
            return Err(ApiError::conflict(
                "effect_collision",
                "A Report may not list the same immutable Effect identity twice",
            ));
        }
        if preserve_effect_identity(&store, effect, &ticket, &assignment, &node, epoch)? {
            effects_to_insert.push(effect.clone());
        }
    }
    crate::code_evidence::validate_outcome_with_evidence(
        &store,
        &ticket,
        &assignment,
        &artifacts,
        &effects,
        requested_state,
        body["cancel_acknowledged"].as_bool() == Some(true),
        &body["evidence"],
    )
    .map_err(|error| ApiError::bad(error.to_string()))?;
    let mut authority_status = if requested_state == "unknown" {
        "reconciling"
    } else {
        requested_state
    };
    let report_id = id("report");
    let at = now();
    let tx = store.conn_mut().transaction()?;
    tx.execute(
        "INSERT INTO reports(id,assignment_id,ticket_id,node_id,lease_epoch,request_id,state,summary,evidence,session_ref,cancel_acknowledged,created_at) VALUES(?1,?2,?3,?4,?5,?6,?7,?8,?9,?10,?11,?12)",
        params![report_id,assignment,ticket,node,epoch,request_id,requested_state,body["summary"].as_str().unwrap_or("No summary"),body["evidence"].to_string(),body["session_ref"].as_str(), cancelled && body["cancel_acknowledged"].as_bool() == Some(true),at],
    )?;
    for effect in &effects_to_insert {
        tx.execute(
            "INSERT INTO effects(id,ticket_id,assignment_id,node_id,attempt,input_digest,status,evidence,artifacts,created_at,updated_at) VALUES(?1,?2,?3,?4,?5,?6,?7,?8,?9,?10,?10)",
            params![effect["effect_id"].as_str().unwrap(),ticket,assignment,node,epoch,effect["input_digest"].as_str().unwrap_or(""),effect["status"].as_str().unwrap_or("unknown"),effect["evidence"].to_string(),effect["artifacts"].to_string(),at],
        )?;
    }
    let application = if derive_from_persisted_usage {
        store::evaluate_budget_tx(&tx, &ticket, None)?
    } else if let Some(usage) = &usage {
        store::apply_budget_usage_tx(
            &tx,
            &node,
            "reports",
            &request_id,
            &ticket,
            usage,
            &payload_digest,
        )?
    } else {
        store::BudgetApplication {
            duplicate: false,
            reason: None,
        }
    };
    if requested_state == "budget_exceeded" && claimed_budget_reason != application.reason {
        return Err(ApiError::conflict(
            "budget_reason_mismatch",
            "The claimed budget reason must match the authoritative usage and configured limits",
        ));
    }
    let preserve_independent_outcome = matches!(requested_state, "unknown" | "cancelled");
    if application.reason.is_some() && !preserve_independent_outcome {
        authority_status = "budget_exceeded";
    }
    store::record_budget_decision_tx(
        &tx,
        &ticket,
        application.reason,
        Some(authority_status),
        "node",
    )?;
    tx.execute(
        "UPDATE assignments SET last_report_at=?1 WHERE id=?2",
        params![at, assignment],
    )?;
    let disposition = if authority_status == "reconciling" {
        "corrected_to_reconciling"
    } else if authority_status == "budget_exceeded" {
        "budget_exceeded"
    } else {
        "accepted"
    };
    let response = json!({
        "accepted":true,"report_id":report_id,"request_id":request_id,
        "ticket_status":authority_status,"disposition":disposition,
        "report_state":requested_state,"budget_reason":application.reason,
        "usage_duplicate":application.duplicate,"facts_already_existed":false
    });
    tx.execute("INSERT INTO requests(node_id,route,request_id,payload_digest,response,created_at) VALUES(?1,'reports',?2,?3,?4,?5)",params![node,request_id,payload_digest,response.to_string(),at])?;
    store::audit_tx(
        &tx,
        Some(&ticket),
        "node",
        "report.accepted",
        &json!({"report_id":report_id,"status":authority_status,"report_state":requested_state,"budget_reason":application.reason,"request_id":request_id}),
    )?;
    tx.commit()?;
    let advanced = crate::dispatch::on_ticket_updated(&mut store, &ticket)?;
    drop(store);
    for run_id in advanced.pending_synthesis_runs {
        let state_clone = state.clone();
        tokio::spawn(async move {
            let _ = crate::dispatch::synthesize_pending_run(state_clone, run_id).await;
        });
    }
    if advanced.woke_downstream {
        state.work_changed.notify_waiters();
        state.work_changed.notify_one();
    }
    Ok(Json(response))
}
