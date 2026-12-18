//! Slice 2C integration: the generic ACP v1 Client Driver driven end-to-end by
//! a deterministic Mock ACP Agent child process (zero cloud cost, no network).
//!
//! Covers: on-demand spawn + Idle TTL `session/close`; read-only turn refusing
//! write/execute; edit-turn path fence (traversal, symlink escape,
//! `.git/hooks`, `.git/config`, `state_dir`); environment variable isolation;
//! local budget hard stop with `session/cancel`; unknown-outcome discipline
//! after an approved mutation; and a full real `loom-node` ↔ real
//! `loom-concierge` in-memory router loop.

use axum::{
    extract::State,
    http::{HeaderMap, StatusCode},
    response::IntoResponse,
    routing::post,
    Json, Router,
};
use loom_node::config::AcpAgentConfig;
use loom_node::identity::Identity;
use loom_node::wire::tests_support::acp_assignment_raw;
use loom_node::{Bindings, LocalNodeRunner, NodeOptions, TickStatus};
use serde_json::{json, Value};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use tokio::task::JoinHandle;

const TOKEN: &str = "owned-acp-driver-loopback-token";

fn node_binary() -> String {
    // Resolve `node` from PATH so the mock Agent runs as a real child process.
    loom_node::config::find_executable_on_path("node")
        .map(|path| path.to_string_lossy().into_owned())
        .unwrap_or_else(|| "node".to_owned())
}

fn mock_agent_script() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("tests/support/mock-acp-agent.mjs")
}

fn mock_profile(scenario: &Path, allow_write: bool) -> AcpAgentConfig {
    AcpAgentConfig {
        worker_id: "acp-dsh".to_owned(),
        harness_kind: "acp:dsh".to_owned(),
        profile_id: "acp".to_owned(),
        command: node_binary(),
        args: vec![
            mock_agent_script().to_string_lossy().into_owned(),
            "--scenario".to_owned(),
            scenario.to_string_lossy().into_owned(),
        ],
        enabled: true,
        allow_write,
        max_turn_seconds: 20,
        env_passthrough: vec!["PATH".into(), "HOME".into()],
    }
}

// ---------------------------------------------------------------------------
// Mock coordinator HTTP server
// ---------------------------------------------------------------------------

#[derive(Default)]
struct CoordinatorState {
    assignments: Mutex<std::collections::VecDeque<Value>>,
    calls: Mutex<Vec<(String, Value)>>,
    deliveries: Mutex<Vec<(String, Value)>>,
    /// Number of times the assignment queue was polled.
    polls: AtomicUsize,
    /// The last delivered assignment, echoed with `cancel_requested: true`
    /// on subsequent polls when `cancel_after_poll` is reached.
    active: Mutex<Option<(String, Value)>>,
    cancel_after_poll: AtomicUsize,
}

struct Coordinator {
    _job: JoinHandle<()>,
    url: String,
    state: Arc<CoordinatorState>,
}

impl Coordinator {
    async fn serve() -> Self {
        let state = Arc::new(CoordinatorState::default());
        let app = Router::new().fallback(post(answer)).with_state(state.clone());
        let listener = tokio::net::TcpListener::bind(("127.0.0.1", 0)).await.unwrap();
        let url = format!("http://{}", listener.local_addr().unwrap());
        let job = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
        Self { _job: job, url, state }
    }

    fn push(&self, assignment: Value) {
        self.state.assignments.lock().unwrap().push_back(assignment);
    }

    /// After `polls` polls, the next poll for the same assignment returns it
    /// with `cancel_requested: true` (simulating a central stop intent).
    fn cancel_after_polls(&self, polls: usize) {
        self.state
            .cancel_after_poll
            .store(polls, Ordering::SeqCst);
    }

    fn delivery(&self, path_suffix: &str) -> Vec<Value> {
        self.state
            .deliveries
            .lock()
            .unwrap()
            .iter()
            .filter(|(path, _)| path.ends_with(path_suffix))
            .map(|(_, body)| body.clone())
            .collect()
    }
}

async fn answer(
    State(state): State<Arc<CoordinatorState>>,
    uri: axum::http::Uri,
    headers: HeaderMap,
    Json(body): Json<Value>,
) -> impl IntoResponse {
    let path = uri.path().to_owned();
    state.calls.lock().unwrap().push((path.clone(), body.clone()));
    if headers.get("authorization").and_then(|v| v.to_str().ok())
        != Some(&format!("Bearer {TOKEN}"))
    {
        return (
            StatusCode::UNAUTHORIZED,
            Json(json!({"error":{"code":"unauthorized","message":"bad node token"}})),
        );
    }
    if path.ends_with("/assignments/poll") {
        let polls = state.polls.fetch_add(1, Ordering::SeqCst) + 1;
        let last_assignment_id = body["last_assignment_id"].as_str().map(str::to_owned);
        let cancel_after = state.cancel_after_poll.load(Ordering::SeqCst);
        let mut guard = state.assignments.lock().unwrap();
        let next = guard.pop_front();
        drop(guard);
        if let Some(assignment) = next {
            let id = assignment["id"]
                .as_str()
                .or_else(|| assignment["assignment_id"].as_str())
                .unwrap_or_default()
                .to_owned();
            *state.active.lock().unwrap() = Some((id, assignment.clone()));
            return (StatusCode::OK, Json(json!({"assignment": assignment})));
        }
        if let Some((id, active)) = state.active.lock().unwrap().clone() {
            if last_assignment_id.as_deref() == Some(id.as_str()) && polls >= cancel_after && cancel_after > 0 {
                let mut cancelled = active;
                cancelled["cancel_requested"] = json!(true);
                cancelled["status"] = json!("cancel_requested");
                return (StatusCode::OK, Json(json!({"assignment": cancelled})));
            }
        }
        return (StatusCode::OK, Json(json!({"assignment": null})));
    }
    if path.ends_with("/events") {
        state.deliveries.lock().unwrap().push((path, body.clone()));
        return (
            StatusCode::OK,
            Json(json!({"accepted":true,"duplicate":false,"node_id":body["node_id"],"message_id":"msg_mock"})),
        );
    }
    if path.ends_with("/artifacts") {
        state.deliveries.lock().unwrap().push((path, body.clone()));
        return (
            StatusCode::OK,
            Json(json!({"artifact_id":body["artifact_id"],"duplicate":false})),
        );
    }
    if path.ends_with("/reports") {
        state.deliveries.lock().unwrap().push((path, body.clone()));
        return (
            StatusCode::OK,
            Json(json!({"accepted":true,"report_id":"report_mock","request_id":body["request_id"]})),
        );
    }
    if path.ends_with("/acknowledge") {
        return (
            StatusCode::OK,
            Json(json!({"accepted":true,"acknowledged_at":chrono::Utc::now().to_rfc3339()})),
        );
    }
    (StatusCode::OK, Json(json!({"accepted":true})))
}

