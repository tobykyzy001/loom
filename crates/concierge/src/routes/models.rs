use crate::api::*;
use axum::extract::State as AppState;
use axum::http::StatusCode;
use axum::Json;
use serde_json::{json, Value};

#[derive(serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct ModelInventorySelector {
    node_id: Option<String>,
    installation_id: Option<String>,
    worker_id: Option<String>,
}
pub(crate) fn model_encoding() -> ApiError {
    ApiError::new(
        StatusCode::INTERNAL_SERVER_ERROR,
        "model_inventory_encoding",
        "Cannot encode model observations",
    )
}
pub(crate) async fn model_inventory(
    AppState(state): AppState<Arc<State>>,
    axum::extract::Query(selector): axum::extract::Query<ModelInventorySelector>,
) -> ApiResult<Json<Value>> {
    let store = state.lock()?;
    let now = chrono::Utc::now();
    match (selector.node_id, selector.installation_id) {
        (Some(node_id), Some(installation_id)) => {
            let view = crate::model_inventory::inventory(
                &store,
                &node_id,
                &installation_id,
                selector.worker_id.as_deref().unwrap_or("default"),
                now,
            )
            .map_err(|_| model_encoding())?;
            serde_json::to_value(view)
                .map(Json)
                .map_err(|_| model_encoding())
        }
        (None, None) => {
            let mut response =
                crate::model_inventory::all(&store, now).map_err(|_| model_encoding())?;
            if let Some(worker) = selector.worker_id {
                response.observations.retain(|view| {
                    view.worker_id == worker
                        || view.models.is_empty()
                            && view
                                .findings
                                .iter()
                                .any(|finding| finding.state == "worker_mismatch")
                });
                response.models.retain(|model| model.worker_id == worker);
            }
            serde_json::to_value(response)
                .map(Json)
                .map_err(|_| model_encoding())
        }
        _ => Err(ApiError::bad(
            "Select node_id and installation_id together for one exact model observation",
        )),
    }
}
pub(crate) async fn model_list(AppState(state): AppState<Arc<State>>) -> ApiResult<Json<Value>> {
    let store = state.lock()?;
    Ok(Json(crate::model_registry::list(&store)?))
}
pub(crate) async fn model_detail(
    AppState(state): AppState<Arc<State>>,
    axum::extract::Path(id): axum::extract::Path<String>,
) -> ApiResult<Json<Value>> {
    let store = state.lock()?;
    Ok(Json(
        json!({"model":crate::model_registry::one(&store,&id)?}),
    ))
}
pub(crate) async fn model_register(
    AppState(state): AppState<Arc<State>>,
    Json(body): Json<Value>,
) -> ApiResult<Json<Value>> {
    let mut store = state.lock()?;
    Ok(Json(crate::model_registry::register(&mut store, &body)?))
}
pub(crate) async fn model_approve(
    AppState(state): AppState<Arc<State>>,
    axum::extract::Path(id): axum::extract::Path<String>,
    Json(body): Json<Value>,
) -> ApiResult<Json<Value>> {
    let mut store = state.lock()?;
    Ok(Json(crate::model_registry::approve(
        &mut store, &id, &body,
    )?))
}
pub(crate) async fn model_place(
    AppState(state): AppState<Arc<State>>,
    axum::extract::Path(id): axum::extract::Path<String>,
    Json(body): Json<Value>,
) -> ApiResult<Json<Value>> {
    let mut store = state.lock()?;
    Ok(Json(crate::model_registry::place(&mut store, &id, &body)?))
}
pub(crate) async fn model_retire(
    AppState(state): AppState<Arc<State>>,
    axum::extract::Path(id): axum::extract::Path<String>,
    Json(body): Json<Value>,
) -> ApiResult<Json<Value>> {
    let mut store = state.lock()?;
    Ok(Json(crate::model_registry::retire(&mut store, &id, &body)?))
}
#[allow(dead_code)]
pub(crate) async fn models(AppState(state): AppState<Arc<State>>) -> ApiResult<Json<Value>> {
    let _ = state;
    Err(ApiError::new(
        StatusCode::NOT_IMPLEMENTED,
        "m3_not_available",
        "Generalized model lifecycle and provider activation remain unverified. Bounded descriptor registration and explicit place_model approvals are separate evidence workflows, not model invocation or downloaded model availability claims.",
    ))
}
