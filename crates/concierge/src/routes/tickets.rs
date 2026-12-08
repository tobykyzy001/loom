use crate::api::*;

#[allow(dead_code)]
#[path = "budgets.rs"]
mod budgets;
#[allow(unused_imports)]
pub(crate) use budgets::budget_extension;
#[cfg(test)]
#[path = "budget_tests.rs"]
mod budget_tests;
use axum::extract::State as AppState;
use axum::http::{HeaderMap, StatusCode};
use axum::Json;
use rusqlite::params;
use serde::Deserialize;
use serde_json::{json, Value};

pub(crate) async fn tickets(
    AppState(state): AppState<Arc<State>>,
    query: Result<axum::extract::Query<ListQuery>, axum::extract::rejection::QueryRejection>,
) -> ApiResult<Json<Value>> {
    let query = query
        .map_err(|_| {
            ApiError::bad("Ticket pagination accepts integer limit and server-issued cursor")
        })?
        .0;
    if query.ticket_id.is_some() {
        return Err(ApiError::bad(
            "Ticket pagination accepts only limit and cursor",
        ));
    }
    Ok(list_response(
        "tickets",
        state
            .lock()?
            .page("tickets", query.limit, query.cursor.as_deref())?,
    ))
}
pub(crate) async fn ticket(
    AppState(state): AppState<Arc<State>>,
    axum::extract::Path(id): axum::extract::Path<String>,
) -> ApiResult<Json<Value>> {
    let store = state.lock()?;
    Ok(Json(public_ticket_detail(&store, &id)?))
}