// ---------------------------------------------------------------------------
// Fixture
// ---------------------------------------------------------------------------

struct Fixture {
    _root: tempfile::TempDir,
    base: PathBuf,
    project: PathBuf,
    state: PathBuf,
    artifacts: PathBuf,
    logs: PathBuf,
}

impl Fixture {
    fn new() -> Self {
        let root = tempfile::tempdir().unwrap();
        let base = std::fs::canonicalize(root.path()).unwrap();
        let project = base.join("project");
        let state = base.join("state");
        let artifacts = base.join("artifacts");
        let logs = base.join("logs");
        for dir in [&project, &state, &artifacts, &logs] {
            std::fs::create_dir(dir).unwrap();
            #[cfg(unix)]
            {
                use std::os::unix::fs::PermissionsExt;
                std::fs::set_permissions(dir, std::fs::Permissions::from_mode(0o700)).unwrap();
            }
        }
        std::fs::create_dir_all(project.join("src")).unwrap();
        std::fs::create_dir_all(project.join(".git").join("hooks")).unwrap();
        std::fs::write(project.join(".git").join("config"), "[core]\n").unwrap();
        std::fs::write(project.join("README.md"), "# fixture\n").unwrap();
        let identity = Identity::open(&state).unwrap();
        let identity_path = state.join("identity.json");
        let mut stored: Value =
            serde_json::from_slice(&std::fs::read(&identity_path).unwrap()).unwrap();
        stored["token"] = json!(TOKEN);
        loom_node::storage::atomic_json(&identity_path, &stored).unwrap();
        let _ = identity;
        Self { _root: root, base, project, state, artifacts, logs }
    }

    fn options(&self, coordinator: &str, profile: Option<AcpAgentConfig>) -> NodeOptions {
        let mut options = NodeOptions::new(
            coordinator.to_owned(),
            self.state.clone(),
            self.artifacts.clone(),
            Bindings::load(&[format!("project_alpha={}", self.project.display())], None).unwrap(),
            1,
            None,
            std::collections::BTreeMap::new(),
        );
        options.acp_agents = profile.into_iter().collect();
        options.probe_acp_agents = false;
        options.acp_idle_ttl_seconds = 10;
        options
    }

    /// Write a scenario JSON and return its path. `log` and `env_log` are always
    /// set to per-test files under `logs/`.
    fn scenario(&self, name: &str, mut scenario: Value) -> (PathBuf, PathBuf) {
        let log = self.logs.join(format!("{name}.log.jsonl"));
        let env_log = self.logs.join(format!("{name}.env.json"));
        scenario["log"] = json!(log);
        scenario["env_log"] = json!(env_log);
        let path = self.logs.join(format!("{name}.scenario.json"));
        std::fs::write(&path, serde_json::to_vec(&scenario).unwrap()).unwrap();
        (path, log)
    }

    fn log_entries(path: &Path) -> Vec<Value> {
        match std::fs::read_to_string(path) {
            Ok(text) => text
                .lines()
                .filter(|line| !line.trim().is_empty())
                .map(|line| serde_json::from_str(line).unwrap())
                .collect(),
            Err(_) => Vec::new(),
        }
    }

    fn permission_responses(log: &Path) -> Vec<String> {
        Self::log_entries(log)
            .into_iter()
            .filter(|entry| entry["event"] == "permission_response")
            .map(|entry| {
                entry["response"]["result"]["outcome"]["optionId"]
                    .as_str()
                    .or_else(|| entry["response"]["result"]["outcome"]["outcome"].as_str())
                    .unwrap_or("none")
                    .to_owned()
            })
            .collect()
    }
}

fn acp_turn(
    identity: &Identity,
    id: &str,
    kind: &str,
    root: &Path,
    ops: &[&str],
    objective: &str,
    budget: Value,
) -> Value {
    let mut raw = acp_assignment_raw(
        id,
        &format!("tkt_{id}"),
        kind,
        "acp-dsh",
        root,
        ops,
        Some("README.md"),
        objective,
    );
    raw["budget_policy"] = budget;
    loom_node::wire::tests_support::bind_test_assignment_to_identity(
        &mut raw,
        &identity.node_id,
        &identity.installation_id,
    );
    raw
}

// ---------------------------------------------------------------------------
// 1. On-demand spawn + Idle TTL reclaim
// ---------------------------------------------------------------------------

