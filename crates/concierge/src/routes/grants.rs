use crate::api::*;
use axum::extract::State as AppState;
use axum::http::StatusCode;
use axum::Json;
use rusqlite::params;
use serde_json::{json, Value};

pub(crate) async fn grants(
    AppState(state): AppState<Arc<State>>,
    axum::extract::Query(query): axum::extract::Query<ListQuery>,
) -> ApiResult<Json<Value>> {
    if query.ticket_id.is_some() {
        return Err(ApiError::bad(
            "Grant pagination accepts only limit and cursor",
        ));
    }
    Ok(list_response(
        "grants",
        state
            .lock()?
            .page("grants", query.limit, query.cursor.as_deref())?,
    ))
}
pub(crate) fn explicit_permissions(body: &Value) -> ApiResult<Vec<&'static str>> {
    let operations = match body.get("operations") {
        Some(Value::Array(items)) => items
            .iter()
            .map(|v| v.as_str().unwrap_or_default())
            .collect::<Vec<_>>(),
        Some(Value::String(value)) => vec![value.as_str()],
        _ => vec![body
            .get("mode")
            .and_then(Value::as_str)
            .unwrap_or("read_summary")],
    };
    let mut permissions = Vec::new();
    for operation in operations {
        match operation {
            "read"|"read_summary"|"model_descriptor"=>if !permissions.contains(&"read"){permissions.push("read")},
            "write"|"edit_file"=>if !permissions.contains(&"write"){permissions.push("write")},
            "read_write"=>{if !permissions.contains(&"read"){permissions.push("read");}
                if !permissions.contains(&"write"){permissions.push("write");}},
            "invoke_text"=>if !permissions.contains(&"invoke_text"){permissions.push("invoke_text")},
            "place_model"=>if !permissions.contains(&"place_model"){permissions.push("place_model")},
            "credential_inspect" => if !permissions.contains(&"credential_inspect") { permissions.push("credential_inspect") },
            "credential_revoke" => if !permissions.contains(&"credential_revoke") { permissions.push("credential_revoke") },
            _=>return Err(ApiError::bad("Operations require explicit read/read_summary, write/edit_file, read_write, separately granted invoke_text or separate place_model.")),
        }
    }
    if permissions.is_empty() {
        return Err(ApiError::bad("Grant operations must not be empty."));
    }
    Ok(permissions)
}
pub(crate) async fn evaluate_placement(
    AppState(state): AppState<Arc<State>>,
    Json(body): Json<Value>,
) -> ApiResult<Json<Value>> {
    let project_id = required(&body, "project_id", 160)?.to_owned();
    let capability = required(&body, "capability", 128)?.to_owned();
    let grant_id = required(&body, "grant_id", 160)?.to_owned();
    let project_binding_id = required(&body, "project_binding_id", 160)?.to_owned();
    let request = crate::inventory::PlacementRequest {
        project_id,
        capability,
        worker_id: body["worker_id"].as_str().unwrap_or("default").to_owned(),
        preferred_node_id: body["node_id"].as_str().map(ToOwned::to_owned),
        grant_id,
        project_binding_id,
        evaluated_at: chrono::Utc::now(),
        hardware: if body["hardware"].is_object() {
            Some(crate::inventory::HardwareTarget {
                os: body["hardware"]["os"].as_str().map(str::to_lowercase),
                arch: body["hardware"]["arch"].as_str().map(str::to_lowercase),
                minimum_memory_bytes: body["hardware"]["minimum_memory_bytes"].as_u64(),
            })
        } else {
            None
        },
    };
    let store = state.lock()?;
    let decision = crate::inventory::decide_placement(&store, &request)?;
    Ok(Json(serde_json::to_value(decision).map_err(|_| {
        ApiError::new(
            StatusCode::INTERNAL_SERVER_ERROR,
            "inventory_encoding",
            "Cannot encode placement evaluation",
        )
    })?))
}
pub(crate) async fn create_project_binding(
    AppState(state): AppState<Arc<State>>,
    Json(body): Json<Value>,
) -> ApiResult<Json<Value>> {
    let project = required(&body, "project_id", 160)?;
    let node = required(&body, "node_id", 160)?;
    let worker = body["worker_id"].as_str().unwrap_or("default");
    let worker = loom_protocol::WorkerId::parse(worker)?;
    let worker = worker.as_str();
    let root = required(&body, "root_scope", 4096)?;
    let mut store = state.lock()?;
    let project_data = store
        .get("projects", project)?
        .ok_or_else(|| ApiError::missing("Project is unknown"))?;
    let requested_installation = if body.get("installation_id").is_some() {
        let target = required(&body, "installation_id", 160)?;
        if target.trim().is_empty() {
            return Err(ApiError::bad("installation_id must be nonempty"));
        }
        Some(target)
    } else {
        None
    };
    let records = store.query(
        "SELECT installation_id,revoked_at,workers,inventory FROM nodes WHERE id=?1",
        [node],
    )?;
    if records.is_empty() {
        return Err(ApiError::missing("Node is unknown"));
    }
    let mut installations: Vec<Value> = records
        .into_iter()
        .filter(|record| {
            requested_installation
                .is_none_or(|target| record["installation_id"].as_str() == Some(target))
        })
        .collect();
    if installations.is_empty() {
        return Err(ApiError::missing("Installation is unknown"));
    }
    if installations
        .iter()
        .all(|record| record["revoked_at"] != Value::Null)
    {
        return Err(ApiError::denied(
            "revoked_node",
            "Cannot bind a revoked node",
        ));
    }
    installations.retain(|record| record["revoked_at"].is_null());
    if installations.len() > 1 {
        return Err(ApiError::conflict(
            "exact_installation_required",
            "One Node with multiple usable installations requires an exact installation_id",
        ));
    }
    let node_data = installations
        .pop()
        .ok_or_else(|| ApiError::denied("revoked_node", "Cannot bind an inactive installation"))?;
    let node_installation = node_data["installation_id"].as_str().unwrap_or_default();
    let declared = crate::inventory::node_declares_project_root(
        node,
        node_installation,
        &node_data["inventory"],
        project,
        root,
    );
    if !declared {
        return Err(ApiError::denied(
            "binding_not_declared_by_host",
            "The node must first declare this exact ProjectId-to-root mapping; the client cannot replace it with another location",
        ));
    }
    if node_data["workers"]
        .as_array()
        .is_some_and(|workers| !workers.is_empty())
        && !node_data["workers"].as_array().is_some_and(|workers| {
            workers.iter().any(|entry| {
                entry
                    .get("worker_id")
                    .or_else(|| entry.get("id"))
                    .and_then(Value::as_str)
                    == Some(worker)
            })
        })
    {
        return Err(ApiError::denied(
            "worker_not_registered",
            "Worker scope is not registered by this installation",
        ));
    }
    let installation = node_data["installation_id"].as_str().unwrap_or_default();
    let binding = id("binding");
    let at = now();
    let digest = store::hash(&json!({"project_id":project,"node_id":node,"installation_id":installation,"worker_id":worker,"root_scope":root}).to_string());
    let tx = store
        .conn_mut()
        .transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
    tx.execute(
        "INSERT INTO project_bindings(id,project_id,node_id,installation_id,worker_id,root_scope,binding_digest,approved_at) VALUES(?1,?2,?3,?4,?5,?6,?7,?8)",
        params![binding,project,node,installation,worker,root,digest,at],
    )?;
    store::audit_tx(
        &tx,
        None,
        "client",
        "project.binding.approved",
        &json!({"binding_id":binding,"project_id":project,"node_id":node,"worker_id":worker,"root_digest":store::hash(root),"project_revision":project_data["inventory"]["revision"]}),
    )?;
    tx.commit()?;
    Ok(Json(
        json!({"id":binding,"project_id":project,"node_id":node,"installation_id":installation,"worker_id":worker,"binding_digest":digest}),
    ))
}
pub(crate) async fn create_grant(
    AppState(state): AppState<Arc<State>>,
    Json(body): Json<Value>,
) -> ApiResult<Json<Value>> {
    let project = required(&body, "project_id", 160)?.to_owned();
    let ops = explicit_permissions(&body)?;
    let node_id = body["node_id"].as_str().unwrap_or("auto").to_owned();
    let worker = body["worker_id"].as_str().unwrap_or("default").to_owned();
    if node_id.len() > 160 || worker.len() > 160 {
        return Err(ApiError::bad("Identity too long"));
    }
    let mut store = state.lock()?;
    let p = store
        .get("projects", &project)?
        .ok_or_else(|| ApiError::missing("Project is not registered"))?;
    if p["mode"] == "read_only" && ops.contains(&"write") {
        return Err(ApiError::denied(
            "project_scope",
            "A write grant must not exceed a read-only project boundary",
        ));
    }

    let mut bindings = store.query(
        "SELECT * FROM project_bindings WHERE project_id=?1 AND worker_id=?2 AND revoked_at IS NULL",
        params![project, worker],
    )?;
    if node_id != "auto" {
        bindings.retain(|entry| entry["node_id"] == node_id);
    }
    if let Some(requested_binding) = body["project_binding_id"].as_str() {
        bindings.retain(|entry| entry["id"] == requested_binding);
    }
    let binding = match bindings.len() {
        0 => return Err(ApiError::conflict(
            "project_binding_required",
            "Approve an exact ProjectId location on a target Node/Installation/Worker before granting operations",
        )),
        1 => bindings.remove(0),
        _ if !body["project_binding_id"].is_null() => {
            return Err(ApiError::conflict("ambiguous_binding", "The requested binding is not unique within this grant"))
        }
        _ => return Err(ApiError::conflict(
            "binding_explicit",
            "Multiple host locations exist for this project; select an exact binding, do not guess",
        )),
    };
    if binding["node_id"] != node_id && node_id != "auto" {
        return Err(ApiError::denied(
            "binding_scope",
            "Grant location and node identity disagree",
        ));
    }
    let active_installation = store.query(
        "SELECT id FROM nodes WHERE id=?1 AND installation_id=?2 AND revoked_at IS NULL",
        params![
            binding["node_id"].as_str().unwrap_or_default(),
            binding["installation_id"].as_str().unwrap_or_default()
        ],
    )?;
    if active_installation.len() != 1 {
        return Err(ApiError::denied(
            "revoked_node",
            "The exact selected installation is revoked or unknown; another installation cannot be substituted",
        ));
    }
    let gid = id("grant");
    let time = now();
    let op_json = json!(ops);
    let binding_id = binding["id"].as_str().unwrap_or_default();
    let installation = binding["installation_id"]
        .as_str()
        .unwrap_or_default()
        .to_owned();
    let digest = hash_json(
        &json!({"id":gid,"project_id":project,"node_id":node_id,"worker_id":worker,"installation_id":installation,"binding":binding["binding_digest"],"operations":op_json,"version":1}),
    );
    let tx = store
        .conn_mut()
        .transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
    tx.execute("INSERT INTO grants(id,project_id,node_id,worker_id,installation_id,operations,version,digest,created_at,project_binding_id) VALUES(?1,?2,?3,?4,?5,?6,1,?7,?8,?9)",params![gid,project,node_id,worker,installation,op_json.to_string(),digest,time,binding_id])?;
    store::audit_tx(
        &tx,
        None,
        "client",
        "grant.created",
        &json!({"grant_id":gid,"operations":op_json,"node_id":node_id,"worker_id":worker,"installation_id":installation}),
    )?;
    let result = tx.query_row("SELECT * FROM grants WHERE id=?1", [&gid], store::row_value)?;
    tx.commit()?;
    Ok(Json(json!({"grant":result})))
}
pub(crate) async fn revoke_grant(
    AppState(state): AppState<Arc<State>>,
    axum::extract::Path(grant): axum::extract::Path<String>,
) -> ApiResult<Json<Value>> {
    let mut store = state.lock()?;
    let current = store
        .get("grants", &grant)?
        .ok_or_else(|| ApiError::missing("Grant not found"))?;
    let effects = "running_execution_outcome_unknown_until_reconciled";
    if current["revoked_at"].is_string() {
        // Revocation is a durable fact, including legacy versions beyond v2. A
        // replay reports that immutable row without increasing its fence or implying
        // that any version is readmitted by the stricter assignment_for_poll rules.
        return Ok(Json(json!({
            "revoked":true,"duplicate":true,"grant_id":grant,
            "grant_version":current["version"],"revoked_at":current["revoked_at"],"effects":effects
        })));
    }
    let revoked_at = now();
    let tx = store
        .conn_mut()
        .transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
    let result = (|| -> rusqlite::Result<(i64, String)> {
        tx.execute(
            "UPDATE grants SET revoked_at=?1,version=version+1 WHERE id=?2 AND revoked_at IS NULL",
            params![revoked_at, grant],
        )?;
        tx.execute(
            "UPDATE assignments SET lease_expires_at=?1 WHERE ticket_id IN(SELECT id FROM tickets WHERE grant_id=?2)",
            params![revoked_at,grant],
        )?;
        tx.execute(
            "UPDATE tickets SET status='reconciling',updated_at=?1 WHERE grant_id=?2 AND status='running'",
            params![revoked_at,grant],
        )?;
        store::audit_tx(
            &tx,
            None,
            "client",
            "grant.revoked",
            &json!({"grant_id":grant,"fencing":"old_leases_expired"}),
        )
        .map_err(|error| {
            rusqlite::Error::ToSqlConversionFailure(Box::new(std::io::Error::other(
                error.to_string(),
            )))
        })?;
        // Reading actual values inside this transaction prevents the response
        // from assuming v2 if the persisted pre-revocation state was unusual.
        tx.query_row(
            "SELECT version,revoked_at FROM grants WHERE id=?1",
            [&grant],
            |row| Ok((row.get::<_, i64>(0)?, row.get::<_, String>(1)?)),
        )
    })();
    let (version, persisted_revoked_at) = result?;
    tx.commit()?;
    state.work_changed.notify_waiters();
    state.work_changed.notify_one();
    Ok(Json(json!({
        "revoked":true,"duplicate":false,"grant_id":grant,
        "grant_version":version,"revoked_at":persisted_revoked_at,"effects":effects
    })))
}
