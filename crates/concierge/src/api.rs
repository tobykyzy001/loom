//! HTTP handlers parse strictly versioned DTOs and enforce identity, scope,
//! immutable artifact lineage and Lease fencing. All writes stay in SQLite.
use crate::*;
use anyhow::Context as _;
use axum::{
    extract::State as AppState,
    http::{header, HeaderMap, StatusCode},
    response::{IntoResponse, Response},
    routing::{get, patch, post},
    Json, Router,
};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};

#[path = "routes/mod.rs"]
mod routes;
pub(crate) use routes::*;

const MAX_INLINE_ARTIFACT_BYTES: usize = 8 * 1024 * 1024;

#[cfg(test)]
mod tests;

use std::{
    // Application state shares one durable authority.
    path::PathBuf,
    sync::{Arc, Mutex},
};
use tower::ServiceExt;
use tower_http::{services::ServeFile, trace::TraceLayer};

#[derive(Clone)]
pub struct State {
    pub store: Arc<Mutex<store::Store>>,
    pub bootstrap_token: String,
    pub bootstrap_token_written: bool,
    pub web_dir: Option<PathBuf>,
    pub work_changed: Arc<tokio::sync::Notify>,
}
#[derive(Clone, Debug)]
pub struct ApiError {
    pub status: StatusCode,
    pub code: String,
    pub message: String,
}
impl IntoResponse for ApiError {
    fn into_response(self) -> Response {
        (
            self.status,
            Json(json!({"error":{"code":self.code,"message":self.message}})),
        )
            .into_response()
    }
}
impl ApiError {
    pub fn bad(message: impl Into<String>) -> Self {
        Self::new(StatusCode::BAD_REQUEST, "invalid_request", message)
    }
    pub fn denied(code: &str, message: impl Into<String>) -> Self {
        Self::new(StatusCode::FORBIDDEN, code, message)
    }
    pub fn auth(message: impl Into<String>) -> Self {
        Self::new(StatusCode::UNAUTHORIZED, "unauthorized", message)
    }
    pub fn conflict(code: &str, message: impl Into<String>) -> Self {
        Self::new(StatusCode::CONFLICT, code, message)
    }
    pub fn missing(message: impl Into<String>) -> Self {
        Self::new(StatusCode::NOT_FOUND, "not_found", message)
    }
    pub fn new(status: StatusCode, code: &str, message: impl Into<String>) -> Self {
        Self {
            status,
            code: code.into(),
            message: message.into(),
        }
    }
}
impl From<std::io::Error> for ApiError {
    fn from(_: std::io::Error) -> Self {
        Self::new(
            StatusCode::INTERNAL_SERVER_ERROR,
            "storage_io_error",
            "Persistent storage operation was not completed.",
        )
    }
}
impl std::fmt::Display for ApiError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.message)
    }
}
pub type ApiResult<T> = std::result::Result<T, ApiError>;
impl From<rusqlite::Error> for ApiError {
    fn from(error: rusqlite::Error) -> Self {
        if let rusqlite::Error::SqliteFailure(failure, Some(message)) = &error {
            let skill_unique = failure.code == rusqlite::ErrorCode::ConstraintViolation
                && failure.extended_code == 2067
                && (message.contains("agent_skills_unique_user_slug")
                    || message.contains("agent_skills_unique_project_slug"));
            if skill_unique {
                return Self::conflict(
                    "skill_slug_conflict",
                    "A Skill with this slug already exists in the same scope; choose a different slug",
                );
            }
            let project_root_unique = failure.code == rusqlite::ErrorCode::ConstraintViolation
                && failure.extended_code == 2067
                && (message.contains("idx_projects_local_root_unique")
                    || message.contains("idx_projects_host_root_unique")
                    || message.contains("projects.root"));
            if project_root_unique {
                return Self::conflict(
                    "project_already_registered",
                    "A Project for this exact host installation and root is already registered",
                );
            }
        }
        Self::new(
            StatusCode::INTERNAL_SERVER_ERROR,
            "storage_error",
            "Database operation failed; state was not silently changed.",
        )
    }
}
impl std::error::Error for ApiError {}
impl From<anyhow::Error> for ApiError {
    fn from(error: anyhow::Error) -> Self {
        if let Some(error) = error.downcast_ref::<ApiError>() {
            return error.clone();
        }
        let lower = error.to_string();
        if lower.contains("MemoryCandidate version conflict") {
            Self::conflict("candidate_version_conflict", lower)
        } else if lower.contains("not found") {
            Self::missing(lower)
        } else {
            Self::bad(lower)
        }
    }
}
impl From<loom_protocol::ProtocolError> for ApiError {
    fn from(e: loom_protocol::ProtocolError) -> Self {
        ApiError::bad(e.to_string())
    }
}