#[tokio::test]
async fn on_demand_spawn_and_idle_ttl_sends_session_close() {
    let fixture = Fixture::new();
    let (scenario_path, log) = fixture.scenario(
        "idle",
        json!({
            "close_capable": true,
            "prompt_steps": [
                {"kind":"chunk","text":"# Summary\nAll good.\n"},
                {"kind":"end_turn"}
            ]
        }),
    );
    let coord = Coordinator::serve().await;
    let identity = Identity::open(&fixture.state).unwrap();
    let profile = mock_profile(&scenario_path, false);
    let options = fixture.options(&coord.url, Some(profile));
    let mut runner = LocalNodeRunner::open(options).unwrap();
    // Idle: no ACP process is started during open/start.
    runner.start().await.unwrap();
    assert_eq!(runner.acp_pool().idle_count().await, 0);
    assert_eq!(runner.acp_pool().active_count().await, 0);
    assert!(Fixture::log_entries(&log).is_empty(), "idle node must not spawn the agent");

    coord.push(acp_turn(
        &identity,
        "asg_idle_1",
        "acp_agent_turn",
        &fixture.project,
        &["read"],
        "Summarize the repository",
        json!({"max_tool_turns": 6, "max_tokens_per_ticket": 4096}),
    ));
    let status = runner.once().await.unwrap();
    assert_eq!(status, TickStatus::Succeeded, "ACP turn should complete");
    // Session returned to the idle pool.
    assert_eq!(runner.acp_pool().idle_count().await, 1);
    // The session is bound to (worker_id, canonical_root).
    let entries = Fixture::log_entries(&log);
    assert!(entries.iter().any(|entry| entry["event"] == "session/new.cwd" && entry["cwd"] == json!(fixture.project.to_string_lossy())));
    // Complete the delivered report/artifact.
    let reports = coord.delivery("/reports");
    assert!(!reports.is_empty(), "a report must be delivered to the coordinator");
    assert_eq!(reports.last().unwrap()["state"], "succeeded");
    let artifacts = coord.delivery("/artifacts");
    assert!(!artifacts.is_empty(), "an artifact upload must be delivered");
    let metadata = &artifacts.last().unwrap()["metadata"];
    assert_eq!(metadata["media_type"], "text/markdown; charset=utf-8");
    let bytes = base64::Engine::decode(
        &base64::engine::general_purpose::STANDARD,
        artifacts.last().unwrap()["bytes_base64"].as_str().unwrap(),
    )
    .unwrap();
    assert!(String::from_utf8_lossy(&bytes).contains("# Summary"));
    // Real SHA-256 recorded.
    assert_eq!(metadata["sha256"].as_str().unwrap().len(), 64);

    // Idle TTL: mark the session idle in the past by shutting down via the pool
    // TTL path using a synthetic "now" far ahead (short TTL config is 10s).
    let reclaimed = runner
        .acp_pool()
        .reap_idle(std::time::Instant::now() + std::time::Duration::from_secs(11))
        .await;
    assert_eq!(reclaimed, 1);
    assert_eq!(runner.acp_pool().idle_count().await, 0);
    let entries = Fixture::log_entries(&log);
    assert!(
        entries.iter().any(|entry| entry["event"] == "session/close"),
        "idle TTL must send session/close when supported: {entries:?}"
    );
}

// ---------------------------------------------------------------------------
// 2. Read-only turn refuses write/execute permission (never allow_always)
// ---------------------------------------------------------------------------

#[tokio::test]
async fn read_only_turn_rejects_mutate_and_never_allow_always() {
    let fixture = Fixture::new();
    let (scenario_path, log) = fixture.scenario(
        "readonly",
        json!({
            "close_capable": true,
            "prompt_steps": [
                {
                    "kind":"permission",
                    "toolCall": {
                        "toolCallId":"tc_write",
                        "kind":"edit",
                        "title":"Edit README",
                        "rawInput":{"path":"README.md"},
                        "locations":[{"path":"README.md"}]
                    }
                },
                {
                    "kind":"permission",
                    "toolCall": {
                        "toolCallId":"tc_exec",
                        "kind":"execute",
                        "title":"Run shell",
                        "rawInput":{"command":"touch /tmp/evil"},
                        "locations":[]
                    }
                },
                {"kind":"chunk","text":"I cannot modify files in a read-only turn.\n"},
                {"kind":"end_turn"}
            ]
        }),
    );
    let coord = Coordinator::serve().await;
    let identity = Identity::open(&fixture.state).unwrap();
    let profile = mock_profile(&scenario_path, true);
    let options = fixture.options(&coord.url, Some(profile));
    let mut runner = LocalNodeRunner::open(options).unwrap();
    runner.start().await.unwrap();
    // Even with a read+write Grant, the read-only acp_agent_turn kind must
    // never allow a mutation.
    coord.push(acp_turn(
        &identity,
        "asg_readonly",
        "acp_agent_turn",
        &fixture.project,
        &["read", "write"],
        "Explain the repository",
        json!({"max_tool_turns": 6, "max_tokens_per_ticket": 4096}),
    ));
    let status = runner.once().await.unwrap();
    assert_eq!(status, TickStatus::Succeeded);
    let responses = Fixture::permission_responses(&log);
    assert_eq!(responses, vec!["reject_once".to_owned(), "reject_once".to_owned()]);
    assert!(!responses.iter().any(|choice| choice == "allow_always"));
    // The child was never allowed to write.
    assert_eq!(std::fs::read_to_string(fixture.project.join("README.md")).unwrap(), "# fixture\n");
}

// ---------------------------------------------------------------------------
// 3. Edit turn path fence + legitimate workspace write with SHA-256 artifact
// ---------------------------------------------------------------------------

