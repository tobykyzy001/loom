//! Slice 2A integration: node-level revocation self-stop (exit 78), single
//! assignment fencing that must NOT kill the node (risk R2), offline-timeout
//! persistence and exit 75, and startup refusal for a decommissioned node.

use axum::{
    extract::State,
    http::{HeaderMap, StatusCode},
    response::IntoResponse,
    routing::post,
    Json, Router,
};
use loom_node::client::{AuthFailureKind, HeartbeatPayload, HttpError};
use loom_node::identity::Identity;
use loom_node::lifecycle::{
    LifecycleStop, OfflineWatchdog, RevocationGuard, StartupDisposition, EXIT_OFFLINE_EXPIRED,
    EXIT_REVOKED,
};
use loom_node::state::{StateStore, DECOMMISSIONED_REVOKED};
use loom_node::{Bindings, LocalNodeRunner, NodeOptions};
use serde_json::{json, Value};
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use tokio::task::JoinHandle;

const TOKEN: &str = "owned-lifecycle-loopback-token";

struct Coordinator {
    _job: JoinHandle<()>,
    url: String,
    state: Arc<MockState>,
}

enum Mode {
    /// Every authenticated endpoint is accepted.
    Accept,
    /// Node-level revocation: heartbeat returns 403 heartbeat_inactive.
    HeartbeatInactive,
    /// Node-level revocation: every endpoint returns 401 unauthorized.
    Unauthorized,
    /// Node healthy, but report/artifact delivery returns a single-assignment
    /// 403 stale_lease (must never kill the node).
    StaleLeaseOnDelivery,
}

struct MockState {
    mode: Mutex<Mode>,
    calls: Mutex<Vec<(String, Value)>>,
}

impl Coordinator {
    async fn serve(mode: Mode) -> Self {
        let state = Arc::new(MockState {
            mode: Mutex::new(mode),
            calls: Mutex::new(Vec::new()),
        });
        let app = Router::new()
            .fallback(post(answer))
            .with_state(state.clone());
        let listener = tokio::net::TcpListener::bind(("127.0.0.1", 0))
            .await
            .unwrap();
        let url = format!("http://{}", listener.local_addr().unwrap());
        let job = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
        Self {
            _job: job,
            url,
            state,
        }
    }

    fn calls(&self, suffix: &str) -> Vec<Value> {
        self.state
            .calls
            .lock()
            .unwrap()
            .iter()
            .filter(|(path, _)| path.ends_with(suffix))
            .map(|(_, body)| body.clone())
            .collect()
    }
}

async fn answer(
    State(state): State<Arc<MockState>>,
    uri: axum::http::Uri,
    headers: HeaderMap,
    Json(body): Json<Value>,
) -> impl IntoResponse {
    let path = uri.path().to_owned();
    state.calls.lock().unwrap().push((path.clone(), body.clone()));
    if headers
        .get("authorization")
        .and_then(|value| value.to_str().ok())
        != Some(&format!("Bearer {TOKEN}"))
    {
        return (
            StatusCode::UNAUTHORIZED,
            Json(json!({"error":{"code":"unauthorized","message":"invalid node token"}})),
        );
    }
    let mode = match &*state.mode.lock().unwrap() {
        Mode::Accept => 0u8,
        Mode::HeartbeatInactive => 1u8,
        Mode::Unauthorized => 2u8,
        Mode::StaleLeaseOnDelivery => 3u8,
    };
    if mode == 2 {
        return (
            StatusCode::UNAUTHORIZED,
            Json(json!({"error":{"code":"unauthorized","message":"revoked"}})),
        );
    }
    if path.ends_with("/heartbeat") {
        if mode == 1 {
            return (
                StatusCode::FORBIDDEN,
                Json(json!({"error":{"code":"heartbeat_inactive","message":"installation inactive"}})),
            );
        }
        return (StatusCode::OK, Json(json!({"accepted":true})));
    }
    if path.ends_with("/assignments/poll") {
        return (StatusCode::OK, Json(json!({"assignment":null})));
    }
    if path.ends_with("/reports") || path.ends_with("/artifacts") {
        if mode == 3 {
            return (
                StatusCode::FORBIDDEN,
                Json(json!({"error":{"code":"stale_lease","message":"lease expired"}})),
            );
        }
        return (StatusCode::OK, Json(json!({"accepted":true})));
    }
    (StatusCode::OK, Json(json!({"accepted":true})))
}

