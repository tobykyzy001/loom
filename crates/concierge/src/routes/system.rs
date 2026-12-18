use crate::api::*;
use axum::extract::State as AppState;
use axum::http::StatusCode;
use axum::Json;
use serde_json::{json, Value};

pub(crate) async fn bootstrap(AppState(state): AppState<Arc<State>>) -> ApiResult<Json<Value>> {
    let store = state.lock()?;
    let tickets = store.list("tickets")?;
    // `live_llm` reflects whether a model brain can serve requests: either the
    // Web UI configured brain or the legacy env-configured Gemini Live path.
    let live_llm = crate::llm_brain::is_configured(&store)
        || matches!(
            crate::capability_router::live_config_from_env(),
            Ok(Some(_))
        );
    Ok(Json(
        json!({"client_api":"loom.client.v1","node_protocol":"loom.node.v1","identity":{"principal":"single-user","device_role":"client"},"tickets":tickets,"preferences":{"expanded":store.setting("global_expanded")==Some("true".into())},"capabilities":{"multi_node":true,"dsh_runtime_adapter":"requires_installed_host_validation","live_llm":live_llm}}),
    ))
}
pub(crate) async fn audit(
    AppState(state): AppState<Arc<State>>,
    query: Result<axum::extract::Query<ListQuery>, axum::extract::rejection::QueryRejection>,
) -> ApiResult<Json<Value>> {
    let query = query
        .map_err(|_| {
            ApiError::bad(
                "Audit pagination accepts ticket_id, integer limit and server-issued cursor",
            )
        })?
        .0;
    Ok(list_response(
        "audit",
        state.lock()?.audits_page(
            query.ticket_id.as_deref(),
            query.limit,
            query.cursor.as_deref(),
        )?,
    ))
}
pub(crate) async fn verify_audit(AppState(state): AppState<Arc<State>>) -> ApiResult<Json<Value>> {
    Ok(Json(
        json!({"valid":state.lock()?.verify_audit()?,"algorithm":"sha256_chain_v1"}),
    ))
}

pub(crate) async fn inventory(AppState(state): AppState<Arc<State>>) -> ApiResult<Json<Value>> {
    let store = state.lock()?;
    let mut nodes = store.list("nodes")?;
    for node in &mut nodes {
        let identity = crate::inventory::InstallationIdentity {
            node_id: node["id"].as_str().unwrap_or_default().to_owned(),
            installation_id: node["installation_id"]
                .as_str()
                .unwrap_or_default()
                .to_owned(),
        };
        node["inventory"] = serde_json::to_value(crate::inventory::trusted_node_view(
            &store,
            &identity,
            Some(node),
            chrono::Utc::now(),
        )?)
        .map_err(|_| {
            ApiError::new(
                StatusCode::INTERNAL_SERVER_ERROR,
                "inventory_encoding",
                "Cannot encode resource inventory",
            )
        })?;
    }
    Ok(Json(
        json!({"nodes":nodes,"projects":store.list("projects")?,"source":"last_recorded_probe","observed_at":now(),"note":"Online status is not inferred from cached capabilities."}),
    ))
}
