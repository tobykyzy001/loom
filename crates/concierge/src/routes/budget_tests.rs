use crate::api::{router, State};
use crate::store;
use axum::body::Body;
use axum::http::{header, StatusCode};
use axum::routing::post as route_post;
use axum::Router;
use rusqlite::params;
use serde_json::{json, Value};
use std::sync::{Arc, Mutex};
use tower::ServiceExt;

const CLIENT_TOKEN: &str = "budget-client-test-token-123456";
const NODE_TOKEN: &str = "budget-node-test-token-123456";

struct Fixture {
    _temporary: tempfile::TempDir,
    state: Arc<State>,
    app: Router,
}

fn policy(limits: Value) -> loom_protocol::BudgetPolicy {
    serde_json::from_value(limits).unwrap()
}

fn limits() -> Value {
    json!({
        "max_tokens_per_ticket":100000,
        "max_cost_per_ticket":"1000",
        "max_daily_cost":"1000",
        "max_tool_turns":100,
        "max_retries":20
    })
}

fn make_fixture(ids: &[&str], selected_policy: Option<loom_protocol::BudgetPolicy>) -> Fixture {
    let temporary = tempfile::tempdir().unwrap();
    let root = temporary.path().join("project");
    std::fs::create_dir(&root).unwrap();
    let store = crate::store::Store::open(temporary.path().join("db")).unwrap();
    store
        .set_setting("client_token_hash", &crate::store::hash(CLIENT_TOKEN))
        .unwrap();
    store.conn().execute(
        "INSERT INTO projects(id,name,root,mode,version,created_at,inventory) VALUES('project','Budget fixture',?1,'read_write',1,'2026-01-01T00:00:00Z','{}')",
        [root.to_string_lossy()],
    ).unwrap();
    store.conn().execute(
        "INSERT INTO project_bindings(id,project_id,node_id,installation_id,worker_id,root_scope,binding_digest,approved_at) VALUES('binding','project','node','installation','default',?1,'binding-digest','2026-01-01T00:00:00Z')",
        [root.to_string_lossy()],
    ).unwrap();
    store.conn().execute(
        "INSERT INTO grants(id,project_id,node_id,worker_id,installation_id,operations,version,digest,created_at,project_binding_id) VALUES('grant','project','node','default','installation','[\"read\",\"write\"]',1,'grant-digest','2026-01-01T00:00:00Z','binding')",
        [],
    ).unwrap();
    let inventory = json!({"project_roots":{"project":root.to_string_lossy()}});
    store.conn().execute(
        "INSERT INTO nodes(id,installation_id,public_key,token_hash,status,revoked_at,capabilities,workers,inventory,registered_at,last_heartbeat) VALUES('node','installation','fixture-public',?1,'online',NULL,'[]','[{\"worker_id\":\"default\",\"status\":\"online\"}]',?2,'2026-01-01T00:00:00Z',?3)",
        params![crate::store::hash(NODE_TOKEN),inventory.to_string(),crate::now()],
    ).unwrap();
    let mut store = store;
    for id in ids {
        let assignment = format!("assignment-{id}");
        store.conn().execute(
            "INSERT INTO tickets(id,project_id,objective,kind,relative_path,content,status,grant_id,grant_digest,node_id,installation_id,worker_id,attempt,cancel_requested,created_at,updated_at) VALUES(?1,'project','Budget fixture','read_summary','README.md',NULL,'running','grant','grant-digest','node','installation','default',1,0,'2026-01-01T00:00:00Z','2026-01-01T00:00:00Z')",
            [id],
        ).unwrap();
        store.conn().execute(
            "INSERT INTO assignments(id,ticket_id,node_id,worker_id,attempt,lease_id,lease_epoch,lease_expires_at,acknowledged_at,created_at) VALUES(?1,?2,'node','default',1,?3,1,'2099-01-01T00:00:00Z',?4,?4)",
            params![assignment, id, format!("lease-{id}"), crate::now()],
        ).unwrap();
        store
            .audit(
                Some(id),
                "node",
                "assignment.acknowledged",
                &json!({"assignment_id":assignment,"delivered_is_not_read":true}),
            )
            .unwrap();
        if let Some(policy) = &selected_policy {
            store.initialize_budget(id, policy).unwrap();
        }
    }
    let state = Arc::new(State {
        store: Arc::new(Mutex::new(store)),
        bootstrap_token: CLIENT_TOKEN.into(),
        bootstrap_token_written: false,
        web_dir: None,
        work_changed: Arc::new(tokio::sync::Notify::new()),
    });
    let app = router(state.clone());
    Fixture {
        _temporary: temporary,
        state,
        app,
    }
}

async fn post(app: &Router, path: &str, token: &str, body: Value) -> (StatusCode, Value) {
    let response = app
        .clone()
        .oneshot(
            axum::extract::Request::builder()
                .method("POST")
                .uri(path)
                .header(header::AUTHORIZATION, format!("Bearer {token}"))
                .header(header::CONTENT_TYPE, "application/json")
                .body(Body::from(serde_json::to_vec(&body).unwrap()))
                .unwrap(),
        )
        .await
        .unwrap();
    let status = response.status();
    let value = serde_json::from_slice(
        &axum::body::to_bytes(response.into_body(), 2 * 1024 * 1024)
            .await
            .unwrap(),
    )
    .unwrap();
    (status, value)
}

