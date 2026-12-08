use crate::api::*;
use axum::extract::State as AppState;
use axum::Json;
use rusqlite::params;
use serde_json::{json, Value};

pub(crate) async fn messages(
    AppState(state): AppState<Arc<State>>,
    axum::extract::Query(query): axum::extract::Query<PreferenceQuery>,
) -> ApiResult<Json<Value>> {
    let store = state.lock()?;
    if let Some(ticket) = query.ticket_id {
        if ticket.trim().is_empty() || ticket.len() > 160 || ticket.chars().any(|c| c.is_control())
        {
            return Err(ApiError::bad(
                "A bounded exact Ticket ID is required for message filtering",
            ));
        }
        return Ok(Json(json!({
            "messages": store.query("SELECT * FROM messages WHERE ticket_id=?1 ORDER BY created_at,id LIMIT 1000", [ticket])?,
        })));
    }
    Ok(Json(json!({
        "messages": store.query("SELECT * FROM messages WHERE ticket_id IS NULL ORDER BY created_at LIMIT 1000", [])?,
    })))
}
pub(crate) async fn message(
    AppState(state): AppState<Arc<State>>,
    Json(body): Json<Value>,
) -> ApiResult<Json<Value>> {
    let content = required(&body, "content", 16000)?;
    let id = id("message");
    let store = state.lock()?;
    store.conn().execute("INSERT INTO messages(id,sender,kind,content,visibility,created_at) VALUES(?1,'user','conversation',?2,'private',?3)",params![id,content,now()])?;
    Ok(Json(
        json!({"id":id,"recorded":true,"permission_granted":false}),
    ))
}
pub(crate) async fn register_source(
    AppState(state): AppState<Arc<State>>,
    request: Result<
        Json<crate::source_events::RegisterSource>,
        axum::extract::rejection::JsonRejection,
    >,
) -> ApiResult<Json<Value>> {
    let request = request
        .map_err(|_| {
            ApiError::bad("Invalid source registration schema, unknown fields or value types")
        })?
        .0;
    let mut store = state.lock()?;
    Ok(Json(crate::source_events::register(&mut store, request)?))
}
pub(crate) async fn list_sources(
    AppState(state): AppState<Arc<State>>,
    query: Result<
        axum::extract::Query<crate::source_events::SourceListQuery>,
        axum::extract::rejection::QueryRejection,
    >,
) -> ApiResult<Json<Value>> {
    let query = query
        .map_err(|_| {
            ApiError::bad("Source listing cursor and page-size parameters must be valid and known")
        })?
        .0;
    let store = state.lock()?;
    Ok(Json(crate::source_events::list(&store, query)?))
}
pub(crate) async fn receive_source_event(
    AppState(state): AppState<Arc<State>>,
    request: Result<
        Json<crate::source_events::AppendEvent>,
        axum::extract::rejection::JsonRejection,
    >,
) -> ApiResult<Json<Value>> {
    let request = request
        .map_err(|_| {
            ApiError::bad(
                "Invalid Source event schema, duplicate keys, unknown fields or value types",
            )
        })?
        .0;
    let mut store = state.lock()?;
    Ok(Json(crate::source_events::ingest(&mut store, request)?))
}
pub(crate) async fn read_source_events(
    AppState(state): AppState<Arc<State>>,
    query: Result<
        axum::extract::Query<crate::source_events::PreviewQuery>,
        axum::extract::rejection::QueryRejection,
    >,
) -> ApiResult<Json<Value>> {
    let query = query
        .map_err(|_| {
            ApiError::bad("Source preview requires known cursor/filter fields with valid types")
        })?
        .0;
    let mut store = state.lock()?;
    let result = crate::source_events::preview(&mut store, query)?;
    Ok(Json(result))
}