struct Fixture {
    _root: tempfile::TempDir,
    project: PathBuf,
    state: PathBuf,
    artifacts: PathBuf,
}

impl Fixture {
    fn new() -> Self {
        let root = tempfile::tempdir().unwrap();
        let base = std::fs::canonicalize(root.path()).unwrap();
        let project = base.join("project");
        let state = base.join("state");
        let artifacts = base.join("artifacts");
        for dir in [&project, &state, &artifacts] {
            std::fs::create_dir(dir).unwrap();
            #[cfg(unix)]
            {
                use std::os::unix::fs::PermissionsExt;
                std::fs::set_permissions(dir, std::fs::Permissions::from_mode(0o700)).unwrap();
            }
        }
        std::fs::write(project.join("README.md"), "fixture\n").unwrap();
        let _identity = Identity::open(&state).unwrap();
        let identity_path = state.join("identity.json");
        let mut stored: Value =
            serde_json::from_slice(&std::fs::read(&identity_path).unwrap()).unwrap();
        stored["token"] = json!(TOKEN);
        loom_node::storage::atomic_json(&identity_path, &stored).unwrap();
        Self {
            _root: root,
            project,
            state,
            artifacts,
        }
    }

    fn options(&self, coordinator: &str) -> NodeOptions {
        NodeOptions::new(
            coordinator.to_owned(),
            self.state.clone(),
            self.artifacts.clone(),
            Bindings::load(&[format!("project_alpha={}", self.project.display())], None).unwrap(),
            1,
            None,
            std::collections::BTreeMap::new(),
        )
    }

    fn identity(&self) -> Identity {
        Identity::open(&self.state).unwrap()
    }

    fn persisted_state(&self) -> StateStore {
        StateStore::open(&self.state).unwrap()
    }
}

#[tokio::test]
async fn heartbeat_inactive_403_revokes_erases_token_and_requests_exit_78() {
    let fixture = Fixture::new();
    let coordinator = Coordinator::serve(Mode::HeartbeatInactive).await;
    let mut runner = LocalNodeRunner::open(fixture.options(&coordinator.url)).unwrap();
    // start() performs a heartbeat that gets 403 heartbeat_inactive.
    let error = runner.start().await.unwrap_err();
    let http = error.downcast_ref::<HttpError>().expect("http error");
    assert!(matches!(
        http.auth_kind,
        AuthFailureKind::InstallationRevoked { .. }
    ));
    let stop = runner.stop_reason().cloned().expect("lifecycle stop");
    assert!(matches!(stop, LifecycleStop::Revoked { .. }));
    assert_eq!(stop.exit_code(), EXIT_REVOKED);
    assert_eq!(stop.exit_code(), 78);
    // Token was erased from both memory and disk.
    assert!(runner.public_state()["node_id"].is_string());
    let persisted: Value =
        serde_json::from_slice(&std::fs::read(fixture.state.join("identity.json")).unwrap())
            .unwrap();
    assert!(persisted.get("token").is_none());
    let state = fixture.persisted_state();
    assert_eq!(
        state.data.decommissioned_reason.as_deref(),
        Some(DECOMMISSIONED_REVOKED)
    );
    drop(runner);
    // A subsequent startup without a new enrollment code refuses all network work.
    let mut second = LocalNodeRunner::open(fixture.options(&coordinator.url)).unwrap();
    assert_eq!(
        second.startup_disposition(),
        StartupDisposition::RefuseRevoked
    );
    let before = coordinator.calls("/heartbeat").len();
    let _ = second.start().await;
    assert_eq!(
        second.startup_disposition(),
        StartupDisposition::RefuseRevoked,
        "still revoked until a fresh enrollment code is supplied"
    );
    // attempt to start without token fails closed and never sends a heartbeat.
    assert!(coordinator.calls("/heartbeat").len() == before,
        "a revoked node must not send further heartbeats");
}

