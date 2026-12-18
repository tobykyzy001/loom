//! Explicit, authenticated adoption of a node-discovered workspace as a
//! versioned Project. Discovery is never permission: nothing here creates a
//! Project, ProjectBinding or Grant automatically. Each call is one explicit
//! owner confirmation that revalidates the exact installation, current
//! canonical path and directory status inside a single transaction.

use crate::api::*;
use crate::store::audit_tx;
use axum::extract::State as AppState;
use axum::Json;
use rusqlite::{params, OptionalExtension, Transaction, TransactionBehavior};
use serde::Deserialize;
use serde_json::{json, Value};

pub const MAX_ADOPT_BIND_WORKERS: usize = 16;

/// Request body of `POST /api/v1/workspaces/adopt`.
#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AdoptWorkspaceInput {
    pub node_id: String,
    pub installation_id: String,
    pub workspace_id: String,
    /// Exact path the owner reviewed in the UI; protects against a heartbeat
    /// that changed the mapping between render and confirmation (TOCTOU).
    pub expected_canonical_path: String,
    pub name: String,
    #[serde(default)]
    pub mode: Option<String>,
    #[serde(default)]
    pub bind_worker_ids: Vec<String>,
    #[serde(default)]
    pub grant_operations: Vec<String>,
}

/// Bounded, duplicate-free worker list; order is preserved.
fn dedupe_workers(raw: &[String]) -> ApiResult<Vec<String>> {
    let mut workers = Vec::new();
    for worker_id in raw {
        if worker_id.is_empty()
            || worker_id.len() > 160
            || worker_id.trim() != worker_id
            || worker_id.chars().any(char::is_control)
        {
            return Err(ApiError::bad(
                "bind_worker_ids must contain nonempty bounded worker ids",
            ));
        }
        if !workers.contains(worker_id) {
            workers.push(worker_id.clone());
        }
    }
    if workers.len() > MAX_ADOPT_BIND_WORKERS {
        return Err(ApiError::bad(format!(
            "bind_worker_ids accepts at most {MAX_ADOPT_BIND_WORKERS} distinct Workers"
        )));
    }
    Ok(workers)
}

fn declared_workers(node: &Value) -> Vec<String> {
    node["workers"]
        .as_array()
        .into_iter()
        .flatten()
        .take(64)
        .filter_map(|worker| {
            worker
                .get("worker_id")
                .or_else(|| worker.get("id"))
                .and_then(Value::as_str)
                .map(str::to_owned)
        })
        .collect()
}