async fn get(app: &Router, path: &str) -> (StatusCode, Value) {
    let response = app
        .clone()
        .oneshot(
            axum::extract::Request::builder()
                .method("GET")
                .uri(path)
                .header(header::AUTHORIZATION, format!("Bearer {CLIENT_TOKEN}"))
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    let status = response.status();
    let value = serde_json::from_slice(
        &axum::body::to_bytes(response.into_body(), 2 * 1024 * 1024)
            .await
            .unwrap(),
    )
    .unwrap();
    (status, value)
}

fn report(
    ticket: &str,
    request: &str,
    tokens: u64,
    cost: Option<&str>,
    turns: u64,
    retries: u64,
) -> Value {
    json!({
        "protocol":"loom.node.v1","node_id":"node","installation_id":"installation",
        "request_id":request,"ticket_id":ticket,"assignment_id":format!("assignment-{ticket}"),
        "lease_epoch":1,"state":"running","summary":"Actual structured usage observation",
        "evidence":[{"kind":"provider_usage"}],
        "usage":{
            "tokens":tokens,"input_tokens":tokens,"output_tokens":0,
            "tool_turns":turns,"retries":retries,"cost_usd":cost,"cost_source":"estimated"
        }
    })
}

fn extension_app(state: Arc<State>) -> Router {
    Router::new()
        .route(
            "/api/v1/tickets/{id}/budget-extension",
            route_post(super::budgets::budget_extension),
        )
        .with_state(state)
}

#[tokio::test]
async fn ticket_cost_turn_retry_and_duplicate_usage_enforce_exact_limits() {
    for (name, limits, usage, reason) in [
        (
            "ticket_tokens",
            json!({"max_tokens_per_ticket":10,"max_cost_per_ticket":"1","max_daily_cost":"2","max_tool_turns":5,"max_retries":2}),
            report("ticket", "tokens", 10, Some("0.001000"), 0, 0),
            "ticket_tokens",
        ),
        (
            "ticket_cost",
            json!({"max_tokens_per_ticket":100,"max_cost_per_ticket":"0.010000","max_daily_cost":"1","max_tool_turns":5,"max_retries":2}),
            report("ticket", "cost", 1, Some("0.010000"), 0, 0),
            "ticket_cost",
        ),
        (
            "turns",
            json!({"max_tokens_per_ticket":100,"max_cost_per_ticket":"1","max_daily_cost":"2","max_tool_turns":2,"max_retries":2}),
            report("ticket", "turns", 1, Some("0.001000"), 2, 0),
            "tool_turns",
        ),
        (
            "retries",
            json!({"max_tokens_per_ticket":100,"max_cost_per_ticket":"1","max_daily_cost":"2","max_tool_turns":5,"max_retries":0}),
            report("ticket", "retries", 1, Some("0.001000"), 0, 1),
            "retries",
        ),
        (
            "unknown_cost",
            json!({"max_tokens_per_ticket":100,"max_cost_per_ticket":"1","max_daily_cost":"2","max_tool_turns":5,"max_retries":2}),
            report("ticket", "unknown-cost", 1, None, 0, 0),
            "cost_unknown",
        ),
    ] {
        let fixture = make_fixture(&["ticket"], Some(policy(limits)));
        let id = format!("request-{name}");
        let mut request = usage;
        request["request_id"] = json!(id);
        let (status, response) = post(
            &fixture.app,
            "/api/v1/nodes/reports",
            NODE_TOKEN,
            request.clone(),
        )
        .await;
        assert_eq!(status, StatusCode::OK, "{name}: {response}");
        assert_eq!(response["ticket_status"], "budget_exceeded", "{name}");
        assert_eq!(response["budget_reason"], reason, "{name}");
        assert_eq!(response["report_state"], "running", "{name}");
        let (status, duplicate) =
            post(&fixture.app, "/api/v1/nodes/reports", NODE_TOKEN, request).await;
        assert_eq!(status, StatusCode::OK, "{name}: {duplicate}");
        assert_eq!(duplicate["duplicate"], true);
        let (_, detail) = get(&fixture.app, "/api/v1/tickets/ticket").await;
        assert_eq!(detail["version"], 1);
        assert_eq!(
            detail["usage"]["tokens"],
            report("ticket", "ignored", 0, None, 0, 0)["usage"]["tokens"]
                .as_u64()
                .unwrap_or(0)
                + match reason {
                    "ticket_tokens" => 10,
                    _ => 1,
                }
        );
        assert_eq!(detail["status"], "budget_exceeded");
        assert_eq!(detail["reports"][0]["state"], "running");
        assert!(detail.get("budget_policy_json").is_none());
        assert!(detail.get("budget_version").is_none());
        if reason == "unknown_cost" {
            assert!(detail["usage"]["cost_usd"].is_null());
            assert!(detail["usage"]["daily_cost_usd"].is_null());
        }
    }
}

#[tokio::test]
async fn explicit_budget_report_requires_derived_reason_and_rolls_back_mismatch() {
    let fixture = make_fixture(
        &["ticket"],
        Some(policy(json!({"max_tokens_per_ticket":1}))),
    );
    let mut request = report("ticket", "wrong-budget-reason", 1, Some("0.000001"), 0, 0);
    request["state"] = json!("budget_exceeded");
    request["budget_reason"] = json!("daily_tokens");
    let (status, response) = post(&fixture.app, "/api/v1/nodes/reports", NODE_TOKEN, request).await;
    assert_eq!(status, StatusCode::CONFLICT);
    assert_eq!(response["error"]["code"], "budget_reason_mismatch");
    assert_eq!(
        fixture
            .state
            .lock()
            .unwrap()
            .query("SELECT request_id FROM budget_usage_facts", [])
            .unwrap()
            .len(),
        0
    );
    assert_eq!(
        fixture
            .state
            .lock()
            .unwrap()
            .query("SELECT id FROM reports", [])
            .unwrap()
            .len(),
        0
    );

    let mut request = report("ticket", "budget-report", 1, Some("0.000001"), 0, 0);
    request["state"] = json!("budget_exceeded");
    request["budget_reason"] = json!("ticket_tokens");
    let (status, response) = post(&fixture.app, "/api/v1/nodes/reports", NODE_TOKEN, request).await;
    assert_eq!(status, StatusCode::OK, "{response}");
    assert_eq!(response["ticket_status"], "budget_exceeded");
    assert_eq!(response["report_state"], "budget_exceeded");
}

fn seed_usage_without_report(fixture: &Fixture, ticket: &str, request: &str, delta: Value) {
    let mut store = fixture.state.lock().unwrap();
    let delta: loom_protocol::BudgetUsage = serde_json::from_value(delta).unwrap();
    let digest = crate::store::hash(request);
    let tx = store.conn_mut().transaction().unwrap();
    store::apply_budget_usage_tx(&tx, "node", "reports", request, ticket, &delta, &digest).unwrap();
    tx.commit().unwrap();
}

#[tokio::test]
async fn worker_cannot_submit_read_only_daily_tokens() {
    let fixture = make_fixture(&["ticket"], Some(policy(limits())));
    let mut request = report("ticket", "injected-daily-tokens", 1, Some("0"), 0, 0);
    request["usage"]["daily_tokens"] = json!(1);
    let (status, rejection) =
        post(&fixture.app, "/api/v1/nodes/reports", NODE_TOKEN, request).await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert_eq!(rejection["error"]["code"], "invalid_request");
    assert!(fixture
        .state
        .lock()
        .unwrap()
        .query("SELECT id FROM reports", [])
        .unwrap()
        .is_empty());
    assert!(fixture
        .state
        .lock()
        .unwrap()
        .query("SELECT request_id FROM budget_usage_facts", [])
        .unwrap()
        .is_empty());
}

#[tokio::test]
async fn zero_delta_budget_report_uses_persisted_usage_without_double_counting() {
    for (request_suffix, explicit_zero) in [("omitted", false), ("explicit-zero", true)] {
        let fixture = make_fixture(
            &["ticket"],
            Some(policy(json!({"max_tokens_per_ticket":1}))),
        );
        seed_usage_without_report(
            &fixture,
            "ticket",
            &format!("seed-{request_suffix}"),
            json!({"tokens":1,"input_tokens":1,"output_tokens":0,"tool_turns":0,
                   "retries":0,"cost_usd":"0.000000","cost_source":"provider_reported"}),
        );
        let mut mismatched = report("ticket", "wrong-zero-reason", 0, Some("0"), 0, 0);
        mismatched["state"] = json!("budget_exceeded");
        mismatched["budget_reason"] = json!("daily_tokens");
        mismatched.as_object_mut().unwrap().remove("usage");
        let (status, rejection) = post(
            &fixture.app,
            "/api/v1/nodes/reports",
            NODE_TOKEN,
            mismatched,
        )
        .await;
        assert_eq!(status, StatusCode::CONFLICT);
        assert_eq!(rejection["error"]["code"], "budget_reason_mismatch");
        assert!(fixture
            .state
            .lock()
            .unwrap()
            .query("SELECT id FROM reports", [])
            .unwrap()
            .is_empty());

        let mut request = report("ticket", "zero-budget", 0, Some("0.000000"), 0, 0);
        request["state"] = json!("budget_exceeded");
        request["budget_reason"] = json!("ticket_tokens");
        if !explicit_zero {
            request.as_object_mut().unwrap().remove("usage");
        }
        let (status, response) = post(
            &fixture.app,
            "/api/v1/nodes/reports",
            NODE_TOKEN,
            request.clone(),
        )
        .await;
        assert_eq!(status, StatusCode::OK, "{request_suffix}: {response}");
        assert_eq!(response["ticket_status"], "budget_exceeded");
        assert_eq!(response["budget_reason"], "ticket_tokens");
        let (status, replay) =
            post(&fixture.app, "/api/v1/nodes/reports", NODE_TOKEN, request).await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(replay["duplicate"], true);
        let (_, detail) = get(&fixture.app, "/api/v1/tickets/ticket").await;
        assert_eq!(detail["usage"]["tokens"], 1);
        assert_eq!(detail["usage"]["daily_tokens"], 1);
        assert_eq!(detail["usage"]["cost_usd"], "0.000000");
        assert_eq!(detail["reports"].as_array().unwrap().len(), 1);
        assert_eq!(
            fixture
                .state
                .lock()
                .unwrap()
                .query("SELECT request_id FROM budget_usage_facts", [])
                .unwrap()
                .len(),
            1,
            "zero delta must not add another usage fact"
        );
    }

    let fixture = make_fixture(
        &["ticket", "other"],
        Some(policy(
            json!({"max_tokens_per_ticket":1,"max_daily_tokens":1}),
        )),
    );
    seed_usage_without_report(
        &fixture,
        "other",
        "seed-other-ticket",
        json!({"tokens":1,"input_tokens":1,"output_tokens":0,"tool_turns":0,
               "retries":0,"cost_usd":"0.000000","cost_source":"provider_reported"}),
    );
    let mut daily = report("ticket", "zero-daily-budget", 0, Some("0"), 0, 0);
    daily["state"] = json!("budget_exceeded");
    daily["budget_reason"] = json!("daily_tokens");
    let (_, response) = post(&fixture.app, "/api/v1/nodes/reports", NODE_TOKEN, daily).await;
    assert_eq!(response["budget_reason"], "daily_tokens", "{response}");
    let (_, detail) = get(&fixture.app, "/api/v1/tickets/ticket").await;
    assert_eq!(detail["usage"]["tokens"], 0);
    assert_eq!(detail["usage"]["daily_tokens"], 1);

    let fixture = make_fixture(
        &["ticket"],
        Some(policy(json!({"max_tokens_per_ticket":1}))),
    );
    let mut unsupported = report("ticket", "unsupported-zero", 0, Some("0"), 0, 0);
    unsupported["state"] = json!("budget_exceeded");
    unsupported["budget_reason"] = json!("ticket_tokens");
    let (status, rejection) = post(
        &fixture.app,
        "/api/v1/nodes/reports",
        NODE_TOKEN,
        unsupported,
    )
    .await;
    assert_eq!(status, StatusCode::CONFLICT);
    assert_eq!(rejection["error"]["code"], "budget_reason_mismatch");
    assert!(fixture
        .state
        .lock()
        .unwrap()
        .query("SELECT id FROM reports", [])
        .unwrap()
        .is_empty());
}

#[tokio::test]
async fn utc_daily_token_and_cost_aggregates_cross_tickets_without_double_charge() {
    let fixture = make_fixture(
        &["first", "second"],
        Some(policy(
            json!({"max_tokens_per_ticket":10,"max_daily_tokens":10,"max_cost_per_ticket":"1","max_daily_cost":"0.010000","max_tool_turns":10,"max_retries":2}),
        )),
    );
    let (_, first) = post(
        &fixture.app,
        "/api/v1/nodes/reports",
        NODE_TOKEN,
        report("first", "daily-1", 6, Some("0.006000"), 0, 0),
    )
    .await;
    assert_eq!(first["ticket_status"], "running");
    let (_, second) = post(
        &fixture.app,
        "/api/v1/nodes/reports",
        NODE_TOKEN,
        report("second", "daily-2", 4, Some("0.004000"), 0, 0),
    )
    .await;
    assert_eq!(second["ticket_status"], "budget_exceeded");
    assert_eq!(second["budget_reason"], "daily_tokens");
    let (_, detail) = get(&fixture.app, "/api/v1/tickets/second").await;
    assert_eq!(detail["usage"]["daily_tokens"], 10);
    assert_eq!(detail["usage"]["daily_cost_usd"], "0.010000");

    {
        let fixture = make_fixture(
            &["first", "second"],
            Some(policy(
                json!({"max_tokens_per_ticket":100,"max_cost_per_ticket":"1","max_daily_cost":"0.010000","max_tool_turns":10,"max_retries":2}),
            )),
        );
        post(
            &fixture.app,
            "/api/v1/nodes/reports",
            NODE_TOKEN,
            report("first", "daily-cost-1", 1, Some("0.006000"), 0, 0),
        )
        .await;
        let (_, second) = post(
            &fixture.app,
            "/api/v1/nodes/reports",
            NODE_TOKEN,
            report("second", "daily-cost-2", 1, Some("0.004000"), 0, 0),
        )
        .await;
        assert_eq!(second["ticket_status"], "budget_exceeded");
        assert_eq!(second["budget_reason"], "daily_cost", "{second}");
    }
}

#[tokio::test]
async fn daily_tokens_do_not_reuse_the_per_ticket_limit() {
    let fixture = make_fixture(
        &["first", "second"],
        Some(policy(json!({
            "max_tokens_per_ticket": 10,
            "max_daily_cost": "1"
        }))),
    );
    let (_, first) = post(
        &fixture.app,
        "/api/v1/nodes/reports",
        NODE_TOKEN,
        report("first", "ticket-token-limit", 10, Some("0.001000"), 0, 0),
    )
    .await;
    assert_eq!(first["ticket_status"], "budget_exceeded");
    assert_eq!(first["budget_reason"], "ticket_tokens");

    let (_, second) = post(
        &fixture.app,
        "/api/v1/nodes/reports",
        NODE_TOKEN,
        report("second", "independent-ticket", 1, Some("0.001000"), 0, 0),
    )
    .await;
    assert_eq!(second["ticket_status"], "running", "{second}");
    assert!(second["budget_reason"].is_null());
    let (_, detail) = get(&fixture.app, "/api/v1/tickets/second").await;
    assert_eq!(detail["status"], "running");
    assert_eq!(detail["usage"]["tokens"], 1);
    assert_eq!(detail["usage"]["daily_tokens"], 11);
    assert!(detail["budget"].get("max_daily_tokens").is_none());
}

#[tokio::test]
async fn poll_attaches_budget_and_a_new_report_cannot_enable_more_execution() {
    let fixture = make_fixture(&["ticket"], Some(policy(limits())));
    {
        let store = fixture.state.lock().unwrap();
        store
            .conn()
            .execute(
                "UPDATE assignments SET acknowledged_at=NULL WHERE ticket_id='ticket'",
                [],
            )
            .unwrap();
        store
            .conn()
            .execute(
                "DELETE FROM audits WHERE ticket_id='ticket' AND action='assignment.acknowledged'",
                [],
            )
            .unwrap();
    }
    let poll = json!({"protocol":"loom.node.v1","node_id":"node","installation_id":"installation","request_id":"poll-before","wait_seconds":0});
    let (_, response) = post(
        &fixture.app,
        "/api/v1/nodes/assignments/poll",
        NODE_TOKEN,
        poll,
    )
    .await;
    assert_eq!(response["assignment"]["budget_policy"], json!(limits()));
    assert_eq!(response["assignment"]["budget_version"], 1);
    assert_eq!(response["assignment"]["usage"]["tokens"], 0);
    assert_eq!(response["assignment"]["usage"]["daily_tokens"], 0);

    let mut consumed = limits();
    consumed["max_tokens_per_ticket"] = json!(1);
    {
        let fixture = make_fixture(&["ticket"], Some(policy(consumed)));
        post(
            &fixture.app,
            "/api/v1/nodes/reports",
            NODE_TOKEN,
            report("ticket", "spent", 1, Some("0.000001"), 0, 0),
        )
        .await;
        let (_, response) = post(&fixture.app, "/api/v1/nodes/assignments/poll", NODE_TOKEN, json!({"protocol":"loom.node.v1","node_id":"node","installation_id":"installation","request_id":"poll-after","wait_seconds":0})).await;
        assert!(response["assignment"].is_null(), "{response}");
        let (status, retry) = post(
            &fixture.app,
            "/api/v1/tickets/ticket/retry",
            CLIENT_TOKEN,
            json!({}),
        )
        .await;
        assert_eq!(status, StatusCode::CONFLICT);
        assert_eq!(retry["error"]["code"], "budget_extension_required");
    }
}

#[tokio::test]
async fn budget_extension_requires_confirmation_current_version_and_non_narrowing() {
    let fixture = make_fixture(&["ticket", "legacy"], None);
    fixture
        .state
        .lock()
        .unwrap()
        .initialize_budget("ticket", &policy(json!({"max_tokens_per_ticket":1,"max_daily_tokens":5,"max_cost_per_ticket":"1","max_daily_cost":"2","max_tool_turns":1,"max_retries":0})))
        .unwrap();
    post(
        &fixture.app,
        "/api/v1/nodes/reports",
        NODE_TOKEN,
        report("ticket", "extension-spend", 2, Some("0.100000"), 2, 1),
    )
    .await;
    let app = extension_app(fixture.state.clone());
    let larger = json!({"max_tokens_per_ticket":3,"max_daily_tokens":6,"max_cost_per_ticket":"1","max_daily_cost":"2","max_tool_turns":3,"max_retries":2});
    let body = json!({"ticket_id":"ticket","expected_version":1,"confirmation":true,"budget_policy":larger,"reason":"Reviewed bounded continuation"});
    for (label, mutate, expected) in [
        (
            "confirmation",
            "confirmation",
            "budget_confirmation_required",
        ),
        ("version", "expected_version", "budget_version_conflict"),
    ] {
        let mut invalid = body.clone();
        invalid[mutate] = if label == "confirmation" {
            json!(false)
        } else {
            json!(2)
        };
        let (status, response) = post(
            &app,
            "/api/v1/tickets/ticket/budget-extension",
            CLIENT_TOKEN,
            invalid,
        )
        .await;
        assert_eq!(status, StatusCode::CONFLICT, "{label}: {response}");
        assert_eq!(response["error"]["code"], expected);
    }
    let mut narrowed = body.clone();
    narrowed["budget_policy"]["max_tokens_per_ticket"] = json!(1);
    let (status, response) = post(
        &app,
        "/api/v1/tickets/ticket/budget-extension",
        CLIENT_TOKEN,
        narrowed,
    )
    .await;
    assert_eq!(status, StatusCode::CONFLICT);
    assert_eq!(response["error"]["code"], "budget_narrowing_below_usage");

    for (label, value) in [
        ("reduced-above-current-usage", json!(4)),
        ("removed", Value::Null),
    ] {
        let mut invalid = body.clone();
        if label == "removed" {
            invalid["budget_policy"]
                .as_object_mut()
                .unwrap()
                .remove("max_daily_tokens");
        } else {
            invalid["budget_policy"]["max_daily_tokens"] = value;
        }
        let (status, response) = post(
            &app,
            "/api/v1/tickets/ticket/budget-extension",
            CLIENT_TOKEN,
            invalid,
        )
        .await;
        assert_eq!(status, StatusCode::CONFLICT, "{label}: {response}");
        assert_eq!(response["error"]["code"], "budget_narrowing_below_usage");
    }

    for invalid_limit in [0, 10_000_001] {
        let mut invalid = body.clone();
        invalid["budget_policy"]["max_daily_tokens"] = json!(invalid_limit);
        let (status, response) = post(
            &app,
            "/api/v1/tickets/ticket/budget-extension",
            CLIENT_TOKEN,
            invalid,
        )
        .await;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{response}");
        assert_eq!(response["error"]["code"], "invalid_request");
    }

    let mut legacy = body.clone();
    legacy["ticket_id"] = json!("legacy");
    let (status, response) = post(
        &app,
        "/api/v1/tickets/legacy/budget-extension",
        CLIENT_TOKEN,
        legacy,
    )
    .await;
    assert_eq!(status, StatusCode::CONFLICT);
    assert_eq!(response["error"]["code"], "budget_not_configured");

    let assignments_before = fixture
        .state
        .lock()
        .unwrap()
        .query("SELECT id FROM assignments", [])
        .unwrap()
        .len();
    let grants_before = fixture
        .state
        .lock()
        .unwrap()
        .query("SELECT id FROM grants", [])
        .unwrap()
        .len();
    let (status, response) = post(
        &app,
        "/api/v1/tickets/ticket/budget-extension",
        CLIENT_TOKEN,
        body,
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{response}");
    assert_eq!(response["id"], "ticket");
    assert_eq!(response["version"], 2);
    assert_eq!(response["status"], "budget_exceeded");
    assert_eq!(response["budget"]["max_tokens_per_ticket"], 3);
    assert_eq!(response["budget"]["max_daily_tokens"], 6);
    assert_eq!(response["usage"]["tokens"], 2);
    assert_eq!(response["budget_extension"]["retry_triggered"], false);
    {
        let store = fixture.state.lock().unwrap();
        assert_eq!(
            store.query("SELECT id FROM assignments", []).unwrap().len(),
            assignments_before
        );
        assert_eq!(
            store.query("SELECT id FROM grants", []).unwrap().len(),
            grants_before
        );
        assert_eq!(
            store
                .query(
                    "SELECT * FROM budget_extensions WHERE ticket_id='ticket' AND new_version=2",
                    []
                )
                .unwrap()
                .len(),
            1
        );
        let audits = store.audits(Some("ticket")).unwrap();
        assert!(audits
            .iter()
            .any(|entry| entry["action"] == "ticket.budget_extended"));
        assert!(store.verify_audit().unwrap());
    }
    let original_reports = response["reports"].clone();

    // Extension itself created no Attempt. Only a later explicit POST after a
    // real center reopen is allowed to issue the original authority's next Attempt.
    let data_dir = fixture._temporary.path().join("db");
    drop(app);
    drop(fixture.app);
    drop(fixture.state);
    let state = Arc::new(State::open(&data_dir, Some(CLIENT_TOKEN)).unwrap());
    let app = router(state.clone());
    let (status, retried) = post(
        &app,
        "/api/v1/tickets/ticket/retry",
        CLIENT_TOKEN,
        json!({}),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{retried}");
    assert_eq!(retried["status"], "running");
    assert_eq!(retried["attempt"], 2);
    assert_eq!(retried["version"], 2);
    assert_eq!(retried["usage"]["tokens"], 2);
    assert_eq!(retried["reports"], original_reports);
    assert_eq!(retried["grant_digest"], response["grant_digest"]);
    assert_eq!(retried["node_id"], response["node_id"]);
    assert_eq!(retried["installation_id"], response["installation_id"]);
    assert_eq!(retried["worker_id"], response["worker_id"]);
    assert_eq!(retried["assignments"].as_array().unwrap().len(), 2);
    {
        let store = state.lock().unwrap();
        assert_eq!(
            store.query("SELECT id FROM grants", []).unwrap().len(),
            grants_before
        );
        assert!(store
            .audits(Some("ticket"))
            .unwrap()
            .iter()
            .any(|entry| entry["action"] == "ticket.budget_retried"));
    }
    let (second_status, _) = post(
        &app,
        "/api/v1/tickets/ticket/retry",
        CLIENT_TOKEN,
        json!({}),
    )
    .await;
    assert_eq!(second_status, StatusCode::BAD_REQUEST);
}

#[tokio::test]
async fn budget_extension_can_add_daily_tokens_when_previously_unset() {
    let fixture = make_fixture(
        &["ticket"],
        Some(policy(json!({"max_tokens_per_ticket": 1}))),
    );
    post(
        &fixture.app,
        "/api/v1/nodes/reports",
        NODE_TOKEN,
        report("ticket", "new-daily-limit-spend", 2, Some("0"), 0, 0),
    )
    .await;
    let app = extension_app(fixture.state.clone());
    let (status, response) = post(
        &app,
        "/api/v1/tickets/ticket/budget-extension",
        CLIENT_TOKEN,
        json!({
            "ticket_id": "ticket",
            "expected_version": 1,
            "confirmation": true,
            "budget_policy": {"max_tokens_per_ticket": 3, "max_daily_tokens": 3},
            "reason": "Add an independently reviewed daily token ceiling"
        }),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{response}");
    assert_eq!(response["version"], 2);
    assert_eq!(response["budget"]["max_daily_tokens"], 3);
    assert_eq!(response["usage"]["daily_tokens"], 2);
    assert_eq!(response["budget_extension"]["retry_triggered"], false);
}

async fn extended_retry_fixture() -> Fixture {
    let fixture = make_fixture(&["ticket"], None);
    fixture
        .state
        .lock()
        .unwrap()
        .initialize_budget(
            "ticket",
            &policy(json!({"max_tokens_per_ticket":1,"max_cost_per_ticket":"1","max_daily_cost":"2","max_tool_turns":1,"max_retries":0})),
        )
        .unwrap();
    post(
        &fixture.app,
        "/api/v1/nodes/reports",
        NODE_TOKEN,
        report("ticket", "retry-fixture-spend", 2, Some("0.100000"), 2, 1),
    )
    .await;
    let extension = extension_app(fixture.state.clone());
    let (status, response) = post(
        &extension,
        "/api/v1/tickets/ticket/budget-extension",
        CLIENT_TOKEN,
        json!({
            "ticket_id":"ticket","expected_version":1,"confirmation":true,
            "budget_policy":{"max_tokens_per_ticket":3,"max_cost_per_ticket":"1","max_daily_cost":"2","max_tool_turns":3,"max_retries":2},
            "reason":"Reviewed explicit retry fixture"
        }),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{response}");
    fixture
}

async fn retry_rejection(fixture: &Fixture, expected: &str) -> Value {
    let before = get(&fixture.app, "/api/v1/tickets/ticket").await.1;
    let (status, response) = post(
        &fixture.app,
        "/api/v1/tickets/ticket/retry",
        CLIENT_TOKEN,
        json!({}),
    )
    .await;
    assert_eq!(status, StatusCode::CONFLICT, "{response}");
    assert_eq!(response["error"]["code"], expected);
    let after = get(&fixture.app, "/api/v1/tickets/ticket").await.1;
    assert_eq!(
        after, before,
        "Rejected retry changed authoritative history"
    );
    response
}

#[tokio::test]
async fn budget_retry_does_not_apply_ticket_token_limit_to_daily_usage() {
    let fixture = extended_retry_fixture().await;
    fixture
        .state
        .lock()
        .unwrap()
        .conn()
        .execute(
            "UPDATE daily_budget_usage SET tokens=3 WHERE day=(SELECT utc_day FROM budget_usage_facts WHERE request_id='retry-fixture-spend')",
            [],
        )
        .unwrap();
    let (status, response) = post(
        &fixture.app,
        "/api/v1/tickets/ticket/retry",
        CLIENT_TOKEN,
        json!({}),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{response}");
    assert_eq!(response["status"], "running");
    assert_eq!(response["usage"]["daily_tokens"], 3);
    assert!(response["budget"].get("max_daily_tokens").is_none());
}

#[tokio::test]
async fn budget_retry_router_rechecks_stale_version_usage_unknown_cost_and_cancel() {
    let stale = extended_retry_fixture().await;
    stale
        .state
        .lock()
        .unwrap()
        .conn()
        .execute("UPDATE tickets SET budget_version=3 WHERE id='ticket'", [])
        .unwrap();
    retry_rejection(&stale, "budget_version_conflict").await;

    let exceeded = extended_retry_fixture().await;
    exceeded
        .state
        .lock()
        .unwrap()
        .conn()
        .execute(
            "UPDATE ticket_budget_usage SET tokens=3 WHERE ticket_id='ticket'",
            [],
        )
        .unwrap();
    retry_rejection(&exceeded, "budget_usage_still_exceeded").await;

    let unknown = extended_retry_fixture().await;
    unknown
        .state
        .lock()
        .unwrap()
        .conn()
        .execute(
            "UPDATE ticket_budget_usage SET cost_unknown=1,cost_micros=NULL WHERE ticket_id='ticket'",
            [],
        )
        .unwrap();
    retry_rejection(&unknown, "budget_cost_unknown").await;

    let cancelled = extended_retry_fixture().await;
    crate::maintenance::cancel(&cancelled.state.lock().unwrap(), "ticket").unwrap();
    let before = cancelled.state.lock().unwrap().detail("ticket").unwrap();
    let (status, _) = post(
        &cancelled.app,
        "/api/v1/tickets/ticket/retry",
        CLIENT_TOKEN,
        json!({}),
    )
    .await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert_eq!(
        cancelled.state.lock().unwrap().detail("ticket").unwrap(),
        before
    );
}

#[tokio::test]
async fn cancellation_revocation_unknown_effects_and_legacy_tickets_keep_independent_semantics() {
    let fixture = make_fixture(&["ticket", "cancelled", "revoked", "legacy"], None);
    for id in ["ticket", "cancelled", "revoked"] {
        fixture
            .state
            .lock()
            .unwrap()
            .initialize_budget(id, &policy(json!({"max_tokens_per_ticket":1})))
            .unwrap();
    }
    crate::maintenance::cancel(&fixture.state.lock().unwrap(), "ticket").unwrap();
    crate::maintenance::cancel(&fixture.state.lock().unwrap(), "cancelled").unwrap();
    let mut unknown = report("ticket", "unknown-over-budget", 2, Some("0.010000"), 0, 0);
    unknown["state"] = json!("unknown");
    unknown["cancel_acknowledged"] = json!(true);
    unknown["effects"] = json!([{"effect_id":"effect-unknown","input_digest":"actual-input","status":"unknown","evidence":[{"kind":"host_pending"}],"artifacts":[]}]);
    let (status, response) = post(&fixture.app, "/api/v1/nodes/reports", NODE_TOKEN, unknown).await;
    assert_eq!(status, StatusCode::OK, "{response}");
    assert_eq!(response["ticket_status"], "reconciling");
    assert_eq!(response["budget_reason"], "ticket_tokens");
    let (_, detail) = get(&fixture.app, "/api/v1/tickets/ticket").await;
    assert_eq!(detail["status"], "reconciling");
    assert_eq!(detail["effects"][0]["status"], "unknown");
    assert_eq!(detail["reports"][0]["state"], "unknown");

    let mut cancelled = report("cancelled", "cancel-over-budget", 2, Some("0.010000"), 0, 0);
    cancelled["state"] = json!("cancelled");
    cancelled["cancel_acknowledged"] = json!(true);
    let (status, response) =
        post(&fixture.app, "/api/v1/nodes/reports", NODE_TOKEN, cancelled).await;
    assert_eq!(status, StatusCode::OK, "{response}");
    assert_eq!(response["ticket_status"], "cancelled");
    let (_, detail) = get(&fixture.app, "/api/v1/tickets/cancelled").await;
    assert_eq!(detail["status"], "cancelled");
    assert_eq!(detail["reports"][0]["state"], "cancelled");

    let (_, legacy) = get(&fixture.app, "/api/v1/tickets/legacy").await;
    assert_eq!(legacy["version"], 1);
    assert!(legacy["budget"].is_null());
    assert_eq!(legacy["usage"]["tokens"], 0);
    let (_, list) = get(&fixture.app, "/api/v1/tickets?limit=10").await;
    let listed = list["tickets"]
        .as_array()
        .unwrap()
        .iter()
        .find(|ticket| ticket["id"] == "legacy")
        .unwrap();
    assert_eq!(listed["version"], 1);
    assert!(listed["budget"].is_null());
    assert!(listed.get("budget_policy_json").is_none());
    assert!(listed.get("budget_version").is_none());
    assert!(listed["usage"].is_object());
    let (status, response) = post(
        &fixture.app,
        "/api/v1/nodes/reports",
        NODE_TOKEN,
        report("legacy", "legacy-usage", 999999, Some("50.000000"), 0, 0),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{response}");
    assert_eq!(response["ticket_status"], "running");

    fixture
        .state
        .lock()
        .unwrap()
        .conn()
        .execute(
            "UPDATE grants SET version=2,revoked_at='2026-01-02T00:00:00Z' WHERE id='grant'",
            [],
        )
        .unwrap();
    let mut revoked = report("revoked", "revoked-over-budget", 2, Some("0.010000"), 0, 0);
    revoked["state"] = json!("unknown");
    revoked["effects"] = json!([{"effect_id":"effect-revoked-unknown","input_digest":"revoked-input","status":"unknown","evidence":[{"kind":"host_pending"}],"artifacts":[]}]);
    let (status, response) = post(&fixture.app, "/api/v1/nodes/reports", NODE_TOKEN, revoked).await;
    assert_eq!(status, StatusCode::OK, "{response}");
    assert_eq!(response["ticket_status"], "reconciling");
    let (_, detail) = get(&fixture.app, "/api/v1/tickets/revoked").await;
    assert_eq!(detail["status"], "reconciling");
    assert_eq!(detail["reports"][0]["state"], "unknown");
    assert_eq!(detail["effects"][0]["status"], "unknown");
}

#[tokio::test]
async fn explicit_node_usage_event_is_atomic_and_idempotent() {
    let fixture = make_fixture(
        &["ticket"],
        Some(policy(
            json!({"max_tokens_per_ticket":1,"max_cost_per_ticket":"1"}),
        )),
    );
    let event = json!({
        "protocol":"loom.node.v1","node_id":"node","installation_id":"installation",
        "request_id":"event-usage","ticket_id":"ticket","assignment_id":"assignment-ticket",
        "lease_epoch":1,"kind":"activity","activity":"Provider usage observed",
        "session_ref":{"assignment_id":"assignment-ticket"},
        "usage":{"tokens":2,"input_tokens":1,"output_tokens":1,"tool_turns":1,
                 "retries":0,"cost_usd":"0.125001","cost_source":"provider_reported"}
    });
    let (status, response) = post(
        &fixture.app,
        "/api/v1/nodes/events",
        NODE_TOKEN,
        event.clone(),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{response}");
    assert_eq!(response["budget_reason"], "ticket_tokens");
    let (_, replay) = post(&fixture.app, "/api/v1/nodes/events", NODE_TOKEN, event).await;
    assert_eq!(replay["duplicate"], true);
    let (_, detail) = get(&fixture.app, "/api/v1/tickets/ticket").await;
    assert_eq!(detail["status"], "budget_exceeded");
    assert_eq!(
        detail["usage"]["tokens"], 2,
        "over-limit deltas remain fully recorded"
    );
    assert_eq!(detail["usage"]["cost_usd"], "0.125001");
    assert_eq!(detail["usage"]["cost_source"], "provider_reported");
    assert_eq!(detail["messages"].as_array().unwrap().len(), 1);
    let store = fixture.state.lock().unwrap();
    assert_eq!(
        store
            .query("SELECT request_id FROM budget_usage_facts", [])
            .unwrap()
            .len(),
        1
    );
}

#[tokio::test]
async fn restart_preserves_budget_usage_cursor_and_duplicate_receipt() {
    let fixture = make_fixture(
        &["ticket"],
        Some(policy(
            json!({"max_tokens_per_ticket":4,"max_cost_per_ticket":"1"}),
        )),
    );
    let data_dir = fixture._temporary.path().join("db");
    let request = report("ticket", "restart-usage", 3, Some("0.125000"), 1, 0);
    let (_, first) = post(
        &fixture.app,
        "/api/v1/nodes/reports",
        NODE_TOKEN,
        request.clone(),
    )
    .await;
    assert_eq!(first["ticket_status"], "running");
    drop(fixture.app);
    drop(fixture.state);

    let state = Arc::new(State::open(&data_dir, Some(CLIENT_TOKEN)).unwrap());
    let app = router(state.clone());
    let (_, duplicate) = post(&app, "/api/v1/nodes/reports", NODE_TOKEN, request).await;
    assert_eq!(duplicate["duplicate"], true);
    let (_, detail) = get(&app, "/api/v1/tickets/ticket").await;
    assert_eq!(detail["version"], 1);
    assert_eq!(detail["usage"]["tokens"], 3);
    assert_eq!(detail["usage"]["tool_turns"], 1);
    assert_eq!(detail["usage"]["cost_usd"], "0.125000");
    assert_eq!(detail["budget"]["max_tokens_per_ticket"], 4);
    let store = state.lock().unwrap();
    assert_eq!(
        store
            .query(
                "SELECT request_id FROM budget_usage_facts WHERE request_id='restart-usage'",
                []
            )
            .unwrap()
            .len(),
        1
    );
    assert_eq!(
        store
            .query(
                "SELECT state FROM reports WHERE request_id='restart-usage'",
                []
            )
            .unwrap()
            .len(),
        1
    );
}

#[tokio::test]
async fn live_agent_create_requires_budget_without_creating_grant_or_ticket() {
    let fixture = make_fixture(&[], None);
    let before = fixture
        .state
        .lock()
        .unwrap()
        .query("SELECT id FROM tickets", [])
        .unwrap()
        .len();
    let grants = fixture
        .state
        .lock()
        .unwrap()
        .query("SELECT id FROM grants", [])
        .unwrap()
        .len();
    let (status, response) = post(
        &fixture.app,
        "/api/v1/tickets",
        CLIENT_TOKEN,
        json!({
            "project_id":"project","objective":"Configured paid Agent work","kind":"model_text",
            "provider":"loom-stub","model":"loom-stub-v1","grant_id":"grant","node_id":"node"
        }),
    )
    .await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert_eq!(response["error"]["code"], "budget_required");
    let store = fixture.state.lock().unwrap();
    assert_eq!(
        store.query("SELECT id FROM tickets", []).unwrap().len(),
        before
    );
    assert_eq!(
        store.query("SELECT id FROM grants", []).unwrap().len(),
        grants
    );
}