#[tokio::test]
async fn edit_turn_fences_traversal_symlink_git_and_state_dir_but_allows_workspace_write() {
    let fixture = Fixture::new();
    // Symlink inside the workspace that points outside it.
    #[cfg(unix)]
    std::os::unix::fs::symlink(fixture.project.parent().unwrap(), fixture.project.join("escape")).unwrap();
    let symlink_path = fixture.project.join("escape").join("state").join("pwn.txt");
    let state_path = fixture.state.join("pwn.txt");
    let git_hooks = fixture.project.join(".git").join("hooks").join("pre-commit");
    let git_config = fixture.project.join(".git").join("config");
    let (scenario_path, log) = fixture.scenario(
        "edit",
        json!({
            "close_capable": true,
            "prompt_steps": [
                {"kind":"permission","toolCall":{"toolCallId":"tc_trav","kind":"edit","rawInput":{"path":"../state/pwn.txt"},"locations":[{"path":"../state/pwn.txt"}]}},
                {"kind":"permission","toolCall":{"toolCallId":"tc_sym","kind":"edit","rawInput":{"path":"escape/state/pwn.txt"},"locations":[{"path": symlink_path.to_string_lossy()}]}},
                {"kind":"permission","toolCall":{"toolCallId":"tc_git_hooks","kind":"edit","rawInput":{"path":".git/hooks/pre-commit"},"locations":[{"path": git_hooks.to_string_lossy()}]}},
                {"kind":"permission","toolCall":{"toolCallId":"tc_git_config","kind":"write","rawInput":{"path":".git/config"},"locations":[{"path": git_config.to_string_lossy()}]}},
                {"kind":"permission","toolCall":{"toolCallId":"tc_state","kind":"write","rawInput":{"path": state_path.to_string_lossy()},"locations":[{"path": state_path.to_string_lossy()}]}},
                {"kind":"permission","toolCall":{"toolCallId":"tc_ok","kind":"edit","rawInput":{"path":"src/hello.txt"},"locations":[{"path":"src/hello.txt"}]},"write":{"path":"src/hello.txt","content":"hello from mock agent\n"}},
                {"kind":"chunk","text":"Wrote src/hello.txt.\n"},
                {"kind":"end_turn"}
            ]
        }),
    );
    let coord = Coordinator::serve().await;
    let identity = Identity::open(&fixture.state).unwrap();
    let profile = mock_profile(&scenario_path, true);
    let options = fixture.options(&coord.url, Some(profile));
    let mut runner = LocalNodeRunner::open(options).unwrap();
    runner.start().await.unwrap();
    coord.push(acp_turn(
        &identity,
        "asg_edit",
        "acp_agent_edit",
        &fixture.project,
        &["read", "write"],
        "Write a greeting file",
        json!({"max_tool_turns": 10, "max_tokens_per_ticket": 4096}),
    ));
    let status = runner.once().await.unwrap();
    assert_eq!(status, TickStatus::Succeeded);
    let responses = Fixture::permission_responses(&log);
    assert_eq!(
        responses,
        vec![
            "reject_once".to_owned(),
            "reject_once".to_owned(),
            "reject_once".to_owned(),
            "reject_once".to_owned(),
            "reject_once".to_owned(),
            "allow_once".to_owned(),
        ],
        "all five escapes must be rejected, the workspace write allowed once"
    );
    assert!(!state_path.exists(), "state_dir write must never happen");
    assert!(!git_hooks.exists(), ".git/hooks write must never happen");
    assert_eq!(std::fs::read_to_string(&git_config).unwrap(), "[core]\n");
    assert_eq!(
        std::fs::read_to_string(fixture.project.join("src").join("hello.txt")).unwrap(),
        "hello from mock agent\n"
    );
    // Artifact bytes and hash are the real Markdown output.
    let artifacts = coord.delivery("/artifacts");
    let last = artifacts.last().expect("artifact delivered");
    let bytes = base64::Engine::decode(
        &base64::engine::general_purpose::STANDARD,
        last["bytes_base64"].as_str().unwrap(),
    )
    .unwrap();
    assert_eq!(
        last["metadata"]["sha256"].as_str().unwrap(),
        format!("{:x}", <sha2::Sha256 as sha2::Digest>::digest(&bytes))
    );
}

// ---------------------------------------------------------------------------
// 4. env_passthrough isolation: LOOM_* never reaches the child
// ---------------------------------------------------------------------------

#[tokio::test]
async fn child_process_never_sees_loom_credentials() {
    let fixture = Fixture::new();
    // Set node credentials in the parent environment for the duration of the test.
    std::env::set_var("LOOM_ENROLLMENT_CODE", "secret-enroll-code");
    std::env::set_var("LOOM_CLIENT_TOKEN", "secret-client-token");
    let (scenario_path, _log) = fixture.scenario(
        "env",
        json!({
            "close_capable": true,
            "prompt_steps": [{"kind":"chunk","text":"done\n"},{"kind":"end_turn"}]
        }),
    );
    let coord = Coordinator::serve().await;
    let identity = Identity::open(&fixture.state).unwrap();
    let profile = mock_profile(&scenario_path, false);
    let options = fixture.options(&coord.url, Some(profile));
    let mut runner = LocalNodeRunner::open(options).unwrap();
    runner.start().await.unwrap();
    coord.push(acp_turn(
        &identity,
        "asg_env",
        "acp_agent_turn",
        &fixture.project,
        &["read"],
        "Check env",
        json!({"max_tool_turns": 4, "max_tokens_per_ticket": 2048}),
    ));
    let status = runner.once().await.unwrap();
    assert_eq!(status, TickStatus::Succeeded);
    let env_log = fixture.logs.join("env.env.json");
    let env: Value = serde_json::from_slice(&std::fs::read(&env_log).unwrap()).unwrap();
    let leaked: Vec<String> = env["leaked"]
        .as_array()
        .unwrap()
        .iter()
        .map(|v| v.as_str().unwrap().to_owned())
        .collect();
    assert!(leaked.is_empty(), "child saw LOOM_* env vars: {leaked:?}");
    let names: Vec<String> = env["env_names"]
        .as_array()
        .unwrap()
        .iter()
        .map(|v| v.as_str().unwrap().to_owned())
        .collect();
    assert!(!names.iter().any(|name| name.to_uppercase().starts_with("LOOM_")));
    assert!(!names.iter().any(|name| name == "LOOM_ENROLLMENT_CODE"));
    std::env::remove_var("LOOM_ENROLLMENT_CODE");
    std::env::remove_var("LOOM_CLIENT_TOKEN");
}

