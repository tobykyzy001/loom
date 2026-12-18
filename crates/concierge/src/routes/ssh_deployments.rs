use crate::api::*;
use axum::extract::State as AppState;
use axum::http::StatusCode;
use axum::Json;
use serde_json::Value;

pub(crate) async fn list_ssh_deployment_binaries(
    AppState(_state): AppState<Arc<State>>,
) -> ApiResult<Json<Value>> {
    let list = crate::ssh_deployment::list_binaries();
    Ok(Json(serde_json::to_value(list)?))
}

pub(crate) async fn preflight_ssh_deployment(
    AppState(state): AppState<Arc<State>>,
    Json(input): Json<crate::ssh_deployment::PreflightInput>,
) -> ApiResult<Json<Value>> {
    let response = crate::ssh_deployment::preflight(&state, input).await?;
    Ok(Json(serde_json::to_value(response)?))
}

pub(crate) async fn list_ssh_deployments(
    AppState(state): AppState<Arc<State>>,
) -> ApiResult<Json<Value>> {
    let store = state.lock()?;
    let list = crate::ssh_deployment::list_batches(&store)?;
    Ok(Json(serde_json::to_value(list)?))
}

pub(crate) async fn get_ssh_deployment(
    AppState(state): AppState<Arc<State>>,
    axum::extract::Path(batch_id): axum::extract::Path<String>,
) -> ApiResult<Json<Value>> {
    let store = state.lock()?;
    let view = crate::ssh_deployment::batch_detail(&store, &batch_id).map_err(|error| {
        if error.to_string().contains("batch not found") {
            ApiError::new(StatusCode::NOT_FOUND, "not_found", "batch not found")
        } else {
            ApiError::from(error)
        }
    })?;
    Ok(Json(view))
}

pub(crate) async fn confirm_ssh_deployment(
    AppState(state): AppState<Arc<State>>,
    axum::extract::Path(batch_id): axum::extract::Path<String>,
    Json(input): Json<crate::ssh_deployment::ConfirmInput>,
) -> ApiResult<Json<Value>> {
    let view = crate::ssh_deployment::confirm(&state, &batch_id, input).await?;
    Ok(Json(view))
}

pub(crate) async fn retry_ssh_deployment_target(
    AppState(state): AppState<Arc<State>>,
    axum::extract::Path((batch_id, target_id)): axum::extract::Path<(String, String)>,
    Json(input): Json<crate::ssh_deployment::RetryTargetInput>,
) -> ApiResult<Json<Value>> {
    let view = crate::ssh_deployment::retry_target(&state, &batch_id, &target_id, input).await?;
    Ok(Json(view))
}
