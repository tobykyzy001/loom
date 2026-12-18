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
const MEMORY_CATEGORIES: [&str; 4] = ["preference", "fact", "project_rule", "workflow"];
const MEMORY_SCOPES: [&str; 2] = ["project", "user"];

fn validate_memory_category(body: &Value) -> ApiResult<Option<String>> {
    let Some(value) = body.get("category") else {
        return Ok(None);
    };
    if value.is_null() {
        return Ok(None);
    }
    let Some(category) = value.as_str() else {
        return Err(ApiError::bad("Memory category must be a string"));
    };
    if !MEMORY_CATEGORIES.contains(&category) {
        return Err(ApiError::bad(
            "Memory category must be preference, fact, project_rule or workflow",
        ));
    }
    Ok(Some(category.to_owned()))
}

fn validate_memory_title(body: &Value) -> ApiResult<Option<String>> {
    let Some(value) = body.get("title") else {
        return Ok(None);
    };
    if value.is_null() {
        return Ok(Some(String::new()));
    }
    let Some(title) = value.as_str() else {
        return Err(ApiError::bad("Memory title must be a string"));
    };
    let trimmed = title.trim();
    if trimmed.chars().count() > 160 {
        return Err(ApiError::bad("Memory title must be at most 160 characters"));
    }
    if trimmed.chars().any(char::is_control) {
        return Err(ApiError::bad(
            "Memory title must not contain control characters",
        ));
    }
    Ok(Some(trimmed.to_owned()))
}

fn validate_memory_enabled(body: &Value) -> ApiResult<Option<bool>> {
    let Some(value) = body.get("enabled") else {
        return Ok(None);
    };
    if value.is_null() {
        return Ok(None);
    }
    let Some(enabled) = value.as_bool() else {
        return Err(ApiError::bad("Memory enabled must be a boolean"));
    };
    Ok(Some(enabled))
}

fn validate_memory_tags_field(body: &Value) -> ApiResult<Option<Vec<String>>> {
    let Some(value) = body.get("tags") else {
        return Ok(None);
    };
    if value.is_null() {
        return Ok(Some(Vec::new()));
    }
    store::validate_memory_tags(value)
        .map(Some)
        .map_err(|error| ApiError::bad(error.to_string()))
}

