use crate::api::*;
use axum::extract::State as AppState;
use axum::http::StatusCode;
use axum::Json;
use rusqlite::params;
use serde::Deserialize;
use serde_json::{json, Value};

#[derive(Deserialize)]
pub(crate) struct PreferenceQuery {
    pub(crate) ticket_id: Option<String>,
}
pub(crate) async fn preference(
    AppState(state): AppState<Arc<State>>,
    axum::extract::Query(query): axum::extract::Query<PreferenceQuery>,
) -> ApiResult<Json<Value>> {
    let store = state.lock()?;
    let Some(ticket) = query.ticket_id else {
        return Ok(Json(json!({
            "scope":"global",
            "ticket_id":null,
            "has_override":false,
            "expanded":store.setting("global_expanded")==Some("true".into()),
            "sender_filter":null,
        })));
    };
    if ticket.trim().is_empty() || ticket.len() > 160 || ticket.chars().any(|c| c.is_control()) {
        return Err(ApiError::bad(
            "A bounded exact Ticket ID is required for preference filtering",
        ));
    }
    if let Some(mut reply) = store
        .query("SELECT * FROM preferences WHERE ticket_id=?1", [&ticket])?
        .into_iter()
        .next()
    {
        reply["scope"] = json!("ticket");
        reply["has_override"] = json!(true);
        return Ok(Json(reply));
    }
    Ok(Json(json!({
        "scope":"ticket",
        "ticket_id":ticket,
        "has_override":false,
        "expanded":store.setting("global_expanded")==Some("true".into()),
        "sender_filter":null,
    })))
}
pub(crate) fn parse_sender_filter(body: &Value) -> ApiResult<Option<&str>> {
    let Some(value) = body.get("sender_filter") else {
        return Ok(None);
    };
    if value.is_null() {
        return Ok(None);
    }
    let Some(value) = value.as_str() else {
        return Err(ApiError::bad(
            "sender_filter must be null or a bounded non-empty string",
        ));
    };
    if value.is_empty()
        || value.trim().is_empty()
        || value.len() > 160
        || value.chars().any(char::is_control)
    {
        return Err(ApiError::bad(
            "sender_filter must be null or a bounded non-empty string",
        ));
    }
    Ok(Some(value))
}

