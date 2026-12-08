use crate::api::*;
use axum::extract::State as AppState;
use axum::Json;
use serde_json::{json, Value};

#[allow(dead_code)]
pub(crate) async fn create_pipeline(
    AppState(state): AppState<Arc<State>>,
    Json(body): Json<Value>,
) -> ApiResult<Json<Value>> {
    let mut store = state.lock()?;
    Ok(Json(crate::pipeline::create(&mut store, &body)?))
}
pub(crate) async fn list_pipelines(
    AppState(state): AppState<Arc<State>>,
) -> ApiResult<Json<Value>> {
    let store = state.lock()?;
    Ok(Json(json!({"pipelines":crate::pipeline::list(&store)?})))
}
pub(crate) async fn pipeline_detail(
    AppState(state): AppState<Arc<State>>,
    axum::extract::Path(id): axum::extract::Path<String>,
) -> ApiResult<Json<Value>> {
    uuid::Uuid::parse_str(&id).map_err(|_| ApiError::bad("Pipeline ID must be UUID"))?;
    let store = state.lock()?;
    Ok(Json(
        json!({"pipeline":crate::pipeline::detail(&store, &id)?}),
    ))
}
pub(crate) async fn run_pipeline(
    AppState(state): AppState<Arc<State>>,
    axum::extract::Path(id): axum::extract::Path<String>,
) -> ApiResult<Json<Value>> {
    uuid::Uuid::parse_str(&id).map_err(|_| ApiError::bad("Pipeline ID must be UUID"))?;
    let mut store = state.lock()?;
    crate::pipeline::advance_all(&mut store)?;
    Ok(Json(
        json!({"pipeline":crate::pipeline::detail(&store, &id)?}),
    ))
}
pub(crate) async fn cancel_pipeline(
    AppState(state): AppState<Arc<State>>,
    axum::extract::Path(id): axum::extract::Path<String>,
) -> ApiResult<Json<Value>> {
    uuid::Uuid::parse_str(&id).map_err(|_| ApiError::bad("Pipeline ID must be UUID"))?;
    let store = state.lock()?;
    crate::pipeline::cancel(&store, &id)?;
    Ok(Json(
        json!({"cancel_requested":true,"pipeline":crate::pipeline::detail(&store, &id)?}),
    ))
}