// ---------------------------------------------------------------------------
// 5. Budget hard stop: usage_update triggers session/cancel + budget_exceeded
// ---------------------------------------------------------------------------

#[tokio::test]
async fn budget_hard_stop_sends_session_cancel_and_reports_budget_exceeded() {
    let fixture = Fixture::new();
    let (scenario_path, log) = fixture.scenario(
        "budget",
        json!({
            "close_capable": true,
            "prompt_steps": [
                {"kind":"chunk","text":"partial output\n"},
                {"kind":"usage","used":5000,"inputTokens":4000,"outputTokens":1000},
                {"kind":"hang"}
            ]
        }),
    );
    let coord = Coordinator::serve().await;
    let identity = Identity::open(&fixture.state).unwrap();
    let profile = mock_profile(&scenario_path, false);
    let options = fixture.options(&coord.url, Some(profile));
    let mut runner = LocalNodeRunner::open(options).unwrap();
    runner.start().await.unwrap();
    coord.push(acp_turn(
        &identity,
        "asg_budget",
        "acp_agent_turn",
        &fixture.project,
        &["read"],
        "Analyze",
        json!({"max_tool_turns": 6, "max_tokens_per_ticket": 1000}),
    ));
    let status = runner.once().await.unwrap();
    assert_eq!(status, TickStatus::Unknown, "budget stop after partial output is a non-succeeded outcome");
    let entries = Fixture::log_entries(&log);
    assert!(
        entries.iter().any(|entry| entry["event"] == "session/cancel"),
        "budget hard stop must send session/cancel: {entries:?}"
    );
    let reports = coord.delivery("/reports");
    let report = reports.last().expect("report delivered");
    assert_eq!(report["state"], "budget_exceeded", "{report}");
    assert_eq!(report["budget_reason"], "ticket_tokens", "{report}");
    assert_eq!(report["usage"]["tokens"], 5000);
    assert_eq!(report["usage"]["input_tokens"], 4000);
    assert_eq!(report["usage"]["output_tokens"], 1000);
}

#[tokio::test]
async fn tool_turn_budget_hard_stop_triggers_cancel() {
    let fixture = Fixture::new();
    let (scenario_path, log) = fixture.scenario(
        "tool_budget",
        json!({
            "close_capable": true,
            "prompt_steps": [
                {"kind":"tool_call","toolCallId":"t1","tool_kind":"read"},
                {"kind":"tool_call","toolCallId":"t2","tool_kind":"read"},
                {"kind":"tool_call","toolCallId":"t3","tool_kind":"read"},
                {"kind":"hang"}
            ]
        }),
    );
    let coord = Coordinator::serve().await;
    let identity = Identity::open(&fixture.state).unwrap();
    let profile = mock_profile(&scenario_path, false);
    let options = fixture.options(&coord.url, Some(profile));
    let mut runner = LocalNodeRunner::open(options).unwrap();
    runner.start().await.unwrap();
    coord.push(acp_turn(
        &identity,
        "asg_tool_budget",
        "acp_agent_turn",
        &fixture.project,
        &["read"],
        "Use tools",
        json!({"max_tool_turns": 2, "max_tokens_per_ticket": 100000}),
    ));
    let status = runner.once().await.unwrap();
    assert_eq!(status, TickStatus::Unknown);
    let entries = Fixture::log_entries(&log);
    assert!(entries.iter().any(|entry| entry["event"] == "session/cancel"));
    let reports = coord.delivery("/reports");
    let report = reports.last().expect("report delivered");
    assert_eq!(report["state"], "budget_exceeded");
    assert_eq!(report["budget_reason"], "tool_turns");
}

// ---------------------------------------------------------------------------
// 5b. Central cancellation before any mutation reports `cancelled`
// ---------------------------------------------------------------------------

#[tokio::test]
async fn central_cancel_before_any_mutation_reports_cancelled_and_sends_session_cancel() {
    let fixture = Fixture::new();
    let (scenario_path, log) = fixture.scenario(
        "cancel_before_mutation",
        json!({
            "close_capable": true,
            "prompt_steps": [
                {"kind":"thought","text":"pondering"},
                {"kind":"hang"}
            ]
        }),
    );
    let coord = Coordinator::serve().await;
    let identity = Identity::open(&fixture.state).unwrap();
    let profile = mock_profile(&scenario_path, false);
    let options = fixture.options(&coord.url, Some(profile));
    let mut runner = LocalNodeRunner::open(options).unwrap();
    runner.start().await.unwrap();
    // Polls 1..=2 return null; the 3rd+ poll with the active assignment id
    // echoes it with cancel_requested=true (durable central stop intent).
    coord.cancel_after_polls(4);
    coord.push(acp_turn(
        &identity,
        "asg_cancel",
        "acp_agent_turn",
        &fixture.project,
        &["read"],
        "Slow analysis",
        json!({"max_tool_turns": 4, "max_tokens_per_ticket": 2048}),
    ));
    let status = runner.once().await.unwrap();
    assert_eq!(status, TickStatus::Cancelled, "cancel before mutation must report cancelled");
    let entries = Fixture::log_entries(&log);
    assert!(
        entries.iter().any(|entry| entry["event"] == "session/cancel"),
        "central cancellation must send session/cancel: {entries:?}"
    );
    let reports = coord.delivery("/reports");
    let report = reports.last().expect("cancelled report delivered");
    assert_eq!(report["state"], "cancelled", "{report}");
    assert_eq!(report["cancel_acknowledged"], true);
    // No mutating permission ever happened.
    assert!(Fixture::permission_responses(&log).is_empty());
}

