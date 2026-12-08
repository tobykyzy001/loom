use crate::api::*;
use axum::extract::State as AppState;
use axum::http::{HeaderMap, StatusCode};
use axum::Json;
use rusqlite::{params, OptionalExtension};
use serde::Deserialize;
use serde_json::{json, Value};

pub(crate) async fn enrollment(AppState(state): AppState<Arc<State>>) -> ApiResult<Json<Value>> {
    let code = format!("enroll_{}", token());
    let expiry = (chrono::Utc::now() + chrono::Duration::minutes(5)).to_rfc3339();
    let mut store = state.lock()?;
    store.prune_enrollment_resources()?;
    let id = id("enrollment");
    let tx = store
        .conn_mut()
        .transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
    tx.execute(
        "INSERT INTO enrollment_codes(id,token_hash,expires_at) VALUES(?1,?2,?3)",
        params![id, store::hash(&code), expiry],
    )?;
    store::audit_tx(
        &tx,
        None,
        "client",
        "enrollment.created",
        &json!({"enrollment_id":id,"expires_at":expiry}),
    )?;
    tx.commit()?;
    Ok(Json(
        json!({"code":code,"expires_at":expiry,"single_use":true}),
    ))
}
// The public Ticket route invokes create_ticket with its client auth layer.
pub(crate) async fn challenge(
    AppState(state): AppState<Arc<State>>,
    Json(body): Json<Value>,
) -> ApiResult<Json<Value>> {
    let _: Identity = deserialize(&body)?;
    if body["protocol"] != "loom.node.v1" {
        return Err(ApiError::bad("protocol"));
    }
    let node_id = required(&body, "node_id", 160)?;
    let installation = required(&body, "installation_id", 160)?;
    let public = required(&body, "public_key", 96)?;
    let _ = public_key_identity(public, node_id, installation)?;
    let nonce = store::hex(crate::random32());
    let challenge = id("challenge");
    let expires = (chrono::Utc::now() + chrono::Duration::minutes(5)).to_rfc3339();
    let store = state.lock()?;
    store.prune_enrollment_resources()?;
    let total: i64 = store.conn().query_row(
        "SELECT COUNT(*) FROM challenges WHERE used_at IS NULL AND expires_at>?1",
        [&now()],
        |row| row.get(0),
    )?;
    let for_identity: i64 = store.conn().query_row(
        "SELECT COUNT(*) FROM challenges WHERE node_id=?1 AND installation_id=?2 AND used_at IS NULL",
        params![node_id, installation],
        |row| row.get(0),
    )?;
    if total >= 256 || for_identity >= 8 {
        return Err(ApiError::new(
            StatusCode::TOO_MANY_REQUESTS,
            "challenge_rate_limited",
            "Active identity challenge capacity is exhausted; retry after an existing challenge expires or is consumed",
        ));
    }
    store.conn().execute("INSERT INTO challenges(id,node_id,installation_id,public_key,nonce,expires_at) VALUES(?1,?2,?3,?4,?5,?6)",params![challenge,node_id,installation,public,nonce,expires])?;
    Ok(Json(
        json!({"challenge_id":challenge,"nonce":nonce,"expires_at":expires}),
    ))
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct EnrollmentCheck {
    enrollment_code: String,
}
pub(crate) async fn enrollment_check(
    AppState(state): AppState<Arc<State>>,
    request: Result<Json<EnrollmentCheck>, axum::extract::rejection::JsonRejection>,
) -> ApiResult<Json<Value>> {
    let Json(request) = request.map_err(|_| {
        ApiError::bad("enrollment-check accepts exactly one enrollment_code string")
    })?;
    if request.enrollment_code.trim().is_empty() || request.enrollment_code.len() > 128 {
        return Err(ApiError::bad(
            "enrollment_code must be a bounded, nonempty string",
        ));
    }
    let store = state.lock()?;
    // A readiness probe is non-destructive: no code/challenge consumption,
    // Node/identity creation, audit or other write occurs on this route.
    let expires_at = store.conn().query_row(
        "SELECT expires_at FROM enrollment_codes WHERE token_hash=?1 AND used_at IS NULL AND expires_at>?2",
        params![store::hash(&request.enrollment_code), now()],
        |row| row.get::<_, String>(0),
    ).optional()?.ok_or_else(|| ApiError::denied(
        "enrollment_denied",
        "A fresh, single-use enrollment code is required",
    ))?;
    Ok(Json(json!({"ready":true,"expires_at":expires_at})))
}
pub(crate) async fn register(
    AppState(state): AppState<Arc<State>>,
    headers: HeaderMap,
    Json(body): Json<Value>,
) -> ApiResult<Json<Value>> {
    let request: loom_protocol::RegisterNodeRequest =
        serde_json::from_value(body.clone()).map_err(|e| ApiError::bad(e.to_string()))?;
    if request.capabilities.is_empty() {
        return Err(ApiError::bad(
            "Capability declaration required; this is not permission",
        ));
    }
    let _node_type = loom_protocol::NodeId::parse(request.node_id.as_str())?;
    let key = public_key_identity(
        &request.public_key,
        request.node_id.as_str(),
        request.installation_id.as_str(),
    )?;
    let (node, installation, request_id) = envelope(&body)?;
    let mut store = state.lock()?;
    // A signed registration, its enrollment/challenge consumption, Node writes and
    // audit are one outcome. No failed signature or audit may burn enrollment proof
    // or leave an apparently registered, incompletely authorized identity.
    let tx = store
        .conn_mut()
        .transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
    let existing = tx
        .query_row(
            "SELECT public_key,revoked_at FROM nodes WHERE id=?1 AND installation_id=?2",
            params![node, installation],
            |r| Ok((r.get::<_, String>(0)?, r.get::<_, Option<String>>(1)?)),
        )
        .optional()?;
    if let Some((old, revoked)) = existing {
        if revoked.is_some() {
            return Err(ApiError::denied(
                "node_revoked",
                "Revoked node may not rotate credentials",
            ));
        }
        let existing_token = tx
            .query_row(
                "SELECT token_hash FROM nodes WHERE id=?1 AND installation_id=?2 AND revoked_at IS NULL",
                params![node, installation],
                |row| row.get::<_, String>(0),
            )
            .optional()?;
        let presented = bearer(&headers)?;
        if old != request.public_key
            || !existing_token
                .is_some_and(|expected| store::same_secret(&expected, &store::hash(presented)))
        {
            return Err(ApiError::denied(
                "credential_rotation_denied",
                "Valid existing credentials are required to rotate a node session",
            ));
        }
    } else {
        let code = required(&body, "enrollment_code", 128)?;
        let changed = tx.execute("UPDATE enrollment_codes SET used_at=?1 WHERE token_hash=?2 AND used_at IS NULL AND expires_at>?3",params![now(),store::hash(code),now()])?;
        if changed != 1 {
            return Err(ApiError::denied(
                "enrollment_denied",
                "A fresh, single-use enrollment code is required",
            ));
        }
    }
    let (cid,expires,pubkey): (String,String,String)=tx.query_row("SELECT id,expires_at,public_key FROM challenges WHERE node_id=?1 AND installation_id=?2 AND nonce=?3 AND used_at IS NULL",params![node,installation,request.nonce.as_str()],|r|Ok((r.get(0)?,r.get(1)?,r.get(2)?))).optional()?.ok_or_else(||ApiError::denied("challenge_invalid","Fresh and identity-bound challenge required"))?;
    if pubkey != request.public_key || parse_time(&expires)? <= chrono::Utc::now() {
        return Err(ApiError::denied("challenge_expired", "Expired challenge"));
    }
    // Verify before relabeling the input or returning any credential. Transaction
    // drop rolls back the reserved enrollment and any subsequent storage mutation.
    signature(&key, request.nonce.as_str(), &request.signed_challenge)?;
    let consumed = tx.execute(
        "UPDATE challenges SET used_at=?1 WHERE id=?2 AND node_id=?3 AND installation_id=?4 AND nonce=?5 AND public_key=?6 AND used_at IS NULL",
        params![now(), cid, node, installation, request.nonce.as_str(), request.public_key],
    )?;
    if consumed != 1 {
        return Err(ApiError::denied(
            "challenge_invalid",
            "The exact unused identity-bound challenge is required",
        ));
    }
    let token = token();
    let cap = serde_json::to_string(&request.capabilities).unwrap();
    let workers = json!([{"id":request.worker_id.as_str(),"worker_id":request.worker_id.as_str(),"profile_id":request.profile_id.as_str(),"harness_kind":request.harness_kind.as_str()}]);
    // Registration keeps a compact self-reported worker snapshot; heartbeat supplies live inventory.
    tx.execute("INSERT INTO nodes(id,installation_id,public_key,token_hash,status,capabilities,workers,inventory,registered_at,last_heartbeat) VALUES(?1,?2,?3,?4,'online',?5,?6,?7,?8,?8) ON CONFLICT(id,installation_id) DO UPDATE SET token_hash=excluded.token_hash,status='online',last_heartbeat=excluded.last_heartbeat,workers=excluded.workers,inventory=excluded.inventory,capabilities=excluded.capabilities",params![node,installation,request.public_key,store::hash(&token),cap,serde_json::to_string(&workers).unwrap(),workers.to_string(),now()])?;
    store::audit_tx(
        &tx,
        None,
        "node",
        "node.registered",
        &json!({"node_id":node,"installation_id":installation,"request_id":request_id}),
    )?;
    tx.commit()?;
    Ok(Json(
        json!({"node_id":node,"installation_id":installation,"token":token,"node_token":token,"grant_digest":null,"protocol":"loom.node.v1"}),
    ))
}