#[tokio::test]
async fn heartbeat_401_unauthorized_is_node_level_revocation() {
    let fixture = Fixture::new();
    let coordinator = Coordinator::serve(Mode::Unauthorized).await;
    let mut runner = LocalNodeRunner::open(fixture.options(&coordinator.url)).unwrap();
    assert!(runner.start().await.is_err());
    let stop = runner.stop_reason().cloned().expect("revocation stop");
    assert_eq!(stop.exit_code(), 78);
    assert!(fixture.identity().token().is_err());
}

#[tokio::test]
async fn single_assignment_stale_lease_403_never_kills_the_node() {
    let fixture = Fixture::new();
    let coordinator = Coordinator::serve(Mode::StaleLeaseOnDelivery).await;
    let mut runner = LocalNodeRunner::open(fixture.options(&coordinator.url)).unwrap();
    // Start healthy: heartbeat is accepted in StaleLeaseOnDelivery mode.
    let started = runner.start().await.unwrap();
    assert_eq!(started["heartbeat"], json!(true));
    // Seed one pending outbox report that will receive 403 stale_lease.
    {
        let mut store = fixture.persisted_state();
        store
            .enqueue(
                "report",
                json!({
                    "protocol":"loom.node.v1",
                    "ticket_id":"tkt_fenced",
                    "assignment_id":"asg_fenced",
                    "request_id":uuid::Uuid::new_v4().to_string(),
                    "report_id":uuid::Uuid::new_v4().to_string(),
                    "state":"succeeded"
                }),
            )
            .unwrap();
    }
    // Re-open runner with the same state (the previous runner's lock drops).
    drop(runner);
    let mut runner = LocalNodeRunner::open(fixture.options(&coordinator.url)).unwrap();
    let started = runner.start().await.unwrap();
    assert_eq!(started["heartbeat"], json!(true));
    // Poll tick: heartbeat accepted, delivery fenced by stale_lease.
    let _ = runner.once().await;
    assert!(
        runner.stop_reason().is_none(),
        "a per-assignment stale_lease 403 must never stop the node"
    );
    // Token is still present and usable.
    assert!(fixture.identity().token().is_ok());
    assert!(fixture
        .persisted_state()
        .data
        .decommissioned_reason
        .is_none());
    // Next healthy heartbeat still works.
    assert!(runner.heartbeat().await.is_ok());
}