pub(crate) fn public_ticket_detail(store: &store::Store, id: &str) -> ApiResult<Value> {
    let mut detail = store.detail(id).map_err(read_projection_db_error)?;
    for artifact in detail["artifacts"].as_array_mut().into_iter().flatten() {
        let public_evidence = public_code_projection(artifact)?;
        if let Some(storage_fields) = artifact.as_object_mut() {
            storage_fields.remove("code_evidence_json");
        }
        let public_read = public_read_projection(artifact)?;
        if public_evidence.is_some() && public_read.is_some() {
            return Err(ApiError::conflict(
                "artifact_evidence_conflict",
                "An Artifact cannot expose both code and read proof namespaces",
            ));
        }
        artifact["code_evidence"] = public_evidence.unwrap_or(Value::Null);
        if let Some(storage_fields) = artifact.as_object_mut() {
            storage_fields.remove("read_evidence_json");
        }
        artifact["read_evidence"] = public_read.unwrap_or(Value::Null);
    }
    detail["model_observation"] =
        crate::model_observation::for_ticket(store, id)?.map_or(Value::Null, |entry| json!(entry));
    Ok(detail)
}
pub(crate) fn deserialize_ticket_priority<'de, D>(deserializer: D) -> Result<Option<i64>, D::Error>
where
    D: serde::Deserializer<'de>,
{
    let value = Option::<Value>::deserialize(deserializer)?;
    let Some(Value::Number(number)) = value else {
        return Err(serde::de::Error::custom(
            "priority must be an integer between -100 and 100, not null",
        ));
    };
    match number.as_i64() {
        Some(priority @ -100..=100) => Ok(Some(priority)),
        _ => Err(serde::de::Error::custom(
            "priority must be an integer between -100 and 100, not null",
        )),
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct TicketRequest {
    project_id: String,
    objective: Option<String>,
    goal: Option<String>,
    #[serde(alias = "title")]
    kind: Option<String>,
    relative_path: Option<String>,
    content: Option<String>,
    grant_id: Option<String>,
    node_id: Option<String>,
    worker_id: Option<String>,
    capability: Option<String>,
    #[serde(default)]
    provider: Option<String>,
    #[serde(default)]
    model: Option<String>,
    #[serde(default)]
    model_id: Option<String>,
    #[serde(default)]
    placement_id: Option<String>,
    #[serde(default)]
    source_event_id: Option<String>,
    #[serde(default, deserialize_with = "deserialize_ticket_priority")]
    priority: Option<i64>,
    #[serde(default)]
    budget_policy: Option<loom_protocol::BudgetPolicy>,
}
#[allow(clippy::too_many_arguments)]
pub(crate) async fn create_ticket(
    AppState(state): AppState<Arc<State>>,
    _headers: HeaderMap,
    request: Result<Json<TicketRequest>, axum::extract::rejection::JsonRejection>,
) -> ApiResult<Json<Value>> {
    let Json(body) = request.map_err(|_| {
        ApiError::bad("Ticket schema, duplicate keys, unknown fields or value types are invalid")
    })?;
    if let Some(policy) = &body.budget_policy {
        policy.validate()?;
    }
    let mut store = state.lock()?;
    if body.source_event_id.is_some() {
        return create_ticket_from_source_event(&mut store, body);
    }
    let project = store
        .get("projects", &body.project_id)?
        .ok_or_else(|| ApiError::bad("Authorized project reference required"))?;
    let kind = body.kind.as_deref().unwrap_or("read_summary");
    if !matches!(
        kind,
        "read_summary" | "edit_file" | "model_text" | "model_descriptor"
    ) {
        return Err(ApiError::bad("Supported task kinds are read_summary, edit_file, separately authorized model_text and read-only model_descriptor"));
    }
    let budget_required =
        kind == "model_text" || body.capability.as_deref() == Some("dsh_agent_turn");
    if budget_required && body.budget_policy.is_none() {
        return Err(ApiError::new(
            StatusCode::BAD_REQUEST,
            "budget_required",
            "Every configured Live/Agent Ticket requires an explicit bounded budget_policy",
        ));
    }
    if kind == "model_descriptor" {
        if body.relative_path.as_deref() != Some("model.json") {
            return Err(ApiError::bad(
                "model_descriptor requires relative_path exactly model.json and only reads this bounded descriptor",
            ));
        }
        if body.content.is_some() {
            return Err(ApiError::bad(
                "model_descriptor is read-only and cannot supply source content",
            ));
        }
        if body.capability.is_some() {
            return Err(ApiError::bad(
                "model_descriptor requires its matching read-only physical capability; no override",
            ));
        }
    }
    let path = safe_relative(
        body.relative_path
            .as_deref()
            .unwrap_or(if kind == "read_summary" {
                "README.md"
            } else {
                "not-a-file-operation"
            }),
    )?;
    let model_resource = if kind == "model_text" {
        let provider = body.provider.as_deref().unwrap_or_default();
        let model = body.model.as_deref().unwrap_or_default();
        if provider.is_empty()
            || model.is_empty()
            || [provider, model].iter().any(|value| {
                value.len() > 160
                    || !value.chars().all(|c| {
                        c.is_ascii_alphanumeric() || matches!(c, '_' | '-' | '.' | ':' | '/')
                    })
            })
        {
            return Err(ApiError::bad(
                "A text model request requires a bounded explicit provider and model",
            ));
        }
        // The route is only eligible when the immutable registered descriptor,
        // current placement and fresh public adapter observation all match it.
        // Merely naming a provider/model never selects or bills a different route.
        if body.content.is_some() {
            return Err(ApiError::bad("Text-model input is the explicit goal and provider/model selection, not a hidden block payload"));
        }
        Some((provider, model))
    } else {
        if body.model_id.is_some() || body.placement_id.is_some() {
            return Err(ApiError::bad(
                "model_id/placement_id apply only to a separately authorized model_text task",
            ));
        }
        if body.provider.is_some() || body.model.is_some() {
            return Err(ApiError::bad(
                "provider/model fields are only valid on a separately granted model_text task",
            ));
        }
        None
    };
    let goal = body
        .objective
        .as_ref()
        .or(body.goal.as_ref())
        .cloned()
        .unwrap_or_default();
    if goal.is_empty() || goal.len() > 16000 {
        return Err(ApiError::bad("Explicit objective required"));
    } // Grant permission `read|write` is separately checked against Ticket kind below;
      // the stored operation list is not a TicketKind string alias.
    let grant_id = if let Some(grant) = body.grant_id.as_ref() {
        grant.clone()
    } else {
        let permission = match kind {
            "read_summary" | "model_descriptor" => "read",
            "edit_file" => "write",
            _ => "invoke_text",
        };
        let selections=store.query("SELECT id,operations,project_id,revoked_at FROM grants WHERE project_id=?1 AND revoked_at IS NULL ORDER BY created_at DESC",[&body.project_id])?;
        let selected = selections.into_iter().find(|g| {
            g["operations"]
                .as_array()
                .is_some_and(|ops| ops.iter().any(|v| v.as_str() == Some(permission)))
        });
        selected
            .and_then(|g| g["id"].as_str().map(ToOwned::to_owned))
            .ok_or_else(|| {
                ApiError::denied(
                    "grant_required",
                    "No current Grant permits this task's project and permission.",
                )
            })?
    };
    let grant = store
        .get("grants", &grant_id)?
        .ok_or_else(|| ApiError::bad("Grant not found"))?;
    if grant["project_id"] != body.project_id || grant["revoked_at"] != Value::Null {
        return Err(ApiError::denied(
            "grant_scope",
            "Grant is revoked or belongs to another project",
        ));
    };
    let ops = grant["operations"]
        .as_array()
        .map(|ops| ops.iter().filter_map(Value::as_str).collect::<Vec<_>>())
        .unwrap_or_default();
    if !ops.contains(
        &(match kind {
            "read_summary" | "model_descriptor" => "read",
            "edit_file" => "write",
            _ => "invoke_text",
        }),
    ) {
        return Err(ApiError::denied(
            "operation_scope",
            "Grant does not permit this operation",
        ));
    }
    let model_resource = if let Some((provider, model)) = model_resource {
        let binding = model_binding_for(&store, &body, &grant)?;
        Some((provider, model, Some(binding)))
    } else {
        None
    };
    if project["mode"] == "read_only" && kind == "edit_file" {
        return Err(ApiError::denied(
            "read_only",
            "Project has no write authorization",
        ));
    }
    if let Some(node_id) = &body.node_id {
        if grant["node_id"] != "auto" && grant["node_id"].as_str() != Some(node_id.as_str()) {
            return Err(ApiError::denied(
                "placement_scope",
                "This Task selects a Node different from the Grant's authorized placement",
            ));
        }
    }
    if let Some(requested_worker) = &body.worker_id {
        if grant["worker_id"]
            .as_str()
            .filter(|id| !id.is_empty())
            .is_some_and(|authorized| authorized != requested_worker)
        {
            return Err(ApiError::denied(
                "worker_scope",
                "The requested Worker is not the Grant's authorized Worker scope",
            ));
        }
    }
    let wanted = body.node_id.or_else(|| {
        grant["node_id"]
            .as_str()
            .filter(|x| *x != "auto")
            .map(str::to_owned)
    });
    let nodes = store.list("nodes")?;
    let selected = nodes.into_iter().find(|n| {
        if n["revoked_at"] != Value::Null
            || wanted.as_ref().is_some_and(|target| n["id"] != *target)
        {
            return false;
        }
        if grant["installation_id"]
            .as_str()
            .is_some_and(|installation| {
                installation != "*"
                    && installation != n["installation_id"].as_str().unwrap_or_default()
            })
        {
            return false;
        }
        if wanted.is_some() {
            return true;
        }
        n["capabilities"].as_array().is_some_and(|c| {
            c.iter()
                .any(|v| v["ticket_kind"] == kind || v.as_str() == Some(&format!("file:{kind}")))
        })
    });
    let Some(_node) = selected else {
        return Err(ApiError::conflict("no_available_host","No authorized online Host currently supports this task; evidence shows capability, not a fabricated success"));
    };
    let gid = grant_id;
    let request = crate::maintenance::create_ticket(
        &mut store,
        &body.project_id,
        kind,
        &goal,
        &path.to_string_lossy(),
        body.content.as_deref(),
        &gid,
        wanted.as_deref(),
        body.worker_id.as_deref(),
        body.capability.as_deref(),
        model_resource,
        None,
        body.priority.unwrap_or(0),
    )?;
    let request = if let Some(policy) = &body.budget_policy {
        let ticket_id = request["id"]
            .as_str()
            .ok_or_else(|| ApiError::missing("New Ticket ID missing"))?;
        store.initialize_budget(ticket_id, policy)?;
        store.detail(ticket_id)?
    } else {
        request
    };
    state.work_changed.notify_waiters();
    state.work_changed.notify_one();
    Ok(Json(request))
}
pub(crate) fn create_ticket_from_source_event(
    store: &mut store::Store,
    body: TicketRequest,
) -> ApiResult<Json<Value>> {
    let event_id = crate::source_events::opaque(
        body.source_event_id.as_deref().unwrap_or_default(),
        "source_event_id",
    )?;
    if body.kind.as_deref() != Some("read_summary")
        || body.content.is_some()
        || body.provider.is_some()
        || body.model.is_some()
        || body.model_id.is_some()
        || body.placement_id.is_some()
        || body.priority.is_some()
        || body
            .capability
            .as_deref()
            .is_some_and(|capability| capability != "read_summary")
    {
        return Err(ApiError::denied("source_task_scope", "Only an actual project-file read_summary may be linked; no inline, model, write or capability override"));
    }
    let grant_id = body.grant_id.as_ref().ok_or_else(|| {
        ApiError::denied(
            "source_task_grant_required",
            "An explicit existing Grant is required",
        )
    })?;
    if body
        .objective
        .as_ref()
        .zip(body.goal.as_ref())
        .is_some_and(|(objective, goal)| objective != goal)
    {
        return Err(ApiError::denied(
            "source_task_identity_conflict",
            "Objective and goal must not contradict one another when provenance matters",
        ));
    }
    let objective = body
        .objective
        .as_ref()
        .or(body.goal.as_ref())
        .cloned()
        .unwrap_or_default();
    let path = safe_relative(body.relative_path.as_deref().ok_or_else(|| {
        ApiError::denied(
            "source_task_path_required",
            "The user must explicitly choose the authorized file; no implicit README selection",
        )
    })?)?;
    let event = crate::source_events::lookup_client_event(store, &event_id)?;
    if event["kind"] != "user_message" || event["content"] != objective {
        return Err(ApiError::conflict(
            "source_task_identity_conflict",
            "The requested objective must exactly match the immutable recorded user message",
        ));
    }
    let Some(node_id) = body.node_id.filter(|node| !node.is_empty()) else {
        return Err(ApiError::denied(
            "source_task_node_required",
            "Explicit physical Node selection is required; automatic placement cannot substitute",
        ));
    };
    let worker = body.worker_id.as_deref().unwrap_or("default");
    let event_digest = event["payload_digest"].as_str().ok_or_else(|| {
        ApiError::conflict(
            "source_task_identity_conflict",
            "Recorded event digest is missing",
        )
    })?;
    if event["task_ticket_id"].is_null() {
        let ticket_id = crate::id("tkt");
        let spec = crate::source_work::for_ticket(
            store, &body.project_id, "read_summary", &objective, &path.to_string_lossy(),
            &event_id, event_digest, &ticket_id,
            grant_id, &node_id, worker,
        ).map_err(|error| ApiError::denied("grant_scope", format!("Requires an exact current read Grant/Binding/Project/Node/Installation/Worker: {}", error)))?;
        let work = crate::maintenance::SourceWork {
            event_id: event_id.clone(),
            project: body.project_id.clone(),
            event_digest: event_digest.to_owned(),
            objective: objective.clone(),
            path: path.to_string_lossy().into_owned(),
            spec,
        };
        let task_digest = work.spec.digest.clone();
        let ticket = crate::maintenance::create_ticket(
            &mut *store, &body.project_id, "read_summary", &objective,
            &path.to_string_lossy(), None, grant_id, Some(&node_id), Some(worker), Some("read_summary"), None, Some(work), 0,
        ).map_err(|_| ApiError::denied("source_task_scope", "The frozen spec, physical capability or root authorization is unavailable or incompatible"))?;
        let ticket_id = ticket["id"].as_str().ok_or_else(|| {
            ApiError::conflict("source_task_identity_conflict", "New Ticket ID missing")
        })?;
        if let Some(policy) = &body.budget_policy {
            store.initialize_budget(ticket_id, policy)?;
        }
        return Ok(Json(
            json!({"ticket":store.detail(ticket_id)?,"source_event_id":event["id"],"task_digest":task_digest,"duplicate":false,"task_created":true,"linked_existing_authorized_ticket":false}),
        ));
    }
    let spec = crate::source_events::validated_replay_spec(store, &event)?;
    if spec["grant_id"] != *grant_id
        || spec["node_id"] != node_id
        || spec["worker_id"] != worker
        || spec["project_id"] != body.project_id
        || spec["relative_path"] != json!(path.to_string_lossy())
    {
        return Err(ApiError::conflict("source_task_rebind", "The event and its immutable work specification cannot be rebound to a different Ticket"));
    }
    let existing =
        store.detail(event["task_ticket_id"].as_str().ok_or_else(|| {
            ApiError::conflict("source_task_rebind", "Created Ticket ID missing")
        })?)?;
    if body.budget_policy.as_ref().is_some_and(|policy| {
        existing["budget"] != serde_json::to_value(policy).unwrap_or(Value::Null)
    }) {
        return Err(ApiError::conflict(
            "source_task_budget_conflict",
            "A replayed Source task cannot silently change its authoritative budget",
        ));
    }
    Ok(Json(
        json!({"ticket":existing,"source_event_id":event["id"],"task_digest":spec["digest"],"duplicate":true,"task_created":false,"linked_existing_authorized_ticket":true}),
    ))
}

pub(crate) fn model_binding_for(
    store: &store::Store,
    request: &TicketRequest,
    invocation: &Value,
) -> Result<Value, ApiError> {
    let model_id = request.model_id.as_deref().ok_or_else(|| {
        ApiError::denied(
            "model_binding_required",
            "A registered model and its current placement are required",
        )
    })?;
    let placement_id = request.placement_id.as_deref().ok_or_else(|| {
        ApiError::denied(
            "model_binding_required",
            "A registered model and its current placement are required",
        )
    })?;
    let model = store
        .query("SELECT * FROM models WHERE id=?1", [model_id])?
        .into_iter()
        .next()
        .ok_or_else(|| {
            ApiError::denied(
                "model_binding_required",
                "The registered model reference is unknown",
            )
        })?;
    if model["status"] != "registered" {
        return Err(ApiError::denied(
            "model_retired",
            "Only a registered model can bind a new invocation",
        ));
    }
    let field = |key: &str| -> Result<&str, ApiError> {
        let value = model[key].as_str().unwrap_or_default();
        if !value.is_empty()
            && value.len() <= 128
            && value
                .chars()
                .all(|c| c.is_ascii_alphanumeric() || matches!(c, '_' | '-' | '.' | ':'))
        {
            Ok(value)
        } else {
            Err(ApiError::denied(
                "model_binding_scope",
                "Model source identity must be bounded and present",
            ))
        }
    };
    let (node_id, installation_id, worker_id) = (
        field("node_id")?,
        field("installation_id")?,
        field("worker_id")?,
    );
    let project_id = field("project_id")?;
    let source_ticket_id = field("source_ticket_id")?;
    let source_artifact_id = field("source_artifact_id")?;
    let placement_sha256 = field("descriptor_sha256")?;
    let source_assignment_digest = field("assignment_digest")?;
    let project = field("project_id")?.to_owned();
    if request.project_id != project
        || invocation["project_id"] != project
        || invocation["node_id"] != node_id
        || invocation["installation_id"] != installation_id
        || invocation["worker_id"] != worker_id
        || request
            .node_id
            .as_deref()
            .is_some_and(|node| node != node_id)
        || request
            .worker_id
            .as_deref()
            .is_some_and(|worker| worker != worker_id)
    {
        return Err(ApiError::denied(
            "model_binding_scope",
            "Invocation must use the exact registered node, installation, Worker and project",
        ));
    }
    let approval = store.query(
        "SELECT * FROM model_placement_authorizations WHERE model_id=?1 AND project_id=?2 AND node_id=?3 AND installation_id=?4 AND worker_id=?5 AND reviewed_model_digest=?6",
        params![model_id, project_id, node_id, installation_id, worker_id, placement_sha256],
    )?.into_iter().next().ok_or_else(|| ApiError::denied("current_placement_approval", "No current approval matches this immutable registered model"))?;
    let placement_grant = store
        .get("grants", approval["grant_id"].as_str().unwrap_or_default())?
        .ok_or_else(|| {
            ApiError::denied(
                "current_placement_approval",
                "Placement Grant no longer exists",
            )
        })?;
    let place_grant_id = placement_grant["id"].as_str().unwrap_or_default();
    if approval["grant_digest"] != placement_grant["digest"]
        || approval["binding_id"] != placement_grant["project_binding_id"]
        || placement_grant["revoked_at"] != Value::Null
        || placement_grant["project_id"] != project_id
        || placement_grant["node_id"] != node_id
        || placement_grant["installation_id"] != installation_id
        || placement_grant["worker_id"] != worker_id
        || place_grant_id == invocation["id"].as_str().unwrap_or_default()
        || !placement_grant["operations"]
            .as_array()
            .is_some_and(|ops| ops.contains(&json!("place_model")))
        || approval["accepted_state"] != "approved_for_placement"
        || !invocation["revoked_at"].is_null()
        || !invocation["operations"]
            .as_array()
            .is_some_and(|ops| ops.len() == 1 && ops[0] == "invoke_text")
    {
        return Err(ApiError::denied("current_placement_approval", "A distinct current place_model Grant and matching root approval must accompany invoke_text authority"));
    }
    let placement = store.query(
        "SELECT id,model_id,node_id,location,status FROM model_placements WHERE id=?1 AND model_id=?2 AND grant_id=?3 AND binding_id=?4 AND node_id=?5 AND status='approved_for_placement'",
        params![placement_id, model_id, place_grant_id, approval["binding_id"].as_str().unwrap_or_default(), node_id],
    )?.into_iter().next().ok_or_else(|| ApiError::denied("current_placement", "A matching existing placement receipt is required"))?;
    if placement["location"] != "local_only" {
        return Err(ApiError::denied(
            "model_placement_scope",
            "Only the exact local placement receipt can bind this fixture",
        ));
    }
    crate::model_registry::verify_current_adapter_observation_for_route(
        store,
        node_id,
        installation_id,
        worker_id,
        invocation,
        request.provider.as_deref().unwrap_or_default(),
        request.model.as_deref().unwrap_or_default(),
    )?;
    Ok(json!({
        "schema":"loom.model-binding.v1",
        "model_id":model_id, "placement_id":placement_id, "placement_sha256":placement_sha256,
        "source_artifact_id":source_artifact_id, "source_ticket_id":source_ticket_id,
        "source_assignment_digest":source_assignment_digest,
        "placement_grant_id":place_grant_id, "placement_grant_digest":placement_grant["digest"],
        "node_id":node_id, "project_id":project_id, "worker_id":worker_id,
        "installation_id":installation_id
    }))
}
pub(crate) async fn cancel(
    AppState(state): AppState<Arc<State>>,
    axum::extract::Path(ticket): axum::extract::Path<String>,
) -> ApiResult<Json<Value>> {
    let status;
    let outcome;
    {
        let store = state.lock()?;
        outcome = crate::maintenance::cancel(&store, &ticket)?;
        status = store
            .get("tickets", &ticket)?
            .and_then(|row| row["status"].as_str().map(ToOwned::to_owned))
            .ok_or_else(|| ApiError::missing("ticket not found"))?;
    }
    if outcome.changed {
        state.work_changed.notify_waiters();
        state.work_changed.notify_one();
    }
    Ok(Json(
        json!({"ticket_id":ticket,"status":status,"stop_intent":"persistent","duplicate":outcome.duplicate,"changed":outcome.changed,"outcome_if_effect_started":"reconciliation_required"}),
    ))
}
pub(crate) async fn retry(
    AppState(state): AppState<Arc<State>>,
    axum::extract::Path(ticket): axum::extract::Path<String>,
) -> ApiResult<Json<Value>> {
    let store = state.lock()?;
    let current = store
        .get("tickets", &ticket)?
        .ok_or_else(|| ApiError::missing("Ticket not found"))?;
    if current["status"] == "budget_exceeded" && !current["budget_reason"].is_null() {
        return Err(ApiError::conflict(
            "budget_extension_required",
            "Budget exhaustion is not an ordinary failed Ticket; extend explicitly before an explicit retry",
        ));
    }
    crate::maintenance::retry(&store, &ticket)?;
    Ok(Json(store.detail(&ticket)?))
}
pub(crate) async fn approval(
    AppState(state): AppState<Arc<State>>,
    axum::extract::Path(ticket): axum::extract::Path<String>,
    Json(body): Json<Value>,
) -> ApiResult<Json<Value>> {
    let decision = body["decision"]
        .as_str()
        .ok_or_else(|| ApiError::bad("decision needed"))?;
    if !matches!(decision, "approve" | "reject") {
        return Err(ApiError::bad("approve/reject"));
    };
    let approval_id = required(&body, "approval_id", 160)?;
    let reason = required(&body, "reason", 1000)?.trim();
    let store = state.lock()?;
    let t = store
        .get("tickets", &ticket)?
        .ok_or_else(|| ApiError::missing("ticket not found"))?;
    if t["status"] != "waiting_approval" {
        return Err(ApiError::conflict(
            "approval_not_pending",
            "Task is not awaiting approval",
        ));
    }
    let context = crate::maintenance::ApprovalContext {
        approval_id,
        reason,
    };
    match decision {
        "approve" => crate::maintenance::approve_ticket(&store, &ticket, context)?,
        "reject" => crate::maintenance::reject_ticket(&store, &ticket, context)?,
        _ => unreachable!("decision was validated above"),
    }
    Ok(Json(store.detail(&ticket)?))
}