impl From<serde_json::Error> for ApiError {
    fn from(error: serde_json::Error) -> Self {
        Self::bad(format!("Invalid versioned JSON projection: {error}"))
    }
}

impl From<loom_protocol::PipelineValidationError> for ApiError {
    fn from(error: loom_protocol::PipelineValidationError) -> Self {
        Self::bad(error.to_string())
    }
}

#[derive(Serialize, Deserialize)]
struct Identity {
    protocol: String,
    node_id: String,
    installation_id: String,
    public_key: String,
}
// The client credential isn't represented by an anonymous enrollment object.
impl State {
    pub fn open(root: impl AsRef<Path>, client_token: Option<&str>) -> Result<Self> {
        fs::create_dir_all(root.as_ref())?;
        let store = store::Store::open(&root)?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            fs::set_permissions(root.as_ref(), fs::Permissions::from_mode(0o700))?;
        }
        let marker = root.as_ref().join("bootstrap-client-token");
        let already_initialized = store.setting("client_token_hash").is_some();
        if client_token.is_none() && already_initialized && !marker.exists() {
            bail!("Existing center requires the configured LOOM_CLIENT_TOKEN; recovery must never silently replace its administrator credential")
        }
        let (bootstrap_token, bootstrap_token_written) = match client_token {
            Some(raw) => {
                if raw.len() < 24 {
                    bail!("LOOM_CLIENT_TOKEN must be at least 24 characters")
                }
                store.set_setting("client_token_hash", &store::hash(raw))?;
                fs::remove_file(marker).ok();
                (raw.to_owned(), false)
            }
            None if marker.exists() => (fs::read_to_string(marker)?.trim().to_owned(), false),
            None => {
                let fresh = token();
                store.set_setting("client_token_hash", &store::hash(&fresh))?;
                #[cfg(unix)]
                {
                    use std::os::unix::fs::OpenOptionsExt;
                    let mut file = fs::OpenOptions::new()
                        .write(true)
                        .create_new(true)
                        .mode(0o600)
                        .open(&marker)?;
                    use std::io::Write;
                    Write::write_all(&mut file, fresh.as_bytes())?;
                    file.sync_all()?;
                }
                #[cfg(not(unix))]
                fs::OpenOptions::new()
                    .write(true)
                    .create_new(true)
                    .open(&marker)?;
                #[cfg(not(unix))]
                fs::write(&marker, &fresh)?;
                #[cfg(unix)]
                {
                    use std::os::unix::fs::PermissionsExt;
                    fs::set_permissions(&marker, fs::Permissions::from_mode(0o600))?;
                }
                (fresh, true)
            }
        };
        Ok(Self {
            store: Arc::new(Mutex::new(store)),
            bootstrap_token,
            bootstrap_token_written,
            web_dir: None,
            work_changed: Arc::new(tokio::sync::Notify::new()),
        })
    }
    pub(crate) fn lock(&self) -> ApiResult<std::sync::MutexGuard<'_, store::Store>> {
        self.store.lock().map_err(|_| {
            ApiError::new(
                StatusCode::INTERNAL_SERVER_ERROR,
                "storage_lock",
                "Store lock unavailable",
            )
        })
    }
}
fn bearer(headers: &HeaderMap) -> ApiResult<&str> {
    headers
        .get(header::AUTHORIZATION)
        .and_then(|x| x.to_str().ok())
        .and_then(|s| s.strip_prefix("Bearer "))
        .filter(|t| t.len() >= 16)
        .ok_or_else(|| ApiError::auth("Valid bearer authentication required"))
}
fn client(state: &State, headers: &HeaderMap) -> ApiResult<()> {
    let expected = state
        .lock()?
        .setting("client_token_hash")
        .ok_or_else(|| ApiError::auth("No administrative client has been initialized"))?;
    if store::same_secret(&expected, &store::hash(bearer(headers)?)) {
        Ok(())
    } else {
        Err(ApiError::auth("Client authentication failed"))
    }
}
// Authentication happens once per signed request in the transport handler.
pub(crate) fn node_authenticate_for_direct_offer(
    state: &State,
    headers: &HeaderMap,
    body: &Value,
) -> ApiResult<()> {
    node(state, headers, body).map(|_| ())
}
fn node(state: &State, headers: &HeaderMap, body: &Value) -> ApiResult<(String, String)> {
    let node = required(body, "node_id", 128)?.to_owned();
    let installation = required(body, "installation_id", 128)?.to_owned();
    if body["protocol"] != "loom.node.v1" {
        return Err(ApiError::new(
            StatusCode::UPGRADE_REQUIRED,
            "protocol_mismatch",
            "Use loom.node.v1; incompatible messages are not reinterpreted.",
        ));
    }
    required(body, "request_id", 160)?;
    if state
        .lock()?
        .authenticate_node(&node, &installation, bearer(headers)?)?
    {
        Ok((node, installation))
    } else {
        Err(ApiError::auth(
            "Node token, installation and revocation state do not permit this request",
        ))
    }
}
fn envelope(body: &Value) -> ApiResult<(String, String, String)> {
    if body["protocol"] != "loom.node.v1" {
        return Err(ApiError::new(
            StatusCode::UPGRADE_REQUIRED,
            "protocol_mismatch",
            "Expected loom.node.v1",
        ));
    }
    Ok((
        required(body, "node_id", 160)?.to_owned(),
        required(body, "installation_id", 160)?.to_owned(),
        required(body, "request_id", 160)?.to_owned(),
    ))
}
fn deserialize<T: serde::de::DeserializeOwned>(body: &Value) -> ApiResult<T> {
    serde_json::from_value(body.clone()).map_err(|e| ApiError::bad(e.to_string()))
}
// Responses use Json wrappers directly to preserve status and error codes.
fn admin_routes(_state: Arc<State>) -> Router<Arc<State>> {
    Router::new()
        .route("/bootstrap", get(bootstrap))
        .route("/projects", get(projects).post(create_project))
        .route("/projects/{id}/probe", post(probe_project))
        .route(
            "/projects/{id}/credential-action",
            post(create_credential_action),
        )
        .route("/project-bindings", post(create_project_binding))
        .route("/workspaces/adopt", post(adopt_workspace))
        .route("/placement/evaluate", post(evaluate_placement))
        .route("/nodes/{id}/inventory", get(node_inventory))
        .route(
            "/conversations",
            get(conversations).post(create_conversation_route),
        )
        .route(
            "/conversations/{id}",
            get(conversation).patch(update_conversation_route),
        )
        .route("/conversations/{id}/messages", post(conversation_message))
        .route(
            "/conversations/{id}/messages/stream",
            post(conversation_message_stream),
        )
        .route(
            "/conversations/{id}/runs/{run_id}/approve",
            post(approve_dispatch_run),
        )
        .route(
            "/conversations/{id}/runs/{run_id}/discard",
            post(discard_dispatch_run),
        )
        .route(
            "/conversations/{id}/runs/{run_id}/cancel",
            post(cancel_dispatch_run),
        )
        .route(
            "/concierge/llm",
            get(get_concierge_llm).put(update_concierge_llm),
        )
        .route("/concierge/llm/test", post(test_concierge_llm))
        .route("/grants", get(grants).post(create_grant))
        .route("/grants/{id}/revoke", post(revoke_grant))
        .route("/nodes", get(nodes))
        .route("/nodes/{id}/revoke", post(revoke_node))
        .route("/enrollment-codes", post(enrollment))
        .route("/tickets", get(tickets).post(create_ticket))
        .route("/tickets/{id}", get(ticket))
        .route("/tickets/{id}/cancel", post(cancel))
        .route("/tickets/{id}/retry", post(retry))
        .route("/tickets/{id}/budget-extension", post(budget_extension))
        .route("/tickets/{id}/approval", post(approval))
        .route("/tickets/{id}/artifacts/{artifact_id}", get(artifact))
        .route("/preferences", get(preference).put(update_preference))
        .route("/memories", get(memories).post(create_memory))
        .route("/memories/{id}", patch(edit_memory).delete(delete_memory))
        .route("/memory-suggestions", get(list_memory_suggestions))
        .route(
            "/memory-suggestions/{id}/accept",
            post(accept_memory_suggestion),
        )
        .route(
            "/memory-suggestions/{id}/dismiss",
            post(dismiss_memory_suggestion),
        )
        .route(
            "/agent-skills",
            get(list_agent_skills).post(create_agent_skill),
        )
        .route(
            "/agent-skills/{id}",
            get(get_agent_skill)
                .patch(update_agent_skill)
                .delete(delete_agent_skill),
        )
        .route("/messages", get(messages).post(message))
        .route("/sources", get(list_sources).post(register_source))
        .route(
            "/source-events",
            get(read_source_events).post(receive_source_event),
        )
        .route("/plans", post(create_plan).put(edit_plan))
        .route("/plans/discard", post(discard_plan))
        .route("/audit", get(audit))
        .route("/audit/verify", get(verify_audit))
        .route("/candidates", get(candidates).post(create_candidate))
        .route("/candidates/{id}", patch(review_candidate))
        .route(
            "/candidates/{id}/replay",
            get(skill_replay).post(skill_replay_start),
        )
        .route("/model-inventory", get(model_inventory))
        .route("/models", get(model_list).post(model_register))
        .route("/models/{id}", get(model_detail))
        .route("/models/{id}/placement-approvals", post(model_approve))
        .route("/models/{id}/place", post(model_place))
        .route("/models/{id}/retire", post(model_retire))
        .route("/pipelines", get(list_pipelines).post(create_pipeline))
        .route("/pipelines/{id}", get(pipeline_detail))
        .route("/pipelines/{id}/run", post(run_pipeline))
        .route("/pipelines/{id}/cancel", post(cancel_pipeline))
        .route(
            "/install-plans",
            get(install_plans).post(create_install_plan),
        )
        .route("/install-plans/{id}", get(install_plan_detail))
        .route("/install-plans/{id}/approve", post(approve_install_plan))
        .route(
            "/install-plans/{id}/rollback-approve",
            post(rollback_install_plan),
        )
        .route("/install-plans/{id}/observe", post(observe_install_plan))
        .route("/ssh-deployments/binaries", get(list_ssh_deployment_binaries))
        .route(
            "/ssh-deployments/preflight",
            post(preflight_ssh_deployment),
        )
        .route("/ssh-deployments", get(list_ssh_deployments))
        .route("/ssh-deployments/{batch_id}", get(get_ssh_deployment))
        .route(
            "/ssh-deployments/{batch_id}/confirm",
            post(confirm_ssh_deployment),
        )
        .route(
            "/ssh-deployments/{batch_id}/targets/{target_id}/retry",
            post(retry_ssh_deployment_target),
        )
        .route("/inventory", get(inventory))
}