pub(crate) async fn update_preference(
    AppState(state): AppState<Arc<State>>,
    axum::extract::Query(query): axum::extract::Query<PreferenceQuery>,
    Json(body): Json<Value>,
) -> ApiResult<Json<Value>> {
    let expanded = body["expanded"]
        .as_bool()
        .ok_or_else(|| ApiError::bad("expanded must be boolean"))?;
    let sender_filter = parse_sender_filter(&body)?;
    let store = state.lock()?;
    if query.ticket_id.is_none() && sender_filter.is_some() {
        return Err(ApiError::bad(
            "Sender filtering requires an exact Ticket scope; only global expansion is supported",
        ));
    }
    if let Some(ticket) = query.ticket_id {
        if store.get("tickets", &ticket)?.is_none() {
            return Err(ApiError::missing("ticket unknown"));
        };
        store.conn().execute("INSERT INTO preferences(ticket_id,expanded,sender_filter,updated_at) VALUES(?1,?2,?3,?4) ON CONFLICT(ticket_id) DO UPDATE SET expanded=excluded.expanded,sender_filter=excluded.sender_filter,updated_at=excluded.updated_at",params![ticket,expanded as i64,sender_filter,now()])?;
    } else {
        store.set_setting("global_expanded", if expanded { "true" } else { "false" })?;
    }
    Ok(Json(
        json!({"changed_only_display":true,"expanded":expanded}),
    ))
}
pub(crate) async fn memories(
    AppState(state): AppState<Arc<State>>,
    query: Result<axum::extract::Query<ListQuery>, axum::extract::rejection::QueryRejection>,
) -> ApiResult<Json<Value>> {
    let query = query
        .map_err(|_| {
            ApiError::bad("Memory pagination accepts integer limit and server-issued cursor")
        })?
        .0;
    if query.ticket_id.is_some() {
        return Err(ApiError::bad(
            "Memory pagination accepts only limit and cursor",
        ));
    }
    Ok(list_response(
        "memories",
        state
            .lock()?
            .page("memories", query.limit, query.cursor.as_deref())?,
    ))
}
pub(crate) async fn create_memory(
    AppState(state): AppState<Arc<State>>,
    Json(body): Json<Value>,
) -> ApiResult<Json<Value>> {
    let content = required(&body, "content", 8000)?;
    let scope = body["scope"].as_str().unwrap_or("project");
    if !matches!(scope, "project" | "user" | "worker" | "host") {
        return Err(ApiError::bad("Memory scope"));
    }
    let project = body["project_id"].as_str();
    let id = id("memory");
    let store = state.lock()?;
    if scope == "project"
        && (project.is_none() || store.get("projects", project.unwrap())?.is_none())
    {
        return Err(ApiError::bad(
            "Project memory must have an explicit valid project",
        ));
    }
    // An explicit origin reference is a persisted relationship, not a freeform UI label.
    // A missing source remains valid for an independent user-saved preference;
    // validating provenance does not grant any execution authority over that Ticket.
    let source_ticket_id = match body.get("source_ticket_id") {
        None | Some(Value::Null) => None,
        Some(_) => Some(required(&body, "source_ticket_id", 160)?),
    };
    if let Some(source) = source_ticket_id {
        let ticket = store
            .get("tickets", source)?
            .ok_or_else(|| ApiError::missing("Source Ticket not found"))?;
        let source_project = ticket["project_id"].as_str();
        if (scope == "project" || project.is_some()) && source_project != project {
            return Err(ApiError::bad(
                "Memory source Ticket belongs to another project, not this Memory",
            ));
        }
    }
    store.conn().execute("BEGIN IMMEDIATE", [])?;
    let result = (|| -> ApiResult<Value> {
        store.conn().execute("INSERT INTO memories(id,project_id,content,scope,version,created_at,updated_at,source_ticket_id) VALUES(?1,?2,?3,?4,1,?5,?5,?6)", params![id, project, content, scope, now(), source_ticket_id])?;
        // Memory creation and its auditable fact must never split apart.
        store.audit(
            source_ticket_id,
            "client",
            "memory.explicit_saved",
            &json!({"memory_id":id,"scope":scope}),
        )?;
        Ok(json!({"id":id,"content":content,"scope":scope,"version":1,"grant_created":false}))
    })();
    match result {
        Ok(body) => {
            store.conn().execute("COMMIT", [])?;
            Ok(Json(body))
        }
        Err(error) => {
            store.conn().execute("ROLLBACK", [])?;
            Err(error)
        }
    }
}
pub(crate) async fn edit_memory(
    AppState(state): AppState<Arc<State>>,
    axum::extract::Path(memory): axum::extract::Path<String>,
    Json(body): Json<Value>,
) -> ApiResult<Json<Value>> {
    let content = required(&body, "content", 8000)?;
    let scope = body["scope"].as_str();
    if scope.is_some_and(|value| !matches!(value, "project" | "user" | "worker" | "host")) {
        return Err(ApiError::bad("Memory scope must be explicit and supported"));
    }
    let project_id = body["project_id"].as_str();
    let store = state.lock()?;
    if let Some(project) = project_id {
        if store.get("projects", project)?.is_none() {
            return Err(ApiError::missing("Memory scope project not found"));
        }
    }
    store.conn().execute("BEGIN IMMEDIATE", [])?;
    let result = (|| -> ApiResult<Value> {
        let existing = store
            .get("memories", &memory)?
            .ok_or_else(|| ApiError::missing("Memory not found"))?;
        let scope_sql = scope.unwrap_or_else(|| existing["scope"].as_str().unwrap_or("project"));
        let project_sql = if scope == Some("project") || (scope.is_none() && project_id.is_some()) {
            project_id
        } else if scope.is_none() || scope == existing["scope"].as_str() {
            // A scope-local edit, especially user -> user, preserves its
            // existing project relation. Only a real scope conversion clears it.
            project_id.or_else(|| existing["project_id"].as_str())
        } else {
            None
        };
        let previous_version = existing["version"]
            .as_i64()
            .filter(|version| *version > 0)
            .ok_or_else(|| {
                ApiError::conflict("invalid_memory_version", "Stored Memory version is invalid")
            })?;
        let content_changed = existing["content"].as_str() != Some(content);
        let project_changed = existing["project_id"].as_str() != project_sql;
        let source_ticket_id = existing["source_ticket_id"].as_str();
        let previous_scope = existing["scope"].clone();
        let updated_at = now();
        if store.conn().execute(
            "UPDATE memories SET content=?1,project_id=?2,scope=?3,version=version+1,updated_at=?4 WHERE id=?5",
            params![content, project_sql, scope_sql, updated_at, memory],
        )? != 1
        {
            return Err(ApiError::missing("Memory not found"));
        }
        let persisted = store
            .get("memories", &memory)?
            .ok_or_else(|| ApiError::missing("Memory not found"))?;
        if persisted["version"].as_i64() != Some(previous_version + 1)
            || persisted["content"].as_str() != Some(content)
            || persisted["scope"].as_str() != Some(scope_sql)
            || persisted["project_id"].as_str() != project_sql
            || persisted["updated_at"].as_str() != Some(updated_at.as_str())
            || persisted["source_ticket_id"].as_str() != source_ticket_id
        {
            return Err(ApiError::new(
                StatusCode::INTERNAL_SERVER_ERROR,
                "memory_update_verification_failed",
                "Updated Memory did not match its committed audit evidence; changes were rolled back.",
            ));
        }
        store
            .audit(
                source_ticket_id,
                "client",
                "memory.explicit_updated",
                &json!({
                    "memory_id":memory,
                    "previous_scope":previous_scope,
                    "scope":scope_sql,
                    "previous_version":previous_version,
                    "version":previous_version+1,
                    "content_changed":content_changed,
                    "project_changed":project_changed,
                    "authority_changed":false,
                    "origin_preserved":true,
                    "client_reason":"explicit_memory_edit",
                }),
            )
            .map_err(|_| {
                ApiError::new(
                    StatusCode::INTERNAL_SERVER_ERROR,
                    "audit_write_failed",
                    "Memory audit could not be written; the Memory update was rolled back.",
                )
            })?;
        Ok(persisted)
    })();
    let persisted = match result {
        Ok(persisted) => persisted,
        Err(error) => {
            store.conn().execute("ROLLBACK", [])?;
            return Err(error);
        }
    };
    if let Err(error) = store.conn().execute("COMMIT", []) {
        store.conn().execute("ROLLBACK", [])?;
        return Err(error.into());
    }
    Ok(Json(json!({"updated":true,"memory":persisted})))
}
pub(crate) async fn delete_memory(
    AppState(state): AppState<Arc<State>>,
    axum::extract::Path(memory): axum::extract::Path<String>,
) -> ApiResult<Json<Value>> {
    let store = state.lock()?;
    if let Some(withdrawn) = crate::maintenance::delete_linked_memory(&store, &memory)? {
        return Ok(Json(withdrawn));
    }
    store.conn().execute("BEGIN IMMEDIATE", [])?;
    let result = (|| -> ApiResult<()> {
        let existing = store
            .get("memories", &memory)?
            .ok_or_else(|| ApiError::missing("Memory not found"))?;
        if store
            .conn()
            .execute("DELETE FROM memories WHERE id=?1", [&memory])?
            != 1
        {
            return Err(ApiError::missing("Memory not found"));
        }
        store
            .audit(
                existing["source_ticket_id"].as_str(),
                "client",
                "memory.explicit_deleted",
                &json!({
                    "memory_id":memory,
                    "previous_scope":existing["scope"],
                    "authority_changed":false,
                    "candidate_withdrawal":false,
                }),
            )
            .map_err(|_| {
                ApiError::new(
                    StatusCode::INTERNAL_SERVER_ERROR,
                    "audit_write_failed",
                    "Memory audit could not be written; the Memory deletion was rolled back.",
                )
            })?;
        Ok(())
    })();
    if let Err(error) = result {
        store.conn().execute("ROLLBACK", [])?;
        return Err(error);
    }
    if let Err(error) = store.conn().execute("COMMIT", []) {
        store.conn().execute("ROLLBACK", [])?;
        return Err(error.into());
    }
    Ok(Json(
        json!({"deleted":true,"grants_changed":false,"authority_changed":false}),
    ))
}
pub(crate) async fn candidates(AppState(state): AppState<Arc<State>>) -> ApiResult<Json<Value>> {
    let store = state.lock()?;
    let rows = store.query("SELECT c.*,cm.memory_id AS derived_memory_id FROM candidates AS c LEFT JOIN candidate_memory_links AS cm ON cm.candidate_id=c.id ORDER BY c.created_at DESC", [])?;
    let replay_proof = crate::skill_replay::list(&store)?;
    Ok(Json(
        json!({"candidates":rows,"skill_replays":replay_proof["skill_replays"],"skills":replay_proof["skills"],
                "policy":"Observations are not permanent Memory or a Grant; Skill proof is bounded exact deterministic read_summary only, never standing execution authority."}
        ),
    ))
}
pub(crate) async fn create_candidate(
    AppState(state): AppState<Arc<State>>,
    Json(body): Json<Value>,
) -> ApiResult<Json<Value>> {
    let store = state.lock()?;
    Ok(Json(crate::maintenance::observation_candidate(
        &store, &body,
    )?))
}
pub(crate) async fn review_candidate(
    AppState(state): AppState<Arc<State>>,
    axum::extract::Path(candidate): axum::extract::Path<String>,
    Json(body): Json<Value>,
) -> ApiResult<Json<Value>> {
    let store = state.lock()?;
    Ok(Json(crate::maintenance::review_candidate(
        &store, &candidate, &body,
    )?))
}

pub(crate) async fn skill_replay_start(
    AppState(state): AppState<Arc<State>>,
    axum::extract::Path(candidate): axum::extract::Path<String>,
    Json(body): Json<Value>,
) -> ApiResult<Json<Value>> {
    let mut store = state.lock()?;
    Ok(Json(crate::skill_replay::create_or_get(
        &mut store, &candidate, &body,
    )?))
}

pub(crate) async fn skill_replay(
    AppState(state): AppState<Arc<State>>,
    axum::extract::Path(candidate): axum::extract::Path<String>,
) -> ApiResult<Json<Value>> {
    let store = state.lock()?;
    Ok(Json(crate::skill_replay::present(&store, &candidate)?))
}