pub(crate) fn memory_row_for_api(store: &store::Store, memory_id: &str) -> ApiResult<Value> {
    let row = store
        .query("SELECT rowid,* FROM memories WHERE id=?1", [memory_id])?
        .into_iter()
        .next()
        .ok_or_else(|| ApiError::missing("Memory not found"))?;
    let mut row = row;
    if let Value::Object(ref mut fields) = row {
        fields.remove("rowid");
    }
    Ok(store::memory_public_projection(row))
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
    let category = validate_memory_category(&body)?.unwrap_or_else(|| "preference".to_owned());
    let title = validate_memory_title(&body)?.unwrap_or_default();
    let tags = validate_memory_tags_field(&body)?.unwrap_or_default();
    let enabled = validate_memory_enabled(&body)?.unwrap_or(true);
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
    let tags_json = serde_json::to_string(&tags)?;
    let at = now();
    store.conn().execute("BEGIN IMMEDIATE", [])?;
    let result = (|| -> ApiResult<Value> {
        store.conn().execute("INSERT INTO memories(id,project_id,content,scope,version,created_at,updated_at,source_ticket_id,category,title,tags_json,enabled) VALUES(?1,?2,?3,?4,1,?5,?5,?6,?7,?8,?9,?10)", params![id, project, content, scope, at, source_ticket_id, category, title, tags_json, enabled as i64])?;
        // Memory creation and its auditable fact must never split apart.
        store.audit(
            source_ticket_id,
            "client",
            "memory.explicit_saved",
            &json!({"memory_id":id,"scope":scope,"category":category,"enabled":enabled}),
        )?;
        Ok(json!({
            "id":id,"project_id":project,"content":content,"scope":scope,"version":1,
            "category":category,"title":title,"tags":tags,"enabled":enabled,"last_used_at":null,
            "created_at":at,"updated_at":at,"source_ticket_id":source_ticket_id,
            "grant_created":false
        }))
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
    let has_content = body.get("content").is_some_and(|value| !value.is_null());
    let enabled = validate_memory_enabled(&body)?;
    if !has_content && enabled.is_none() {
        return Err(ApiError::bad("Memory edit requires content or enabled"));
    }
    let content = if has_content {
        Some(required(&body, "content", 8000)?)
    } else {
        None
    };
    let category = validate_memory_category(&body)?;
    let title = validate_memory_title(&body)?;
    let tags = validate_memory_tags_field(&body)?;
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
        let content_sql =
            content.unwrap_or_else(|| existing["content"].as_str().unwrap_or_default());
        let category_sql = category.unwrap_or_else(|| {
            existing["category"]
                .as_str()
                .unwrap_or("preference")
                .to_owned()
        });
        let title_sql =
            title.unwrap_or_else(|| existing["title"].as_str().unwrap_or_default().to_owned());
        let tags_json_sql = match tags {
            Some(tags) => serde_json::to_string(&tags)?,
            None => serde_json::to_string(
                &existing
                    .get("tags")
                    .and_then(Value::as_array)
                    .map(|items| {
                        items
                            .iter()
                            .filter_map(|item| item.as_str().map(str::to_owned))
                            .collect::<Vec<_>>()
                    })
                    .unwrap_or_default(),
            )?,
        };
        let enabled_sql = enabled.unwrap_or_else(|| existing["enabled"].as_bool().unwrap_or(true));
        let content_changed = existing["content"].as_str() != Some(content_sql);
        let project_changed = existing["project_id"].as_str() != project_sql;
        let source_ticket_id = existing["source_ticket_id"].as_str();
        let previous_scope = existing["scope"].clone();
        let updated_at = now();
        if store.conn().execute(
            "UPDATE memories SET content=?1,project_id=?2,scope=?3,version=version+1,updated_at=?4,category=?5,title=?6,tags_json=?7,enabled=?8 WHERE id=?9",
            params![content_sql, project_sql, scope_sql, updated_at, category_sql, title_sql, tags_json_sql, enabled_sql as i64, memory],
        )? != 1
        {
            return Err(ApiError::missing("Memory not found"));
        }
        let persisted = store
            .get("memories", &memory)?
            .ok_or_else(|| ApiError::missing("Memory not found"))?;
        if persisted["version"].as_i64() != Some(previous_version + 1)
            || persisted["content"].as_str() != Some(content_sql)
            || persisted["scope"].as_str() != Some(scope_sql)
            || persisted["project_id"].as_str() != project_sql
            || persisted["updated_at"].as_str() != Some(updated_at.as_str())
            || persisted["source_ticket_id"].as_str() != source_ticket_id
            || persisted["category"].as_str() != Some(category_sql.as_str())
            || persisted["title"].as_str() != Some(title_sql.as_str())
            || persisted["enabled"].as_bool() != Some(enabled_sql)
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
                    "category":category_sql,
                    "enabled":enabled_sql,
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
        // Accepted suggestions keep a nullable reference to the Memory they
        // produced. Detach that reference inside the same transaction so the
        // foreign key never blocks an explicit deletion of a confirmed Memory.
        store.conn().execute(
            "UPDATE memory_suggestions SET memory_id=NULL,updated_at=?1 WHERE memory_id=?2",
            params![now(), &memory],
        )?;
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
#[derive(Deserialize)]
pub(crate) struct MemorySuggestionQuery {
    pub(crate) status: Option<String>,
    pub(crate) conversation_id: Option<String>,
}

pub(crate) async fn list_memory_suggestions(
    AppState(state): AppState<Arc<State>>,
    axum::extract::Query(query): axum::extract::Query<MemorySuggestionQuery>,
) -> ApiResult<Json<Value>> {
    let status = query.status.as_deref().unwrap_or("all");
    if !matches!(status, "pending" | "accepted" | "dismissed" | "all") {
        return Err(ApiError::bad(
            "status must be pending, accepted, dismissed or all",
        ));
    }
    if let Some(conversation) = &query.conversation_id {
        if conversation.trim().is_empty()
            || conversation.len() > 160
            || conversation.chars().any(char::is_control)
        {
            return Err(ApiError::bad("conversation_id must be a bounded ID"));
        }
    }
    let store = state.lock()?;
    let rows = match (status, query.conversation_id.as_deref()) {
        ("all", None) => store.query(
            "SELECT * FROM memory_suggestions ORDER BY created_at DESC,id DESC LIMIT 500",
            [],
        )?,
        ("all", Some(conversation)) => store.query(
            "SELECT * FROM memory_suggestions WHERE conversation_id=?1 ORDER BY created_at DESC,id DESC LIMIT 500",
            [conversation],
        )?,
        (status, None) => store.query(
            "SELECT * FROM memory_suggestions WHERE status=?1 ORDER BY created_at DESC,id DESC LIMIT 500",
            [status],
        )?,
        (status, Some(conversation)) => store.query(
            "SELECT * FROM memory_suggestions WHERE status=?1 AND conversation_id=?2 ORDER BY created_at DESC,id DESC LIMIT 500",
            rusqlite::params![status, conversation],
        )?,
    };
    let suggestions = rows
        .into_iter()
        .map(store::memory_suggestion_public_projection)
        .collect::<Vec<_>>();
    Ok(Json(json!({"suggestions": suggestions})))
}

fn suggestion_by_id(store: &store::Store, suggestion: &str) -> ApiResult<Value> {
    store
        .query("SELECT * FROM memory_suggestions WHERE id=?1", [suggestion])?
        .into_iter()
        .next()
        .map(store::memory_suggestion_public_projection)
        .ok_or_else(|| ApiError::missing("Memory suggestion not found"))
}

pub(crate) async fn accept_memory_suggestion(
    AppState(state): AppState<Arc<State>>,
    axum::extract::Path(suggestion): axum::extract::Path<String>,
    Json(body): Json<Value>,
) -> ApiResult<Json<Value>> {
    // Optional overrides: everything omitted keeps the proposal's value. The
    // same strict rules as explicit Memory writes apply to effective values.
    let content_override = match body.get("content") {
        None | Some(Value::Null) => None,
        Some(_) => Some(required(&body, "content", 8000)?.to_owned()),
    };
    let title_override = validate_memory_title(&body)?;
    let category_override = validate_memory_category(&body)?;
    let tags_override = validate_memory_tags_field(&body)?;
    let scope_override = match body.get("scope") {
        None | Some(Value::Null) => None,
        Some(Value::String(scope)) if MEMORY_SCOPES.contains(&scope.as_str()) => {
            Some(scope.clone())
        }
        Some(_) => return Err(ApiError::bad("Suggestion scope must be user or project")),
    };
    let project_override = match body.get("project_id") {
        None | Some(Value::Null) => None,
        Some(Value::String(project)) if !project.trim().is_empty() && project.len() <= 160 => {
            Some(project.clone())
        }
        Some(_) => {
            return Err(ApiError::bad(
                "project_id must be a bounded registered Project ID",
            ))
        }
    };
    let store = state.lock()?;
    store.conn().execute("BEGIN IMMEDIATE", [])?;
    let result = (|| -> ApiResult<Value> {
        let existing = store
            .query(
                "SELECT * FROM memory_suggestions WHERE id=?1",
                [&suggestion],
            )?
            .into_iter()
            .next()
            .ok_or_else(|| ApiError::missing("Memory suggestion not found"))?;
        if existing["status"] != "pending" {
            return Err(ApiError::conflict(
                "suggestion_not_pending",
                "Only a pending Memory suggestion can be accepted",
            ));
        }
        let scope = scope_override
            .or_else(|| existing["scope"].as_str().map(str::to_owned))
            .unwrap_or_else(|| "user".to_owned());
        let project_id = if scope == "project" {
            project_override.or_else(|| existing["project_id"].as_str().map(str::to_owned))
        } else {
            None
        };
        if scope == "project" {
            let Some(project) = project_id.as_deref() else {
                return Err(ApiError::bad(
                    "Project memory must have an explicit valid project",
                ));
            };
            if store.get("projects", project)?.is_none() {
                return Err(ApiError::missing("Suggestion scope project not found"));
            }
        }
        let content = content_override
            .unwrap_or_else(|| existing["content"].as_str().unwrap_or_default().to_owned());
        let category = category_override.unwrap_or_else(|| {
            existing["category"]
                .as_str()
                .unwrap_or("preference")
                .to_owned()
        });
        let title = title_override
            .unwrap_or_else(|| existing["title"].as_str().unwrap_or_default().to_owned());
        let tags = tags_override.unwrap_or_else(|| {
            store::memory_tags_from_json(existing.get("tags_json").unwrap_or(&Value::Null))
        });
        let tags_json = serde_json::to_string(&tags)?;
        let memory_id = id("memory");
        let at = now();
        store.conn().execute(
            "INSERT INTO memories(id,project_id,content,scope,version,created_at,updated_at,source_ticket_id,category,title,tags_json,enabled) VALUES(?1,?2,?3,?4,1,?5,?5,NULL,?6,?7,?8,1)",
            params![memory_id, project_id, content, scope, at, category, title, tags_json],
        )?;
        let changed = store.conn().execute(
            "UPDATE memory_suggestions SET status='accepted',memory_id=?1,content=?2,title=?3,category=?4,scope=?5,project_id=?6,tags_json=?7,updated_at=?8 WHERE id=?9 AND status='pending'",
            params![memory_id, content, title, category, scope, project_id, tags_json, at, suggestion],
        )?;
        if changed != 1 {
            return Err(ApiError::conflict(
                "suggestion_not_pending",
                "Only a pending Memory suggestion can be accepted",
            ));
        }
        store
            .audit(
                None,
                "client",
                "memory.suggestion_accepted",
                &json!({
                    "suggestion_id":suggestion,
                    "memory_id":memory_id,
                    "scope":scope,
                    "category":category,
                    "authority_changed":false,
                }),
            )
            .map_err(|_| {
                ApiError::new(
                    StatusCode::INTERNAL_SERVER_ERROR,
                    "audit_write_failed",
                    "Memory audit could not be written; accepting the suggestion was rolled back.",
                )
            })?;
        let memory = memory_row_for_api(&store, &memory_id)?;
        let updated = suggestion_by_id(&store, &suggestion)?;
        Ok(json!({
            "accepted":true,
            "memory":memory,
            "suggestion":updated,
            "grant_created":false,
        }))
    })();
    match result {
        Ok(value) => {
            store.conn().execute("COMMIT", [])?;
            Ok(Json(value))
        }
        Err(error) => {
            store.conn().execute("ROLLBACK", [])?;
            Err(error)
        }
    }
}

pub(crate) async fn dismiss_memory_suggestion(
    AppState(state): AppState<Arc<State>>,
    axum::extract::Path(suggestion): axum::extract::Path<String>,
) -> ApiResult<Json<Value>> {
    let store = state.lock()?;
    store.conn().execute("BEGIN IMMEDIATE", [])?;
    let result = (|| -> ApiResult<Value> {
        let existing = store
            .query(
                "SELECT * FROM memory_suggestions WHERE id=?1",
                [&suggestion],
            )?
            .into_iter()
            .next()
            .ok_or_else(|| ApiError::missing("Memory suggestion not found"))?;
        if existing["status"] != "pending" {
            return Err(ApiError::conflict(
                "suggestion_not_pending",
                "Only a pending Memory suggestion can be dismissed",
            ));
        }
        let changed = store.conn().execute(
            "UPDATE memory_suggestions SET status='dismissed',updated_at=?1 WHERE id=?2 AND status='pending'",
            params![now(), suggestion],
        )?;
        if changed != 1 {
            return Err(ApiError::conflict(
                "suggestion_not_pending",
                "Only a pending Memory suggestion can be dismissed",
            ));
        }
        store
            .audit(
                None,
                "client",
                "memory.suggestion_dismissed",
                &json!({"suggestion_id":suggestion,"authority_changed":false}),
            )
            .map_err(|_| {
                ApiError::new(
                    StatusCode::INTERNAL_SERVER_ERROR,
                    "audit_write_failed",
                    "Memory audit could not be written; dismissing the suggestion was rolled back.",
                )
            })?;
        let updated = suggestion_by_id(&store, &suggestion)?;
        Ok(json!({"dismissed":true,"suggestion":updated,"grant_created":false}))
    })();
    match result {
        Ok(value) => {
            store.conn().execute("COMMIT", [])?;
            Ok(Json(value))
        }
        Err(error) => {
            store.conn().execute("ROLLBACK", [])?;
            Err(error)
        }
    }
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
