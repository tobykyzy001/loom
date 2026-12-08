//! Read-only Planner HTTP handlers. Composition and client authentication stay
//! in the API router; this module never adds a Ticket-confirmation write path.

use crate::api::*;
use axum::extract::State as AppState;
use axum::{extract::rejection::JsonRejection, Json};
use loom_protocol::{PlanDraft, PlanDraftEdit, PlanDraftRequest};
use serde::Deserialize;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct EditPlanDraftHttpRequest {
    draft: PlanDraft,
    edit: PlanDraftEdit,
}

fn strict_plan_json<T>(request: Result<Json<T>, JsonRejection>) -> ApiResult<T> {
    request
        .map_err(|_| {
            ApiError::bad(
                "Plan schema, duplicate keys, unknown fields, bounds or value types are invalid",
            )
        })
        .map(|Json(body)| body)
}

pub(crate) async fn create_plan(
    AppState(state): AppState<Arc<State>>,
    request: Result<Json<PlanDraftRequest>, JsonRejection>,
) -> ApiResult<Json<PlanDraft>> {
    let body = strict_plan_json(request)?;
    let store = state.lock()?;
    let draft = crate::planner::generate_plan_draft(&store, &body, chrono::Utc::now())?;
    Ok(Json(draft))
}

pub(crate) async fn edit_plan(
    AppState(state): AppState<Arc<State>>,
    request: Result<Json<EditPlanDraftHttpRequest>, JsonRejection>,
) -> ApiResult<Json<PlanDraft>> {
    let body = strict_plan_json(request)?;
    let store = state.lock()?;
    let draft =
        crate::planner::edit_plan_draft(&store, &body.draft, &body.edit, chrono::Utc::now())?;
    Ok(Json(draft))
}