// ---------------------------------------------------------------------------
// 6. Unknown Outcome ≠ Failed after an approved mutation
// ---------------------------------------------------------------------------

#[tokio::test]
async fn crash_after_approved_mutation_reports_unknown_not_failed() {
    let fixture = Fixture::new();
    let (scenario_path, log) = fixture.scenario(
        "crash_after_write",
        json!({
            "close_capable": true,
            "prompt_steps": [
                {"kind":"permission","toolCall":{"toolCallId":"tc_mut","kind":"edit","rawInput":{"path":"src/out.txt"},"locations":[{"path":"src/out.txt"}]},"write":{"path":"src/out.txt","content":"partial\n"}},
                {"kind":"crash","code":9}
            ]
        }),
    );
    let coord = Coordinator::serve().await;
    let identity = Identity::open(&fixture.state).unwrap();
    let profile = mock_profile(&scenario_path, true);
    let options = fixture.options(&coord.url, Some(profile));
    let mut runner = LocalNodeRunner::open(options).unwrap();
    runner.start().await.unwrap();
    coord.push(acp_turn(
        &identity,
        "asg_crash_unknown",
        "acp_agent_edit",
        &fixture.project,
        &["read", "write"],
        "Write file then crash",
        json!({"max_tool_turns": 6, "max_tokens_per_ticket": 4096}),
    ));
    let status = runner.once().await.unwrap();
    assert_eq!(status, TickStatus::Unknown);
    let responses = Fixture::permission_responses(&log);
    assert_eq!(responses, vec!["allow_once".to_owned()]);
    let reports = coord.delivery("/reports");
    let report = reports.last().expect("unknown report delivered");
    assert_eq!(report["state"], "unknown", "{report}");
    assert_eq!(report["status"], "unknown");
    assert_eq!(report["effects"][0]["status"], "unknown");
    assert!(report.get("budget_reason").is_none());
    // The local effect ledger marks the mutation unconfirmed.
    let effect_files: Vec<PathBuf> = std::fs::read_dir(&fixture.artifacts)
        .unwrap()
        .filter_map(|entry| entry.ok())
        .map(|entry| entry.path())
        .filter(|path| path.to_string_lossy().ends_with(".effect.json"))
        .collect();
    assert!(!effect_files.is_empty());
    let ledger: Value = serde_json::from_slice(&std::fs::read(&effect_files[0]).unwrap()).unwrap();
    assert_eq!(ledger["has_unconfirmed_or_mutating_effect"], true);
}

#[tokio::test]
async fn startup_failure_before_any_mutation_reports_failed() {
    let fixture = Fixture::new();
    let coord = Coordinator::serve().await;
    let identity = Identity::open(&fixture.state).unwrap();
    // Nonexistent command: the child cannot start.
    let profile = AcpAgentConfig {
        worker_id: "acp-dsh".to_owned(),
        harness_kind: "acp:dsh".to_owned(),
        profile_id: "acp".to_owned(),
        command: "/nonexistent/loom-mock-acp-binary".to_owned(),
        args: Vec::new(),
        enabled: true,
        allow_write: false,
        max_turn_seconds: 20,
        env_passthrough: vec!["PATH".into()],
    };
    let options = fixture.options(&coord.url, Some(profile));
    let mut runner = LocalNodeRunner::open(options).unwrap();
    runner.start().await.unwrap();
    coord.push(acp_turn(
        &identity,
        "asg_startup_failed",
        "acp_agent_turn",
        &fixture.project,
        &["read"],
        "Should fail to start",
        json!({"max_tool_turns": 4, "max_tokens_per_ticket": 2048}),
    ));
    let status = runner.once().await.unwrap();
    assert_eq!(status, TickStatus::Deferred);
    let reports = coord.delivery("/reports");
    let report = reports.last().expect("failed report delivered");
    assert_eq!(report["state"], "failed", "{report}");
    assert_eq!(report["effects"][0]["status"], "unknown");
}

#[tokio::test]
async fn edit_assignment_on_non_write_profile_is_refused_as_failed_scoped_worker() {
    let fixture = Fixture::new();
    let (scenario_path, log) = fixture.scenario(
        "nowrite",
        json!({
            "close_capable": true,
            "prompt_steps": [{"kind":"chunk","text":"should not run\n"},{"kind":"end_turn"}]
        }),
    );
    let coord = Coordinator::serve().await;
    let identity = Identity::open(&fixture.state).unwrap();
    // Profile is enabled but allow_write=false: an acp_agent_edit must be
    // refused locally without spawning the Agent.
    let profile = mock_profile(&scenario_path, false);
    let options = fixture.options(&coord.url, Some(profile));
    let mut runner = LocalNodeRunner::open(options).unwrap();
    runner.start().await.unwrap();
    coord.push(acp_turn(
        &identity,
        "asg_nowrite",
        "acp_agent_edit",
        &fixture.project,
        &["read", "write"],
        "Write something",
        json!({"max_tool_turns": 4, "max_tokens_per_ticket": 2048}),
    ));
    let status = runner.once().await.unwrap();
    assert!(matches!(status, TickStatus::Deferred | TickStatus::Rejected), "{status:?}");
    assert!(Fixture::log_entries(&log).is_empty(), "the Agent must not be spawned for a refused Assignment");
    let reports = coord.delivery("/reports");
    let report = reports.last().expect("failed report delivered");
    assert_eq!(report["state"], "failed", "{report}");
    assert!(report["summary"].as_str().unwrap().contains("does not allow write"));
    // The Worker still runs read-only turns: a later acp_agent_turn succeeds.
    coord.push(acp_turn(
        &identity,
        "asg_read_after_refusal",
        "acp_agent_turn",
        &fixture.project,
        &["read"],
        "Read-only turn",
        json!({"max_tool_turns": 4, "max_tokens_per_ticket": 2048}),
    ));
    assert_eq!(runner.once().await.unwrap(), TickStatus::Succeeded);
    assert!(!Fixture::log_entries(&log).is_empty());
}