pub(crate) async fn adopt_workspace(
    AppState(state): AppState<Arc<State>>,
    Json(body): Json<Value>,
) -> ApiResult<Json<Value>> {
    let input: AdoptWorkspaceInput = serde_json::from_value(body)
        .map_err(|error| ApiError::bad(format!("Invalid workspace adoption request: {error}")))?;
    if input.node_id.is_empty()
        || input.node_id.len() > 160
        || input.installation_id.is_empty()
        || input.installation_id.len() > 160
    {
        return Err(ApiError::bad(
            "node_id and installation_id must be exact, nonempty bounded identities",
        ));
    }
    if input.workspace_id.is_empty() || input.workspace_id.len() > 160 {
        return Err(ApiError::bad("workspace_id must be a bounded discovered workspace id"));
    }
    let expected_path = loom_protocol::validate_workspace_absolute_path(&input.expected_canonical_path)
        .map_err(|_| ApiError::bad("expected_canonical_path must be a canonical absolute path"))?;
    let name = input.name.trim().to_owned();
    if name.is_empty()
        || name.chars().count() > 200
        || name.chars().any(char::is_control)
        || name.contains('/')
        || name.contains('\\')
    {
        return Err(ApiError::bad(
            "name must be a bounded project name without control characters or path separators",
        ));
    }
    let mode = input.mode.as_deref().unwrap_or("read_only").to_owned();
    if !matches!(mode.as_str(), "read_only" | "read_write") {
        return Err(ApiError::bad("mode must be read_only or read_write"));
    }
    let workers = dedupe_workers(&input.bind_worker_ids)?;

    // Explicit operations only; an empty list means "bind only, zero Grant".
    let grant_operations: Vec<&'static str> = if input.grant_operations.is_empty() {
        Vec::new()
    } else if workers.is_empty() {
        return Err(ApiError::bad(
            "grant_operations requires at least one selected Worker in bind_worker_ids",
        ));
    } else {
        let grant_body = json!({ "operations": input.grant_operations });
        let operations = explicit_permissions(&grant_body)?;
        if mode == "read_only" && operations.contains(&"write") {
            return Err(ApiError::denied(
                "project_scope",
                "A write grant must not exceed a read-only project boundary",
            ));
        }
        operations
    };

    let mut store = state.lock()?;
    let tx = store
        .conn_mut()
        .transaction_with_behavior(TransactionBehavior::Immediate)?;
    let node = tx
        .query_row(
            "SELECT id,installation_id,revoked_at,workers,inventory FROM nodes WHERE id=?1 AND installation_id=?2",
            params![input.node_id, input.installation_id],
            crate::store::row_value,
        )
        .optional()?
        .ok_or_else(|| ApiError::missing("Node installation is not registered"))?;
    if !node["revoked_at"].is_null() {
        return Err(ApiError::conflict(
            "revoked_node",
            "This installation is revoked; its discovered workspaces cannot be adopted",
        ));
    }
    let (workspaces, _) = crate::inventory::normalize_discovered_workspaces(
        &input.node_id,
        &input.installation_id,
        node["inventory"].get("discovered_workspaces"),
        crate::inventory::Freshness::Unknown,
    );
    let entry = workspaces
        .into_iter()
        .find(|entry| entry.workspace_id == input.workspace_id)
        .ok_or_else(|| {
            ApiError::new(
                axum::http::StatusCode::NOT_FOUND,
                "workspace_not_found",
                "The installation does not currently report this discovered workspace; refresh the node first",
            )
        })?;
    if entry.canonical_path != expected_path {
        return Err(ApiError::conflict(
            "workspace_path_changed",
            "The discovered workspace path changed since it was reviewed; refresh and confirm the exact current path again",
        ));
    }
    if entry.status != loom_protocol::DiscoveredWorkspaceStatus::Ok {
        return Err(ApiError::conflict(
            "workspace_directory_missing",
            "The node reports the workspace directory as missing; a missing directory cannot be adopted",
        ));
    }

    let at = now();
    let existing = tx
        .query_row(
            "SELECT id,root,mode,origin_node_id,origin_installation_id FROM projects WHERE origin_node_id=?1 AND COALESCE(origin_installation_id,'')=?2 AND root=?3",
            params![input.node_id, input.installation_id, entry.canonical_path.as_str()],
            crate::store::row_value,
        )
        .optional()?;
    let (project_id, project_created) = match existing {
        Some(project) => {
            let persisted_mode = project["mode"].as_str().unwrap_or_default();
            if persisted_mode != mode {
                return Err(ApiError::conflict(
                    "project_already_registered",
                    "A Project for this host installation and root is already registered with another mode; change it explicitly instead of re-adopting",
                ));
            }
            (
                project["id"].as_str().unwrap_or_default().to_owned(),
                false,
            )
        }
        None => {
            let project_id = id("project");
            let inventory = json!({
                "form": if entry.git_detected == Some(true) { "working_tree" } else { "documents" },
                "git_available": entry.git_detected,
                "location_kind": "host_discovered_workspace",
                "source": "host_discovered_workspace",
                "probed_at": at,
                "pending": "Adopted from authenticated host workspace discovery; no implicit Grant unless explicitly requested."
            });
            insert_project(
                &tx,
                &project_id,
                &name,
                &entry.canonical_path,
                &mode,
                &at,
                &inventory,
                &input.node_id,
                &input.installation_id,
                &entry.workspace_id,
            )?;
            audit_tx(
                &tx,
                None,
                "client",
                "project.adopted_from_discovery",
                &json!({
                    "project_id": project_id,
                    "node_id": input.node_id,
                    "installation_id": input.installation_id,
                    "workspace_id": entry.workspace_id,
                    "root_digest": crate::store::hash(&entry.canonical_path),
                    "source": entry.source.as_str(),
                    "mode": mode,
                    "status": entry.status.as_str(),
                    "grant_created": !grant_operations.is_empty(),
                }),
            )?;
            (project_id, true)
        }
    };

    // Every selected Worker must already be registered on this exact
    // installation; the client never picks a substitute Worker or Node.
    if !workers.is_empty() {
        let registered = declared_workers(&node);
        if let Some(unknown) = workers.iter().find(|worker_id| !registered.contains(worker_id)) {
            return Err(ApiError::denied(
                "worker_not_registered",
                format!("Worker {unknown} is not registered by this exact installation"),
            ));
        }
    }
    let mut created_bindings = Vec::new();
    // (worker_id, binding row id, binding digest) — the grant digest signs the
    // binding digest (the immutable root binding evidence), not the mutable row id.
    let mut binding_ids: Vec<(String, String, String)> = Vec::new();
    for worker_id in &workers {
        let existing_binding = tx
            .query_row(
                "SELECT id,worker_id,binding_digest FROM project_bindings WHERE project_id=?1 AND node_id=?2 AND installation_id=?3 AND worker_id=?4 AND root_scope=?5 AND revoked_at IS NULL ORDER BY approved_at DESC,id DESC LIMIT 1",
                params![project_id, input.node_id, input.installation_id, worker_id, entry.canonical_path],
                crate::store::row_value,
            )
            .optional()?;
        if let Some(binding) = existing_binding {
            let binding_id = binding["id"].as_str().unwrap_or_default().to_owned();
            let binding_digest = binding["binding_digest"].as_str().unwrap_or_default().to_owned();
            created_bindings.push(json!({
                "id": binding_id,
                "worker_id": binding["worker_id"],
                "binding_digest": binding["binding_digest"],
                "created": false,
            }));
            binding_ids.push((worker_id.clone(), binding_id, binding_digest));
            continue;
        }
        let binding_id = id("binding");
        let digest = hash_json(&json!({
            "project_id": project_id,
            "node_id": input.node_id,
            "installation_id": input.installation_id,
            "worker_id": worker_id,
            "root_scope": entry.canonical_path,
        }));
        tx.execute(
            "INSERT INTO project_bindings(id,project_id,node_id,installation_id,worker_id,root_scope,binding_digest,approved_at) VALUES(?1,?2,?3,?4,?5,?6,?7,?8)",
            params![binding_id, project_id, input.node_id, input.installation_id, worker_id, entry.canonical_path, digest, at],
        )?;
        audit_tx(
            &tx,
            None,
            "client",
            "project.binding.approved",
            &json!({
                "binding_id": binding_id,
                "project_id": project_id,
                "node_id": input.node_id,
                "installation_id": input.installation_id,
                "worker_id": worker_id,
                "root_digest": crate::store::hash(&entry.canonical_path),
                "source": "workspace_adoption",
            }),
        )?;
        created_bindings.push(json!({
            "id": binding_id,
            "worker_id": worker_id,
            "binding_digest": digest,
            "created": true,
        }));
        binding_ids.push((worker_id.clone(), binding_id, digest));
    }

    let mut grants = Vec::new();
    if !grant_operations.is_empty() {
        let operations_json = json!(grant_operations);
        for (worker_id, binding_id, binding_digest) in &binding_ids {
            if has_active_grant(&tx, &project_id, &input.node_id, &input.installation_id, worker_id)? {
                // An already valid Grant for this exact Worker/binding is kept;
                // this endpoint never duplicates or widens ambient authority.
                continue;
            }
            let grant_id = id("grant");
            // Sign the immutable binding digest (matching `create_grant` and the
            // Node's independent grant-digest verification), not the binding row id.
            let digest = hash_json(&json!({
                "id": grant_id,
                "project_id": project_id,
                "node_id": input.node_id,
                "worker_id": worker_id,
                "installation_id": input.installation_id,
                "binding": binding_digest,
                "operations": operations_json,
                "version": 1,
            }));
            tx.execute(
                "INSERT INTO grants(id,project_id,node_id,worker_id,installation_id,operations,version,digest,created_at,project_binding_id) VALUES(?1,?2,?3,?4,?5,?6,1,?7,?8,?9)",
                params![grant_id, project_id, input.node_id, worker_id, input.installation_id, operations_json.to_string(), digest, at, binding_id],
            )?;
            audit_tx(
                &tx,
                None,
                "client",
                "grant.created",
                &json!({
                    "grant_id": grant_id,
                    "operations": operations_json,
                    "node_id": input.node_id,
                    "worker_id": worker_id,
                    "installation_id": input.installation_id,
                    "source": "workspace_adoption",
                }),
            )?;
            let grant = tx.query_row(
                "SELECT * FROM grants WHERE id=?1",
                [&grant_id],
                crate::store::row_value,
            )?;
            grants.push(grant);
        }
    }

    let project = tx.query_row(
        "SELECT * FROM projects WHERE id=?1",
        [&project_id],
        crate::store::row_value,
    )?;
    tx.commit()?;
    state.work_changed.notify_waiters();
    state.work_changed.notify_one();
    Ok(Json(json!({
        "project": project,
        "bindings": created_bindings,
        "grants": grants,
        "authority_summary": {
            "project_created": project_created,
            "bindings_created": created_bindings.iter().filter(|binding| binding["created"] == json!(true)).count(),
            "grants_created": grants.len(),
        },
    })))
}