pub fn router(state: Arc<State>) -> Router {
    let business = admin_routes(state.clone()).layer(axum::middleware::from_fn_with_state(
        state.clone(),
        |AppState(state): AppState<Arc<State>>,
         headers: HeaderMap,
         request: axum::extract::Request,
         next: axum::middleware::Next| async move {
            client(&state, &headers)?;
            Ok::<Response, ApiError>(next.run(request).await)
        },
    ));
    Router::new().merge(crate::node_api::routes()).route("/api/v1/health",get(||async{Json(json!({"status":"ok","protocol":"loom.node.v1","api":"api.v1","version":env!("CARGO_PKG_VERSION")}))})).nest("/api/v1",business).fallback(fallback).layer(axum::extract::DefaultBodyLimit::disable()).layer(tower_http::limit::RequestBodyLimitLayer::new(16*1024*1024)).layer(TraceLayer::new_for_http()).with_state(state)
}
fn public_web_path(path: &str) -> Option<PathBuf> {
    if path.is_empty() || path.len() > 4096 || !path.is_ascii() {
        return None;
    }
    let mut relative = PathBuf::new();
    for part in path.split('/') {
        if part.is_empty() || part.starts_with('.') || part == ".." || part.contains('\\') {
            return None;
        }
        relative.push(part);
    }
    let allowed = [
        "html",
        "js",
        "mjs",
        "css",
        "svg",
        "png",
        "jpg",
        "jpeg",
        "webp",
        "ico",
        "woff",
        "woff2",
        "json",
        "map",
        "webmanifest",
    ];
    relative
        .extension()?
        .to_str()
        .filter(|extension| allowed.contains(&extension.to_lowercase().as_str()))?;
    Some(relative)
}
async fn serve_web(request: axum::extract::Request, root: PathBuf) -> Response {
    let path = request.uri().path();
    let requested_asset = path.starts_with("/assets/");
    let immutable_asset = path
        .strip_prefix("/assets/")
        .and_then(|name| name.rsplit_once('-'))
        .and_then(|(_, filename)| filename.split_once('.'))
        .is_some_and(|(hash, extension)| {
            hash.len() >= 8
                && hash
                    .bytes()
                    .all(|byte| byte.is_ascii_alphanumeric() || byte == b'_')
                && matches!(extension, "js" | "mjs" | "css")
        });
    let public_path = public_web_path(path.strip_prefix('/').unwrap_or_default());
    let candidate = if requested_asset || public_path.is_some() {
        public_path.map(|relative| root.join(relative))
    } else {
        Some(root.join("index.html"))
    };
    if let Some(candidate) = candidate {
        if let Ok(real) = std::fs::canonicalize(&candidate) {
            if real.starts_with(&root) {
                if let Ok(meta) = std::fs::symlink_metadata(&real) {
                    if meta.is_file() && meta.len() <= 2 * 1024 * 1024 {
                        let mut response =
                            ServeFile::new(real).oneshot(request).await.into_response();
                        response.headers_mut().insert(
                            header::CACHE_CONTROL,
                            header::HeaderValue::from_static(if immutable_asset {
                                "public, max-age=31536000, immutable"
                            } else {
                                "no-cache"
                            }),
                        );
                        response.headers_mut().insert(
                            header::X_CONTENT_TYPE_OPTIONS,
                            header::HeaderValue::from_static("nosniff"),
                        );
                        response.headers_mut().insert(
                            header::X_FRAME_OPTIONS,
                            header::HeaderValue::from_static("DENY"),
                        );
                        return response;
                    }
                }
            }
        }
        if requested_asset {
            return ApiError::missing("Static asset not found").into_response();
        }
    }
    ApiError::missing("Route not found").into_response()
}
async fn fallback(
    AppState(state): AppState<Arc<State>>,
    request: axum::extract::Request,
) -> Response {
    if let Some(web_dir) = state.web_dir.clone() {
        if !request.uri().path().starts_with("/api/") {
            return serve_web(request, web_dir).await;
        }
    }
    ApiError::missing("Route not found").into_response()
}
pub async fn serve(mut state: Arc<State>, listen: String, web_dir: Option<PathBuf>) -> Result<()> {
    if let Some(dir) = web_dir {
        let public_root = std::fs::canonicalize(&dir)?;
        if !public_root.is_dir() {
            anyhow::bail!("Web root must be an existing directory");
        }
        Arc::get_mut(&mut state)
            .context("The configured web root must be installed before serving requests")?
            .web_dir = Some(public_root);
    }
    let listener = tokio::net::TcpListener::bind(&listen).await?;
    tracing::info!(address=%listener.local_addr()?,"Loom coordinator ready");
    axum::serve(listener, router(state))
        .with_graceful_shutdown(shutdown_signal())
        .await?;
    Ok(())
}
async fn shutdown_signal() {
    #[cfg(unix)]
    {
        use tokio::signal::unix::{signal, SignalKind};
        let interrupt = tokio::signal::ctrl_c();
        let mut terminate = signal(SignalKind::terminate())
            .expect("A SIGTERM listener is required for graceful service shutdown");
        tokio::select! {
            _ = interrupt => {},
            _ = terminate.recv() => {},
        }
    }
    #[cfg(not(unix))]
    if let Err(error) = tokio::signal::ctrl_c().await {
        tracing::error!(%error, "Shutdown signal listener failed");
    }
}

#[derive(Deserialize, Default)]
#[serde(default, deny_unknown_fields)]
pub(crate) struct ListQuery {
    ticket_id: Option<String>,
    limit: Option<u64>,
    cursor: Option<String>,
}
fn list_response(key: &str, page: store::EntityPage) -> Json<Value> {
    Json(
        json!({key:page.items,"cursor":page.next_cursor,"next_cursor":page.next_cursor,"has_more":page.has_more}),
    )
}
pub async fn artifact_upload_handler(
    AppState(state): AppState<Arc<State>>,
    headers: HeaderMap,
    Json(body): Json<Value>,
) -> ApiResult<Json<Value>> {
    artifact_upload(Json(body), state, headers).await
}
fn hash_json(value: &Value) -> String {
    sha256(value.to_string())
}