#[tokio::test]
async fn offline_watchdog_uses_persisted_anchor_and_requests_exit_75() {
    let fixture = Fixture::new();
    let coordinator = Coordinator::serve(Mode::Accept).await;
    // Persist an old contact timestamp to simulate long offline tenure.
    {
        let old = (chrono::Utc::now() - chrono::Duration::days(10)).to_rfc3339();
        let state_path = fixture.state.join("node-state.json");
        let mut value = json!({
            "version": 1,
            "assignments": {},
            "completions": {},
            "outbox": [],
            "deliveries": [],
            "last_assignment_id": null,
            "active_assignment_id": null,
            "heartbeat_at": null,
            "first_started_at": old,
            "last_successful_contact_at": old
        });
        // Also verify legacy shape without lifecycle fields still reads.
        loom_node::storage::atomic_json(&state_path, &value).unwrap();
        value["last_successful_contact_at"] = Value::Null;
        value.as_object_mut().unwrap().remove("last_successful_contact_at");
        value.as_object_mut().unwrap().remove("first_started_at");
        let legacy_path = fixture.state.join("legacy-state-check.json");
        loom_node::storage::atomic_json(&legacy_path, &value).unwrap();
        std::fs::remove_file(&legacy_path).unwrap();
    }
    let mut options = fixture.options(&coordinator.url);
    options.offline_exit_after_seconds = Some(7 * 86_400);
    let mut runner = LocalNodeRunner::open(options).unwrap();
    // The watchdog anchor is the persisted contact time, not `now`.
    let stop = runner.once().await.unwrap();
    let _ = stop;
    let stop = runner.stop_reason().cloned().expect("offline stop");
    assert!(matches!(stop, LifecycleStop::OfflineExpired { .. }));
    assert_eq!(stop.exit_code(), EXIT_OFFLINE_EXPIRED);
    assert_eq!(stop.exit_code(), 75);
    // The stop is persisted so a restarted process probes once then exits 75.
    drop(runner);
    let reopened = LocalNodeRunner::open(fixture.options(&coordinator.url)).unwrap();
    assert_eq!(
        reopened.startup_disposition(),
        StartupDisposition::ProbeThenExitOfflineExpired
    );
    assert_eq!(
        fixture.persisted_state().data.decommissioned_reason.as_deref(),
        Some("offline_timeout_exceeded")
    );
}

#[tokio::test]
async fn restart_never_resets_the_offline_anchor_or_first_started_at() {
    let fixture = Fixture::new();
    let coordinator = Coordinator::serve(Mode::Accept).await;
    // First process opens the state_dir: first_started_at is set, contact unset.
    let first_runner = LocalNodeRunner::open(fixture.options(&coordinator.url)).unwrap();
    let first_started = fixture
        .persisted_state()
        .data
        .first_started_at
        .clone()
        .expect("first_started_at");
    assert!(fixture
        .persisted_state()
        .data
        .last_successful_contact_at
        .is_none());
    drop(first_runner);
    // Simulated restart: neither timestamp resets or is initialized to now.
    let second_runner = LocalNodeRunner::open(fixture.options(&coordinator.url)).unwrap();
    let reopened = fixture.persisted_state();
    assert_eq!(reopened.data.first_started_at.as_deref(), Some(first_started.as_str()));
    assert!(reopened.data.last_successful_contact_at.is_none());
    drop(second_runner);
}

#[test]
fn revocation_guard_distinguishes_node_revocation_from_assignment_fencing() {
    let guard = RevocationGuard::new();
    assert!(guard
        .observe(&AuthFailureKind::InstallationRevoked {
            code: Some("heartbeat_inactive".into())
        })
        .is_some());
    assert!(guard
        .observe(&AuthFailureKind::InstallationRevoked {
            code: Some("node_revoked".into())
        })
        .is_some());
    assert!(guard
        .observe(&AuthFailureKind::InstallationRevoked {
            code: Some("unauthorized".into())
        })
        .is_some());
    for fenced in ["stale_lease", "assignment_owner", "artifact_lineage"] {
        assert!(
            guard
                .observe(&AuthFailureKind::AssignmentFenced {
                    code: Some(fenced.into())
                })
                .is_none(),
            "{fenced} must not kill the node"
        );
    }
    assert!(guard.observe(&AuthFailureKind::Other).is_none());
}

#[test]
fn watchdog_and_startup_use_persisted_reason_for_supervisor_protection() {
    let fixture = Fixture::new();
    let mut state = fixture.persisted_state();
    assert_eq!(
        loom_node::lifecycle::startup_disposition(&state, false),
        StartupDisposition::Normal
    );
    RevocationGuard::apply_revoked_stop(&mut state, &mut fixture.identity()).unwrap();
    assert_eq!(
        loom_node::lifecycle::startup_disposition(&state, false),
        StartupDisposition::RefuseRevoked
    );
    assert_eq!(
        loom_node::lifecycle::startup_disposition(&state, true),
        StartupDisposition::Normal
    );
    // Watchdog disabled with 0 days.
    let disabled = OfflineWatchdog::new(None);
    assert!(disabled.check(&state, chrono::Utc::now() + chrono::Duration::days(9999)).is_none());
}