fn has_active_grant(
    tx: &Transaction<'_>,
    project_id: &str,
    node_id: &str,
    installation_id: &str,
    worker_id: &str,
) -> ApiResult<bool> {
    let found: i64 = tx.query_row(
        "SELECT COUNT(*) FROM grants WHERE project_id=?1 AND node_id=?2 AND installation_id=?3 AND worker_id=?4 AND revoked_at IS NULL",
        params![project_id, node_id, installation_id, worker_id],
        |row| row.get(0),
    )?;
    Ok(found > 0)
}

#[allow(clippy::too_many_arguments)]
fn insert_project(
    tx: &Transaction<'_>,
    project_id: &str,
    name: &str,
    root: &str,
    mode: &str,
    created_at: &str,
    inventory: &Value,
    origin_node_id: &str,
    origin_installation_id: &str,
    origin_workspace_id: &str,
) -> ApiResult<()> {
    tx.execute(
        "INSERT INTO projects(id,name,root,mode,version,created_at,inventory,origin_node_id,origin_installation_id,origin_workspace_id) VALUES(?1,?2,?3,?4,1,?5,?6,?7,?8,?9)",
        params![
            project_id,
            name,
            root,
            mode,
            created_at,
            inventory.to_string(),
            origin_node_id,
            origin_installation_id,
            origin_workspace_id
        ],
    )
    .map_err(ApiError::from)?;
    Ok(())
}

/// JSON hashing helper used only for audit digests; never stores raw paths in
/// audit evidence for host-discovered workspaces.
fn hash_json(value: &Value) -> String {
    crate::store::hash(&value.to_string())
}