pub(crate) async fn discard_plan(
    request: Result<Json<PlanDraft>, JsonRejection>,
) -> ApiResult<Json<PlanDraft>> {
    let draft = strict_plan_json(request)?;
    Ok(Json(crate::planner::discard_plan_draft(&draft)?))
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::{
        body::{to_bytes, Body},
        http::{Request, StatusCode},
        routing::post,
        Router,
    };
    use loom_protocol::{
        ObjectiveText, PlanDraftStatus, PlanGapCode, StepText, PLAN_DRAFT_EDIT_SCHEMA,
        PLAN_DRAFT_REQUEST_SCHEMA,
    };
    use rusqlite::params;
    use serde_json::{json, Value};
    use std::sync::Mutex;
    use tower::ServiceExt;

    struct Fixture {
        _temporary: tempfile::TempDir,
        state: Arc<State>,
    }

    fn fixture() -> Fixture {
        let temporary = tempfile::tempdir().unwrap();
        let store = crate::store::Store::open(temporary.path()).unwrap();
        let at = chrono::Utc::now().to_rfc3339();
        store
            .conn()
            .execute(
                "INSERT INTO projects(id,name,root,mode,version,created_at,inventory) VALUES('project-a','Plan Router Project','/private/plan-router','read_write',1,?1,?2)",
                params![at, json!({"form":"working_tree","revision":"abc123","dirty":false}).to_string()],
            )
            .unwrap();
        store
            .conn()
            .execute(
                "INSERT INTO nodes(id,installation_id,public_key,token_hash,status,capabilities,workers,inventory,registered_at,last_heartbeat) VALUES('node-a','installation-a','private-key','private-token','online',?1,?2,?3,?4,?4)",
                params![
                    json!([{"ticket_kind":"read_summary","permission":"read"}]).to_string(),
                    json!([{"worker_id":"worker-a","status":"online","capabilities":[{"ticket_kind":"read_summary","permission":"read"}]},{"worker_id":"worker-b","status":"online","capabilities":[{"ticket_kind":"read_summary","permission":"read"}]}]).to_string(),
                    json!({"project_roots":{"project-a":"/private/plan-router"},"private_transcript":"not a planner input"}).to_string(),
                    at
                ],
            )
            .unwrap();
        store
            .conn()
            .execute(
                "INSERT INTO project_bindings(id,project_id,node_id,installation_id,worker_id,root_scope,binding_digest,approved_at) VALUES('binding-a','project-a','node-a','installation-a','worker-a','/private/plan-router','digest-a',?1)",
                [&at],
            )
            .unwrap();
        store
            .conn()
            .execute(
                "INSERT INTO grants(id,project_id,node_id,worker_id,installation_id,operations,version,digest,created_at,project_binding_id) VALUES('grant-a','project-a','node-a','worker-a','installation-a','[\"read\"]',1,'grant-digest',?1,'binding-a')",
                [&at],
            )
            .unwrap();
        store
            .conn()
            .execute(
                "INSERT INTO memories(id,project_id,content,scope,version,created_at,updated_at) VALUES('memory-a','project-a','private confirmed memory','project',1,?1,?1)",
                [&at],
            )
            .unwrap();
        let state = Arc::new(State {
            store: Arc::new(Mutex::new(store)),
            bootstrap_token: "isolated-plan-router".into(),
            bootstrap_token_written: false,
            web_dir: None,
            work_changed: Arc::new(tokio::sync::Notify::new()),
        });
        Fixture {
            _temporary: temporary,
            state,
        }
    }

    fn router(state: Arc<State>) -> Router {
        Router::new()
            .route("/plans", post(create_plan).put(edit_plan))
            .route("/plans/discard", post(discard_plan))
            .with_state(state)
    }

    fn request() -> Value {
        json!({
            "schema": PLAN_DRAFT_REQUEST_SCHEMA,
            "objective": "Plan through a real Router",
            "steps": ["Read only authorized metadata", "Return a draft"],
            "selection": {
                "project_id": "project-a",
                "grant_id": "grant-a",
                "node_id": "node-a",
                "installation_id": "installation-a",
                "worker_id": "worker-a"
            },
            "confirmed_memory_ids": ["memory-a"],
            "kind": "read_summary",
            "relative_path": "README.md"
        })
    }

    async fn send(app: &Router, method: &str, uri: &str, body: Value) -> (StatusCode, Value) {
        let response = app
            .clone()
            .oneshot(
                Request::builder()
                    .method(method)
                    .uri(uri)
                    .header("content-type", "application/json")
                    .body(Body::from(serde_json::to_vec(&body).unwrap()))
                    .unwrap(),
            )
            .await
            .unwrap();
        let status = response.status();
        let bytes = to_bytes(response.into_body(), 2 * 1024 * 1024)
            .await
            .unwrap();
        let value = if bytes.is_empty() {
            Value::Null
        } else {
            serde_json::from_slice(&bytes).unwrap()
        };
        (status, value)
    }

    fn snapshot(state: &State) -> Vec<(String, Vec<Value>)> {
        let store = state.lock().unwrap();
        let tables = store
            .query(
                "SELECT name FROM sqlite_master WHERE type='table' AND name NOT LIKE 'sqlite_%' ORDER BY name",
                [],
            )
            .unwrap();
        tables
            .into_iter()
            .map(|table| {
                let name = table["name"].as_str().unwrap().to_owned();
                let rows = store
                    .query(
                        &format!(
                            "SELECT rowid AS _snapshot_rowid,* FROM \"{name}\" ORDER BY rowid"
                        ),
                        [],
                    )
                    .unwrap();
                (name, rows)
            })
            .collect()
    }

    #[tokio::test]
    async fn create_edit_discard_pipeline_is_strict_and_leaves_database_unchanged() {
        let fixture = fixture();
        let app = router(fixture.state.clone());
        let before = snapshot(&fixture.state);

        let mut malformed = request();
        malformed["unexpected"] = json!(true);
        let (status, _) = send(&app, "POST", "/plans", malformed).await;
        assert_eq!(status, StatusCode::BAD_REQUEST);

        let (status, created) = send(&app, "POST", "/plans", request()).await;
        assert_eq!(status, StatusCode::OK, "{created}");
        assert_eq!(created["ticket"]["ready_for_confirmation"], true);
        assert_eq!(created["ticket"]["selection"]["worker_id"], "worker-a");
        assert_eq!(created["memories"].as_array().unwrap().len(), 1);
        let encoded = created.to_string();
        assert!(!encoded.contains("private confirmed memory"));
        assert!(!encoded.contains("private_transcript"));
        assert!(!encoded.contains("/private/plan-router"));

        let edit = json!({
            "schema": PLAN_DRAFT_EDIT_SCHEMA,
            "expected_revision": 1,
            "objective": ObjectiveText::parse("Edited through the Router").unwrap(),
            "steps": [StepText::parse("Keep this a draft").unwrap()]
        });
        let (status, edited) =
            send(&app, "PUT", "/plans", json!({"draft":created, "edit":edit})).await;
        assert_eq!(status, StatusCode::OK, "{edited}");
        assert_eq!(edited["revision"], 2);
        assert_eq!(edited["objective"], "Edited through the Router");
        assert_eq!(edited["ticket"]["ready_for_confirmation"], true);

        let (status, discarded) = send(&app, "POST", "/plans/discard", edited).await;
        assert_eq!(status, StatusCode::OK, "{discarded}");
        assert_eq!(discarded["revision"], 3);
        assert_eq!(discarded["status"], "discarded");
        let discarded: PlanDraft = serde_json::from_value(discarded).unwrap();
        assert_eq!(discarded.status, PlanDraftStatus::Discarded);
        assert!(!discarded.ticket.ready_for_confirmation);

        assert_eq!(snapshot(&fixture.state), before);
        let store = fixture.state.lock().unwrap();
        for table in [
            "tickets",
            "grants",
            "assignments",
            "messages",
            "effects",
            "audits",
        ] {
            let count = store
                .query(&format!("SELECT COUNT(*) AS count FROM {table}"), [])
                .unwrap()[0]["count"]
                .as_i64()
                .unwrap();
            let expected = if table == "grants" { 1 } else { 0 };
            assert_eq!(count, expected, "{table} changed through draft routes");
        }
    }

    #[tokio::test]
    async fn router_returns_revocation_gap_without_another_worker_or_business_write() {
        let fixture = fixture();
        fixture
            .state
            .lock()
            .unwrap()
            .conn()
            .execute(
                "UPDATE grants SET revoked_at=?1,version=2 WHERE id='grant-a'",
                [crate::now()],
            )
            .unwrap();
        let app = router(fixture.state.clone());
        let before = snapshot(&fixture.state);
        let (status, draft) = send(&app, "POST", "/plans", request()).await;
        assert_eq!(status, StatusCode::OK, "{draft}");
        let draft: PlanDraft = serde_json::from_value(draft).unwrap();
        assert!(!draft.ticket.ready_for_confirmation);
        assert!(draft
            .gaps
            .iter()
            .any(|gap| gap.code == PlanGapCode::GrantRevoked));
        assert_eq!(draft.selection.worker_id.unwrap().as_str(), "worker-a");
        assert_eq!(draft.selection.grant_id.unwrap().as_str(), "grant-a");
        assert_eq!(snapshot(&fixture.state), before);
    }
}