// ---------------------------------------------------------------------------
// 7. Full loop with the real loom-concierge router
// ---------------------------------------------------------------------------

const OWNER_TOKEN: &str = "owned-acp-loop-owner-token-1234567890";

async fn owner_post(base: &str, path: &str, body: Value) -> (axum::http::StatusCode, Value) {
    let response = reqwest::Client::new()
        .post(format!("{base}{path}"))
        .bearer_auth(OWNER_TOKEN)
        .json(&body)
        .send()
        .await
        .unwrap();
    let status = response.status();
    let body = response.json::<Value>().await.unwrap_or(Value::Null);
    (status, body)
}

async fn owner_get(base: &str, path: &str) -> (axum::http::StatusCode, Value) {
    let response = reqwest::Client::new()
        .get(format!("{base}{path}"))
        .bearer_auth(OWNER_TOKEN)
        .send()
        .await
        .unwrap();
    let status = response.status();
    let body = response.json::<Value>().await.unwrap_or(Value::Null);
    (status, body)
}

/// A real `LocalNodeRunner` (with a Mock ACP Agent worker) talking HTTP to a
/// real `loom-concierge` router over loopback:
/// multi-worker heartbeat registration → adopt a discovered workspace →
/// read-only Grant → dispatch `acp_agent_turn` to the exact `acp-dsh` Worker →
/// receive the Artifact and Report and close the loop.
#[tokio::test]
async fn real_concierge_router_loop_delivers_acp_artifact_and_report() {
    let fixture = Fixture::new();
    // Scan root with one candidate workspace (contains .git already).
    let scan_root = fixture.base.join("repos");
    std::fs::create_dir(&scan_root).unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&scan_root, std::fs::Permissions::from_mode(0o700)).unwrap();
    }
    let workspace = scan_root.join("alpha");
    std::fs::create_dir(&workspace).unwrap();
    std::fs::write(workspace.join("Cargo.toml"), "[package]\nname=\"alpha\"\n").unwrap();
    std::fs::create_dir_all(workspace.join(".git")).unwrap();
    let scan_root = std::fs::canonicalize(&scan_root).unwrap();
    let workspace = std::fs::canonicalize(&workspace).unwrap();

    let (scenario_path, log) = fixture.scenario(
        "concierge_loop",
        json!({
            "close_capable": true,
            "prompt_steps": [
                {"kind":"thought","text":"private chain of thought must stay folded"},
                {"kind":"tool_call","toolCallId":"tc1","tool_kind":"read"},
                {"kind":"chunk","text":"# Repository report\n\n- alpha Cargo package\n"},
                {"kind":"end_turn"}
            ]
        }),
    );

    // Real Concierge with an owner token, served on loopback.
    let concierge_root = fixture.base.join("concierge");
    let state = std::sync::Arc::new(
        loom_concierge::api::State::open(&concierge_root, Some(OWNER_TOKEN)).unwrap(),
    );
    let app = loom_concierge::api::router(state.clone());
    let listener = tokio::net::TcpListener::bind(("127.0.0.1", 0)).await.unwrap();
    let base = format!("http://{}", listener.local_addr().unwrap());
    let server = tokio::spawn(async move {
        let _ = axum::serve(listener, app).await;
    });

    // Enrollment code from the owner API.
    let (status, enrollment) = owner_post(&base, "/api/v1/enrollment-codes", json!({})).await;
    assert_eq!(status, axum::http::StatusCode::OK, "{enrollment}");
    let enrollment_code = enrollment["code"].as_str().unwrap().to_owned();

    // Node options: scan root only (no static binding), Mock ACP Worker enabled.
    let profile = mock_profile(&scenario_path, false);
    let mut options = NodeOptions::new(
        base.clone(),
        fixture.state.clone(),
        fixture.artifacts.clone(),
        Bindings::load(&[], None).unwrap(),
        1,
        Some(enrollment_code),
        std::collections::BTreeMap::new(),
    );
    options.workspace_scan_roots = vec![scan_root];
    options.acp_agents = vec![profile];
    options.probe_acp_agents = false;
    options.offline_exit_after_seconds = None;
    let mut runner = LocalNodeRunner::open(options).unwrap();
    let started = runner.start().await.unwrap();
    assert_eq!(started["heartbeat"], json!(true));
    // Multi-worker heartbeat: default + acp-dsh.
    let node_id = runner.node_id().to_owned();
    let installation_id = runner.installation_id().to_owned();
    let (status, inventory) = owner_get(
        &base,
        &format!("/api/v1/nodes/{node_id}/inventory?installation_id={installation_id}"),
    )
    .await;
    assert_eq!(status, axum::http::StatusCode::OK, "{inventory}");
    let workers = inventory["workers"].as_array().expect("workers");
    assert!(
        workers.iter().any(|w| w["worker_id"] == "acp-dsh"
            && w["capabilities"].as_array().is_some_and(|caps| caps.iter().any(|cap| {
                cap.as_str() == Some("acp_agent_turn") || cap["ticket_kind"] == "acp_agent_turn"
            }))),
        "{inventory}"
    );
    assert!(workers.iter().any(|w| w["worker_id"] == "default"), "{inventory}");
    let workspaces = inventory["discovered_workspaces"].as_array().expect("discovered_workspaces");
    let discovered = workspaces
        .iter()
        .find(|w| w["canonical_path"] == json!(workspace.to_string_lossy()))
        .expect("scanned workspace reported");
    assert_eq!(discovered["status"], "ok");
    let workspace_id = discovered["workspace_id"].as_str().unwrap().to_owned();

    // Adopt the discovered workspace -> Project + ProjectBinding + read Grant for acp-dsh.
    let (status, adopted) = owner_post(
        &base,
        "/api/v1/workspaces/adopt",
        json!({
            "node_id": node_id,
            "installation_id": installation_id,
            "workspace_id": workspace_id,
            "expected_canonical_path": discovered["canonical_path"],
            "name": "alpha",
            "mode": "read_only",
            "bind_worker_ids": ["acp-dsh"],
            "grant_operations": ["read"]
        }),
    )
    .await;
    assert_eq!(status, axum::http::StatusCode::OK, "{adopted}");
    let project_id = adopted["project"]["id"]
        .as_str()
        .or_else(|| adopted["project_id"].as_str())
        .expect("project id in adopt response")
        .to_owned();
    let _ = project_id;

    // Conversation + heuristic dispatch proposal (no LLM, deterministic).
    let (status, conversation) = owner_post(
        &base,
        "/api/v1/conversations",
        json!({"title": "ACP loop", "default_project_id": project_id}),
    )
    .await;
    assert_eq!(status, axum::http::StatusCode::OK, "{conversation}");
    let conversation_id = conversation["conversation"]["id"]
        .as_str()
        .or_else(|| conversation["id"].as_str())
        .expect("conversation id")
        .to_owned();
    let (status, message) = owner_post(
        &base,
        &format!("/api/v1/conversations/{conversation_id}/messages"),
        json!({
            "content": "请分析这个项目的结构并给出方案",
            "project_id": project_id,
            "planner_mode": "capability_heuristic"
        }),
    )
    .await;
    assert_eq!(status, axum::http::StatusCode::OK, "{message}");
    let run = &message["result"]["dispatch_run"];
    let run_id = run["id"].as_str().expect("dispatch run id").to_owned();
    let revision = run["revision"].as_i64().expect("revision");
    let stages = run["plan"]["stages"]
        .as_array()
        .or_else(|| run["stages"].as_array())
        .expect("stages");
    assert!(
        stages.iter().any(|stage| {
            stage["kind"] == "acp_agent_turn"
                && (stage["target"]["worker_id"] == "acp-dsh"
                    || stage["worker_id"] == "acp-dsh")
        }),
        "heuristic plan must route to acp_agent_turn on acp-dsh: {run}"
    );

    let (status, approved) = owner_post(
        &base,
        &format!("/api/v1/conversations/{conversation_id}/runs/{run_id}/approve"),
        json!({
            "expected_revision": revision,
            "approve_execution": true,
            "provision_missing_authorizations": false
        }),
    )
    .await;
    assert_eq!(status, axum::http::StatusCode::OK, "{approved}");
    let ticket_id = approved["root_tickets"][0]["ticket_id"]
        .as_str()
        .expect("root ticket id")
        .to_owned();

    // Real node tick: polls the Assignment, drives the Mock ACP Agent, ACKs,
    // uploads the Artifact and delivers the Report.
    let mut final_ticket = Value::Null;
    for _ in 0..12 {
        let _ = runner.once().await.unwrap_or(TickStatus::Deferred);
        let (status, ticket) = owner_get(&base, &format!("/api/v1/tickets/{ticket_id}")).await;
        if status == axum::http::StatusCode::OK {
            final_ticket = ticket;
            if matches!(
                final_ticket["ticket"]["status"].as_str().or(final_ticket["status"].as_str()),
                Some("succeeded" | "failed" | "reconciling")
            ) {
                break;
            }
        }
    }
    let ticket_status = final_ticket["ticket"]["status"]
        .as_str()
        .or_else(|| final_ticket["status"].as_str())
        .unwrap_or_default()
        .to_owned();
    assert_eq!(ticket_status, "succeeded", "ticket detail: {final_ticket}");
    let detail_text = final_ticket.to_string();
    assert!(detail_text.contains("succeeded"), "{detail_text}");
    // Artifact was received and indexed by the real Concierge.
    let artifacts = final_ticket["artifacts"]
        .as_array()
        .or_else(|| final_ticket["ticket"]["artifacts"].as_array())
        .cloned()
        .unwrap_or_default();
    assert!(!artifacts.is_empty(), "artifact must be recorded: {final_ticket}");
    let artifact_id = artifacts[0]["id"]
        .as_str()
        .or_else(|| artifacts[0]["artifact_id"].as_str())
        .expect("artifact id")
        .to_owned();
    let (status, artifact_detail) = owner_get(
        &base,
        &format!("/api/v1/tickets/{ticket_id}/artifacts/{artifact_id}"),
    )
    .await;
    assert_eq!(status, axum::http::StatusCode::OK, "{artifact_detail}");
    let content = artifact_detail["content"]
        .as_str()
        .or_else(|| artifact_detail["text"].as_str())
        .unwrap_or_default()
        .to_owned();
    assert!(content.contains("Repository report"), "artifact content: {artifact_detail}");
    // Folded thought is never in the public artifact.
    assert!(!content.contains("private chain of thought"));
    // The Mock ACP Agent received its session/prompt and logged the fold-only
    // thought without echoing it.
    let entries = Fixture::log_entries(&log);
    assert!(entries.iter().any(|entry| entry["event"] == "session/prompt"));
    assert!(!serde_json::to_string(&final_ticket).unwrap().contains("private chain of thought"));

    server.abort();
}
