use crate::api::*;
use axum::extract::State as AppState;
use axum::http::StatusCode;
use axum::Json;
use serde_json::Value;

pub(crate) async fn create_install_plan(
    AppState(state): AppState<Arc<State>>,
    Json(input): Json<crate::install_plan::CreateInput>,
) -> ApiResult<Json<Value>> {
    let store = state.lock()?;
    Ok(Json(crate::install_plan::create(&store, input)?))
}
pub(crate) async fn install_plans(AppState(state): AppState<Arc<State>>) -> ApiResult<Json<Value>> {
    let store = state.lock()?;
    Ok(Json(crate::install_plan::list(&store)?))
}
pub(crate) async fn install_plan_detail(
    AppState(state): AppState<Arc<State>>,
    axum::extract::Path(id): axum::extract::Path<String>,
) -> ApiResult<Json<Value>> {
    let store = state.lock()?;
    Ok(Json(crate::install_plan::detail(&store, &id)?))
}
pub(crate) async fn approve_install_plan(
    AppState(state): AppState<Arc<State>>,
    axum::extract::Path(id): axum::extract::Path<String>,
    Json(input): Json<crate::install_plan::ApproveInput>,
) -> ApiResult<Json<Value>> {
    let store = state.lock()?;
    Ok(Json(crate::install_plan::approve(&store, &id, input)?))
}
pub(crate) async fn rollback_install_plan(
    AppState(state): AppState<Arc<State>>,
    axum::extract::Path(id): axum::extract::Path<String>,
    Json(input): Json<crate::install_plan::RollbackInput>,
) -> ApiResult<Json<Value>> {
    let store = state.lock()?;
    Ok(Json(crate::install_plan::rollback_approve(
        &store, &id, input,
    )?))
}
pub(crate) async fn observe_install_plan(
    AppState(state): AppState<Arc<State>>,
    axum::extract::Path(id): axum::extract::Path<String>,
    Json(input): Json<crate::install_plan::ObserveInput>,
) -> ApiResult<Json<Value>> {
    if std::env::var("LOOM_INSTALL_SIMULATION").ok().as_deref() != Some("synthetic_inventory") {
        return Err(ApiError::new(StatusCode::NOT_IMPLEMENTED,"synthetic_install_observation_disabled","Only the explicitly enabled synthetic Inventory driver can report fixture observations; actual Host execution is unavailable."));
    }
    let store = state.lock()?;
    Ok(Json(crate::install_plan::observe(&store, &id, input)?))
}
