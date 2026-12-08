use crate::api::*;
use axum::extract::State as AppState;
use axum::Json;
use serde::Deserialize;
use serde_json::{json, Value};

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct BudgetExtensionRequest {
    ticket_id: String,
    expected_version: i64,
    confirmation: bool,
    budget_policy: loom_protocol::BudgetPolicy,
    reason: String,
}

/// Mounted by the API composition owner at POST /tickets/{id}/budget-extension.
pub(crate) async fn budget_extension(
    AppState(state): AppState<Arc<State>>,
    axum::extract::Path(ticket): axum::extract::Path<String>,
    request: Result<Json<BudgetExtensionRequest>, axum::extract::rejection::JsonRejection>,
) -> ApiResult<Json<Value>> {
    let Json(body) = request.map_err(|_| {
        ApiError::bad("Budget extension schema, unknown fields or value types are invalid")
    })?;
    if body.ticket_id != ticket {
        return Err(ApiError::bad(
            "Path ticket_id and body ticket_id must identify the same Ticket",
        ));
    }
    if !body.confirmation {
        return Err(ApiError::conflict(
            "budget_confirmation_required",
            "Budget extension requires confirmation:true",
        ));
    }
    let reason = body.reason.trim();
    if reason.is_empty() || reason.len() > 1000 {
        return Err(ApiError::bad(
            "Budget extension reason must be nonempty and at most 1000 bytes",
        ));
    }
    body.budget_policy.validate()?;
    let mut store = state.lock()?;
    let tx = store
        .conn_mut()
        .transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
    store::extend_budget_tx(
        &tx,
        &ticket,
        body.expected_version,
        &body.budget_policy,
        reason,
    )?;
    tx.commit()?;
    // Extension is not retry: the terminal status and all effects/artifacts stay put.
    let mut detail = public_ticket_detail(&store, &ticket)?;
    detail["budget_extension"] = json!({
        "confirmed":true,"version":body.expected_version + 1,
        "retry_triggered":false,"grant_changed":false
    });
    Ok(Json(detail))
}