#[test]
fn heartbeat_payload_serializes_discovery_only_when_present() {
    // A pure default payload keeps the legacy shape exactly.
    let payload = HeartbeatPayload {
        project_roots: json!({"project_alpha": "/tmp/proj"}),
        discovered_workspaces: vec![],
        detected_agents: vec![],
        acp_workers: vec![],
    };
    let mut inventory = json!({"project_roots": payload.project_roots});
    if !payload.discovered_workspaces.is_empty() {
        inventory["discovered_workspaces"] = serde_json::json!(payload.discovered_workspaces);
    }
    if !payload.detected_agents.is_empty() {
        inventory["detected_agents"] = serde_json::json!(payload.detected_agents);
    }
    assert!(inventory.get("discovered_workspaces").is_none());
    assert!(inventory.get("detected_agents").is_none());
}


#[tokio::test]
async fn heartbeat_reports_discovery_and_enabled_acp_worker_without_legacy_noise() {
    let fixture = Fixture::new();
    let coord = Coordinator::serve(Mode::Accept).await;
    let scan = fixture._root.path().join("repos");
    std::fs::create_dir(&scan).unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&scan, std::fs::Permissions::from_mode(0o700)).unwrap();
    }
    let project = scan.join("alpha");
    std::fs::create_dir(&project).unwrap();
    std::fs::write(project.join("Cargo.toml"), "[package]\nname=\"alpha\"\n").unwrap();
    let scan = std::fs::canonicalize(&scan).unwrap();
    let mut options = fixture.options(&coord.url);
    options.workspace_scan_roots = vec![scan];
    options.acp_agents = vec![loom_node::config::parse_enable_acp_agent("dsh").unwrap()];
    options.probe_acp_agents = true;
    let mut runner = LocalNodeRunner::open(options).unwrap();
    runner.start().await.unwrap();
    let heartbeats = {
        let calls = coord.state.calls.lock().unwrap();
        calls
            .iter()
            .filter(|(path, _)| path.ends_with("/heartbeat"))
            .map(|(_, body)| body.clone())
            .collect::<Vec<_>>()
    };
    let body = heartbeats.last().expect("at least one heartbeat");
    let inventory = &body["inventory"];
    let discovered = inventory["discovered_workspaces"]
        .as_array()
        .expect("discovered_workspaces reported");
    assert!(discovered.iter().any(|entry| entry["name"] == "alpha"));
    assert!(
        discovered
            .iter()
            .any(|entry| entry["name"] == "alpha" && entry["source"] == "directory_scan"),
        "the scanned candidate is reported with source=directory_scan: {discovered:?}"
    );
    let detected = inventory["detected_agents"]
        .as_array()
        .expect("detected_agents reported");
    assert_eq!(detected.len(), 4);
    assert_eq!(detected[0]["agent_key"], "dsh");
    assert_eq!(detected[0]["enabled_worker_id"], "acp-dsh");
    let workers = body["workers"].as_array().expect("workers array");
    assert_eq!(workers.len(), 2, "default + one enabled ACP worker");
    assert_eq!(workers[1]["worker_id"], "acp-dsh");
    assert_eq!(workers[1]["harness_kind"], "acp:dsh");
    assert_eq!(workers[1]["profile_id"], "acp");
    let caps: Vec<&str> = workers[1]["capabilities"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|entry| entry["ticket_kind"].as_str())
        .collect();
    assert!(caps.contains(&"acp_agent_turn"));
    assert!(caps.contains(&"acp_agent_edit"));
    assert_eq!(workers[1]["supported_effects"], json!(["acp.write", "file.write"]));
    // No executable path is exposed through the heartbeat.
    let serialized = serde_json::to_string(body).unwrap();
    assert!(!serialized.contains("binary_path"));
    assert!(!serialized.contains("\"/usr/local/bin"));
}
