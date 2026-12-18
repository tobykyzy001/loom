use super::*;
use axum::body::Body;
use base64::{engine::general_purpose::STANDARD, Engine as _};
use rusqlite::params;
// Existing Axum Body reader keeps this production-route regression dependency-free.
use std::{
    path::Path,
    sync::{Arc, Mutex},
};
use tower::ServiceExt;
async fn artifact_response_with_query(
    app: &Router,
    ticket: &str,
    artifact: &str,
    query: &str,
) -> (StatusCode, Value) {
    let response = app
        .clone()
        .oneshot(
            axum::extract::Request::builder()
                .method("GET")
                .uri(format!(
                    "/api/v1/tickets/{ticket}/artifacts/{artifact}{query}"
                ))
                .header(
                    header::AUTHORIZATION,
                    "Bearer artifact-reader-test-token-12345",
                )
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    let status = response.status();
    let body = serde_json::from_slice(
        &axum::body::to_bytes(response.into_body(), 1024 * 1024)
            .await
            .unwrap(),
    )
    .unwrap();
    (status, body)
}

async fn artifact_response(app: &Router, ticket: &str, artifact: &str) -> (StatusCode, Value) {
    artifact_response_with_query(app, ticket, artifact, "").await
}

#[tokio::test]
async fn artifact_read_binds_scope_path_integrity_and_utf8() {
    const TOKEN: &str = "artifact-reader-test-token-12345";
    const ARTIFACT_ID: &str = "11111111-1111-4111-8111-111111111111";
    const BINARY_ID: &str = "22222222-2222-4222-8222-222222222222";
    const OVERSIZED_ID: &str = "44444444-4444-4444-8444-444444444444";
    const GOOD: &[u8] = "owned artifact text\nwith exact UTF-8 bytes: ✓ 中文\n".as_bytes();
    let directory = tempfile::tempdir().unwrap();
    let store = crate::store::Store::open(directory.path()).unwrap();
    store
        .set_setting("client_token_hash", &crate::store::hash(TOKEN))
        .unwrap();
    // Directly seeded reader rows/files are deliberately not claims that a
    // producer, worker, upload or successful task execution occurred.
    store.conn().execute_batch(
        "INSERT INTO projects(id,name,root,mode,version,created_at,inventory) VALUES('project','Artifact reader fixture','/owned/artifact-reader','read_only',1,'2026-01-01T00:00:00Z','{}');
         INSERT INTO grants(id,project_id,node_id,worker_id,installation_id,operations,version,digest,created_at) VALUES('grant','project','node','worker','installation','[\"read\"]',1,'grant-digest','2026-01-01T00:00:00Z');
         INSERT INTO tickets(id,project_id,objective,kind,relative_path,content,status,grant_id,grant_digest,node_id,installation_id,worker_id,attempt,cancel_requested,created_at,updated_at) VALUES
           ('ticket','project','Reader fixture','read_summary','README.md',NULL,'pending','grant','grant-digest','node','installation','worker',0,0,'2026-01-01T00:00:00Z','2026-01-01T00:00:00Z'),
           ('other-ticket','project','Other reader fixture','read_summary','OTHER.md',NULL,'pending','grant','grant-digest','node','installation','worker',0,0,'2026-01-01T00:00:00Z','2026-01-01T00:00:00Z');",
    ).unwrap();
    let seed_artifact = |id: &str, bytes: &[u8], name: &str| {
        store.conn().execute(
            "INSERT INTO artifacts(id,ticket_id,assignment_id,origin_node_id,name,media_type,size_bytes,sha256,storage_name,location,lineage,created_at) VALUES(?1,'ticket','reader-fixture','node',?2,'text/plain',?3,?4,?5,?6,'[]','2026-01-01T00:00:00Z')",
            params![id,name,bytes.len() as i64,sha256(bytes),format!("{id}.artifact"),format!("loom://artifact/{id}")],
        ).unwrap();
        std::fs::write(
            store.root.join("artifacts").join(format!("{id}.artifact")),
            bytes,
        )
        .unwrap();
    };
    seed_artifact(ARTIFACT_ID, GOOD, "owned.txt");
    seed_artifact(BINARY_ID, &[0xff, 0xfe, 0x00], "binary-fixture.txt");
    let oversized = vec![0xa5; MAX_INLINE_ARTIFACT_BYTES + 1];
    seed_artifact(OVERSIZED_ID, &[0xa5], "oversized.bin");
    std::fs::write(
        store
            .root
            .join("artifacts")
            .join(format!("{OVERSIZED_ID}.artifact")),
        &oversized,
    )
    .unwrap();
    store
        .conn()
        .execute(
            "UPDATE artifacts SET size_bytes=?2,sha256=?3 WHERE id=?1",
            params![
                OVERSIZED_ID,
                MAX_INLINE_ARTIFACT_BYTES as i64,
                sha256(&oversized)
            ],
        )
        .unwrap();
    // The physical file is one byte larger than its declared cap-sized
    // record, with a matching digest for all actual bytes.
    let state = Arc::new(State {
        store: Arc::new(Mutex::new(store)),
        bootstrap_token: TOKEN.into(),
        bootstrap_token_written: false,
        web_dir: None,
        work_changed: Arc::new(tokio::sync::Notify::new()),
    });
    let app = router(state.clone());
    let path = state
        .lock()
        .unwrap()
        .root
        .join("artifacts")
        .join(format!("{ARTIFACT_ID}.artifact"));
    assert!(path.is_file());

    let (status, body) = artifact_response(&app, "ticket", ARTIFACT_ID).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    for (key, expected) in [
        ("id", Value::from(ARTIFACT_ID)),
        ("ticket_id", Value::from("ticket")),
        ("assignment_id", Value::from("reader-fixture")),
        ("origin_node_id", Value::from("node")),
        ("name", Value::from("owned.txt")),
        ("media_type", Value::from("text/plain")),
        (
            "storage_name",
            Value::from(format!("{ARTIFACT_ID}.artifact")),
        ),
        (
            "location",
            Value::from(format!("loom://artifact/{ARTIFACT_ID}")),
        ),
        ("sha256", Value::from(sha256(GOOD))),
    ] {
        assert_eq!(body["artifact"][key], expected, "{key}");
    }
    assert_eq!(body["artifact"]["size_bytes"], GOOD.len());
    assert_eq!(body["size_bytes"], GOOD.len());
    assert_eq!(body["content"], String::from_utf8(GOOD.to_vec()).unwrap());
    assert_eq!(body["content"].as_str().unwrap().as_bytes(), GOOD);
    assert_eq!(body["encoding"], "utf8");
    assert_eq!(body["truncated"], false);
    assert_eq!(body["artifact"]["code_evidence"], Value::Null);
    assert!(body["artifact"].get("code_evidence_json").is_none());

    for query in ["", "?encoding=utf8"] {
        let (status, body) = artifact_response_with_query(&app, "ticket", ARTIFACT_ID, query).await;
        assert_eq!(status, StatusCode::OK, "{query}: {body}");
        assert_eq!(body["encoding"], "utf8");
        assert_eq!(body["size_bytes"], GOOD.len());
        assert_eq!(body["content"].as_str().unwrap().as_bytes(), GOOD);
        let (status, base64) =
            artifact_response_with_query(&app, "ticket", ARTIFACT_ID, "?encoding=base64").await;
        assert_eq!(status, StatusCode::OK, "{base64}");
        assert_eq!(base64["encoding"], "base64");
        assert_eq!(base64["truncated"], false);
        assert_eq!(base64["size_bytes"], GOOD.len());
        assert_eq!(base64["artifact"]["sha256"], sha256(GOOD));
        assert_eq!(base64["artifact"]["size_bytes"], GOOD.len());
        assert_eq!(
            STANDARD
                .decode(base64["content"].as_str().unwrap())
                .unwrap(),
            GOOD
        );
    }
    let (status, missing) =
        artifact_response(&app, "ticket", "33333333-3333-4333-8333-333333333333").await;
    assert_eq!(status, StatusCode::NOT_FOUND, "{missing}");
    assert_eq!(missing["error"]["code"], "not_found");

    let (status, body) = artifact_response(&app, "other-ticket", ARTIFACT_ID).await;
    assert_eq!(status, StatusCode::FORBIDDEN, "{body}");
    assert_eq!(body["error"]["code"], "artifact_scope");
    assert!(body.get("content").is_none());
    assert!(!body.to_string().contains("owned artifact text"));
    let (status, body) =
        artifact_response_with_query(&app, "other-ticket", ARTIFACT_ID, "?encoding=base64").await;
    assert_eq!(status, StatusCode::FORBIDDEN, "{body}");
    assert_eq!(body["error"]["code"], "artifact_scope");
    assert!(body.get("content").is_none());
    assert!(!body.to_string().contains("owned artifact text"));

    let location_error = |body: &Value| {
        assert_eq!(body["error"]["code"], "artifact_location", "{body}");
        assert!(!body
            .to_string()
            .contains(directory.path().to_string_lossy().as_ref()));
    };
    let update_metadata = |field: &str, value: Value| {
        let value = match value {
            Value::String(value) => rusqlite::types::Value::Text(value),
            Value::Number(value) => value.as_i64().map_or_else(
                || rusqlite::types::Value::Real(value.as_f64().unwrap()),
                rusqlite::types::Value::Integer,
            ),
            _ => unreachable!("fixture only persists scalar metadata"),
        };
        state
            .lock()
            .unwrap()
            .conn()
            .execute(
                &format!("UPDATE artifacts SET {field}=?1 WHERE id=?2"),
                params![value, ARTIFACT_ID],
            )
            .unwrap();
    };
    // The outside file has exactly the recorded bytes/digest: this case
    // fails only if storage_name escapes the owned artifacts namespace.
    std::fs::write(directory.path().join("outside-owned.txt"), GOOD).unwrap();
    update_metadata("storage_name", Value::from("../outside-owned.txt"));
    let (status, body) = artifact_response(&app, "ticket", ARTIFACT_ID).await;
    assert_eq!(status, StatusCode::CONFLICT, "{body}");
    location_error(&body);
    let (status, body) =
        artifact_response_with_query(&app, "ticket", ARTIFACT_ID, "?encoding=base64").await;
    assert_eq!(status, StatusCode::CONFLICT, "{body}");
    location_error(&body);
    assert!(body.get("content").is_none());
    for invalid_location in [
        "",
        ".",
        "..",
        "nested/name.artifact",
        "folder\\name.artifact",
        "/tmp/name.artifact",
        "legacy.artifact",
    ] {
        update_metadata("storage_name", Value::from(invalid_location));
        let (status, body) = artifact_response(&app, "ticket", ARTIFACT_ID).await;
        assert_eq!(status, StatusCode::CONFLICT, "{invalid_location}: {body}");
        location_error(&body);
    }
    update_metadata("storage_name", Value::from(7));
    let (status, body) = artifact_response(&app, "ticket", ARTIFACT_ID).await;
    assert_eq!(status, StatusCode::CONFLICT, "{body}");
    location_error(&body);
    update_metadata(
        "storage_name",
        Value::from(format!("{ARTIFACT_ID}.artifact")),
    );

    std::fs::write(&path, b"tampered while preserving the filename").unwrap();
    let (status, body) = artifact_response(&app, "ticket", ARTIFACT_ID).await;
    assert_eq!(status, StatusCode::CONFLICT, "{body}");
    assert_eq!(body["error"]["code"], "artifact_integrity");
    assert!(body.get("content").is_none());
    let (status, body) =
        artifact_response_with_query(&app, "ticket", ARTIFACT_ID, "?encoding=base64").await;
    assert_eq!(status, StatusCode::CONFLICT, "{body}");
    assert_eq!(body["error"]["code"], "artifact_integrity");
    assert!(body.get("content").is_none());
    update_metadata("sha256", Value::from(7));
    let (status, body) = artifact_response(&app, "ticket", ARTIFACT_ID).await;
    assert_eq!(status, StatusCode::CONFLICT, "{body}");
    assert_eq!(body["error"]["code"], "artifact_integrity");
    update_metadata("sha256", Value::from(7.5));
    let (status, body) = artifact_response(&app, "ticket", ARTIFACT_ID).await;
    assert_eq!(status, StatusCode::CONFLICT, "{body}");
    assert_eq!(body["error"]["code"], "artifact_integrity");
    update_metadata("sha256", Value::from(sha256(GOOD)));
    for invalid_size in [-1, MAX_INLINE_ARTIFACT_BYTES as i64 + 1] {
        update_metadata("size_bytes", Value::from(invalid_size));
        for query in ["", "?encoding=base64"] {
            let (status, body) =
                artifact_response_with_query(&app, "ticket", ARTIFACT_ID, query).await;
            assert_eq!(
                status,
                StatusCode::CONFLICT,
                "{invalid_size} {query}: {body}"
            );
            assert_eq!(body["error"]["code"], "artifact_integrity");
            assert!(body.get("content").is_none());
            assert!(body["error"]["message"].as_str().unwrap().len() < 160);
        }
    }
    update_metadata("size_bytes", Value::from(GOOD.len()));
    update_metadata("size_bytes", Value::from(GOOD.len() - 1));
    let (status, body) = artifact_response(&app, "ticket", ARTIFACT_ID).await;
    assert_eq!(status, StatusCode::CONFLICT, "{body}");
    assert_eq!(body["error"]["code"], "artifact_integrity");
    assert!(body.get("content").is_none());
    update_metadata("size_bytes", Value::from(GOOD.len()));
    std::fs::write(&path, GOOD).unwrap();
    std::fs::remove_file(&path).unwrap();
    let (status, body) = artifact_response(&app, "ticket", ARTIFACT_ID).await;
    assert_eq!(status, StatusCode::CONFLICT, "{body}");
    assert_eq!(body["error"]["code"], "artifact_storage_unavailable");
    assert!(body.get("content").is_none());
    std::fs::write(&path, GOOD).unwrap();
    let (status, _) = artifact_response(&app, "ticket", ARTIFACT_ID).await;
    assert_eq!(status, StatusCode::OK);

    let (status, body) = artifact_response(&app, "ticket", BINARY_ID).await;
    assert_eq!(status, StatusCode::CONFLICT, "{body}");
    assert_eq!(body["error"]["code"], "artifact_encoding");
    assert!(body["error"]["message"]
        .as_str()
        .unwrap()
        .contains("plain text"));
    assert!(body.get("content").is_none());
    assert!(!body.to_string().contains('�'));
    let (status, body) =
        artifact_response_with_query(&app, "ticket", BINARY_ID, "?encoding=utf8").await;
    assert_eq!(status, StatusCode::CONFLICT, "{body}");
    assert_eq!(body["error"]["code"], "artifact_encoding");
    assert!(body.get("content").is_none());
    let (status, body) =
        artifact_response_with_query(&app, "ticket", BINARY_ID, "?encoding=base64").await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["content"], "//4A");
    assert_eq!(body["encoding"], "base64");
    assert_eq!(body["truncated"], false);
    assert_eq!(body["size_bytes"], 3);
    assert_eq!(body["artifact"]["size_bytes"], 3);
    assert_eq!(body["artifact"]["sha256"], sha256([0xff, 0xfe, 0x00]));
    assert_eq!(
        STANDARD.decode(body["content"].as_str().unwrap()).unwrap(),
        [0xff, 0xfe, 0x00]
    );

    for query in [
        "?encoding=latin1-sensitive",
        "?encoding=",
        "?encoding=UTF8",
        "?encoding=base64&unknown=value",
        "?unknown=value",
        "?encoding=utf8&encoding=base64",
        "?encoding=base64&encoding=base64",
    ] {
        let (status, body) = artifact_response_with_query(&app, "ticket", BINARY_ID, query).await;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{query}: {body}");
        assert_eq!(body["error"]["code"], "invalid_request");
        assert!(body.get("content").is_none());
        assert!(body["error"]["message"].as_str().unwrap().len() < 160);
        assert!(!body.to_string().contains("sensitive"));
        assert_eq!(
            state.lock().unwrap().detail("ticket").unwrap()["status"],
            "pending"
        );
    }
    for query in ["", "?encoding=base64"] {
        let (status, body) =
            artifact_response_with_query(&app, "ticket", OVERSIZED_ID, query).await;
        assert_eq!(status, StatusCode::CONFLICT, "{query}: {body}");
        assert_eq!(body["error"]["code"], "artifact_too_large");
        assert!(body.get("content").is_none());
        assert!(body["error"]["message"].as_str().unwrap().len() < 160);
    }
    assert_eq!(
        state.lock().unwrap().detail("ticket").unwrap()["status"],
        "pending"
    );

    #[cfg(unix)]
    {
        // This link targets the matching outside bytes, so it independently
        // checks the regular-file guard on the supported local macOS path.
        std::fs::remove_file(&path).unwrap();
        std::os::unix::fs::symlink(directory.path().join("outside-owned.txt"), &path).unwrap();
        let (status, body) = artifact_response(&app, "ticket", ARTIFACT_ID).await;
        assert_eq!(status, StatusCode::CONFLICT, "{body}");
        location_error(&body);
        std::fs::remove_file(&path).unwrap();
    }
    assert_eq!(
        state
            .lock()
            .unwrap()
            .query("SELECT id FROM artifacts", [])
            .unwrap()
            .len(),
        3
    );
}

#[tokio::test]
async fn binding_audit_failure_does_not_leave_an_approved_binding() {
    let directory = tempfile::tempdir().unwrap();
    let root = directory.path().join("project");
    std::fs::create_dir(&root).unwrap();
    let store = crate::store::Store::open(directory.path().join("db")).unwrap();
    let root_text = root.to_string_lossy().to_string();
    store.conn().execute(
        "INSERT INTO projects(id,name,root,mode,version,created_at,inventory) VALUES('project','Binding audit fixture',?1,'read_write',1,'2026-01-01T00:00:00Z','{}')",
        [&root_text],
    ).unwrap();
    let inventory = json!({"project_roots":{"project":root_text}});
    store.conn().execute(
        "INSERT INTO nodes(id,installation_id,public_key,token_hash,status,revoked_at,capabilities,workers,inventory,registered_at,last_heartbeat) VALUES('node','installation','fixture-public-key','fixture-token-hash','registered',NULL,'[]','[{\"worker_id\":\"default\"}]',?1,'2026-01-01T00:00:00Z','2026-01-01T00:00:00Z')",
        [inventory.to_string()],
    ).unwrap();
    // Same physical connection that the handler will subsequently open/write.
    // This is a persistent server-visible failure, not a TEMP trigger on another DB handle.
    store.conn().execute_batch(
        "CREATE TRIGGER reject_binding_audit_for_unit BEFORE INSERT ON audits WHEN NEW.action='project.binding.approved' BEGIN SELECT RAISE(ABORT,'binding audit failure fixture'); END;",
    ).unwrap();
    let state = Arc::new(State {
        store: Arc::new(Mutex::new(store)),
        bootstrap_token: "binding-fixture-token".into(),
        bootstrap_token_written: false,
        web_dir: None,
        work_changed: Arc::new(tokio::sync::Notify::new()),
    });
    let body = json!({"project_id":"project","node_id":"node","worker_id":"default","root_scope":root_text});
    let error = create_project_binding(AppState(state.clone()), Json(body.clone()))
        .await
        .unwrap_err();
    assert!(!error.to_string().is_empty());
    let bindings = state
        .lock()
        .unwrap()
        .query("SELECT count(*) AS count FROM project_bindings", [])
        .unwrap();
    let audits = state
        .lock()
        .unwrap()
        .query(
            "SELECT count(*) AS count FROM audits WHERE action='project.binding.approved'",
            [],
        )
        .unwrap();
    assert_eq!(
        bindings[0]["count"], 0,
        "Failed binding audit cannot leave a usable binding behind"
    );
    assert_eq!(audits[0]["count"], 0);

    state
        .lock()
        .unwrap()
        .conn()
        .execute_batch("DROP TRIGGER reject_binding_audit_for_unit")
        .unwrap();
    let approved = create_project_binding(AppState(state.clone()), Json(body))
        .await
        .unwrap();
    assert_eq!(approved.0["installation_id"], "installation");
    let after = state
        .lock()
        .unwrap()
        .query("SELECT count(*) AS count FROM project_bindings", [])
        .unwrap();
    assert_eq!(after[0]["count"], 1);
}

const REVOCATION_TOKEN: &str = "test-client-token-123456789012345";

fn revocation_test_state() -> (tempfile::TempDir, Arc<State>) {
    let directory = tempfile::tempdir().unwrap();
    let root = directory.path().join("owned-project");
    std::fs::create_dir(&root).unwrap();
    let store = crate::store::Store::open(directory.path().join("db")).unwrap();
    store
        .set_setting("client_token_hash", &crate::store::hash(REVOCATION_TOKEN))
        .unwrap();
    // These are coordinator admission fixture rows, not proof that a LocalNode,
    // Agent, producer execution, Report, Artifact, or external Effect occurred.
    store.conn().execute("INSERT INTO projects(id,name,root,mode,version,created_at,inventory) VALUES('project','owned',?1,'read_write',1,'2026-01-01T00:00:00Z','{}')", [root.to_string_lossy()]).unwrap();
    store
        .conn()
        .execute("INSERT INTO nodes(id,installation_id,public_key,token_hash,status,revoked_at,capabilities,workers,inventory,registered_at,last_heartbeat) VALUES('node','installation','fixture-public-key','fixture-token-hash','registered',NULL,'{}','[]','{}','2026-01-01T00:00:00Z','2026-01-01T00:00:00Z')", [])
        .unwrap();
    store
        .conn()
        .execute("INSERT INTO project_bindings(id,project_id,node_id,installation_id,worker_id,root_scope,binding_digest,approved_at) VALUES('binding','project','node','installation','default',?1,'binding-proof','2026-01-01T00:00:00Z')", [root.to_string_lossy()])
        .unwrap();
    store.conn().execute_batch(
        "INSERT INTO grants(id,project_id,node_id,worker_id,installation_id,operations,version,digest,created_at,project_binding_id) VALUES('grant','project','node','default','installation','[\"write\"]',1,'original-digest','2026-01-01T00:00:00Z','binding');
         INSERT INTO tickets(id,project_id,objective,kind,relative_path,content,status,grant_id,grant_digest,node_id,installation_id,worker_id,attempt,cancel_requested,created_at,updated_at) VALUES('ticket','project','Bounded original work','edit_file','src/calc.js','original task input','running','grant','original-digest','node','installation','default',1,0,'2026-01-01T00:00:00Z','2026-01-01T00:00:00Z');
         INSERT INTO assignments(id,ticket_id,node_id,worker_id,attempt,lease_id,lease_epoch,lease_expires_at,acknowledged_at,created_at,cancelled_at,last_report_at) VALUES('assignment','ticket','node','default',1,'lease',1,'2100-01-01T00:00:00+00:00',NULL,'2026-01-01T00:00:00Z',NULL,NULL);",
    ).unwrap();
    let state = Arc::new(State {
        store: Arc::new(Mutex::new(store)),
        bootstrap_token: REVOCATION_TOKEN.into(),
        bootstrap_token_written: false,
        web_dir: None,
        work_changed: Arc::new(tokio::sync::Notify::new()),
    });
    (directory, state)
}

async fn response_json(response: Response) -> (StatusCode, Value) {
    let status = response.status();
    let body = serde_json::from_slice(
        &axum::body::to_bytes(response.into_body(), 1024 * 1024)
            .await
            .unwrap(),
    )
    .unwrap();
    (status, body)
}

fn revocation_audits(store: &crate::store::Store, action: &str) -> Vec<Value> {
    store
        .query("SELECT * FROM audits WHERE action=?1", [action])
        .unwrap()
}

fn assert_node_revocation_history_unchanged(
    store: &crate::store::Store,
    expected: (Value, Value, Value, Value, Vec<Value>),
) {
    assert_eq!(
        store.query("SELECT * FROM nodes", []).unwrap()[0],
        expected.0
    );
    assert_eq!(
        store.get("assignments", "assignment").unwrap().unwrap(),
        expected.1
    );
    assert_eq!(store.get("grants", "grant").unwrap().unwrap(), expected.2);
    assert_eq!(store.get("tickets", "ticket").unwrap().unwrap(), expected.3);
    assert_eq!(revocation_audits(store, "node.revoked"), expected.4);
}

#[tokio::test]
async fn revoke_route_records_current_fence_and_audit() {
    let (_directory, state) = revocation_test_state();
    let app = router(state.clone());
    let call = || {
        post_json(
            &app,
            "/api/v1/grants/grant/revoke".into(),
            REVOCATION_TOKEN,
            json!({}),
        )
    };
    let initial = crate::maintenance::assignment_for_poll(&mut state.lock().unwrap(), "node")
        .unwrap()
        .unwrap();
    assert_eq!(initial["id"], "assignment");
    assert_eq!(initial["purpose"], "execute");
    assert_eq!(initial["grant_status"], true);
    assert_eq!(initial["grant_version"], 1);
    state
        .lock()
        .unwrap()
        .conn()
        .execute(
            "UPDATE assignments SET acknowledged_at='2026-01-01T00:01:00Z' WHERE id='assignment'",
            [],
        )
        .unwrap();

    let (status, first) = response_json(call().await).await;
    assert_eq!(status, StatusCode::OK, "{first}");
    assert_eq!(first["duplicate"], false);
    assert_eq!(first["grant_version"], 2);
    assert_eq!(
        first["effects"],
        "running_execution_outcome_unknown_until_reconciled"
    );
    let snapshot = {
        let store = state.lock().unwrap();
        (
            store.get("grants", "grant").unwrap().unwrap(),
            store.get("tickets", "ticket").unwrap().unwrap(),
            store.get("assignments", "assignment").unwrap().unwrap(),
            revocation_audits(&store, "grant.revoked"),
        )
    };
    assert_eq!(snapshot.0["revoked_at"], first["revoked_at"]);
    assert_eq!(snapshot.0["digest"], "original-digest");
    assert_eq!(snapshot.2["lease_expires_at"], first["revoked_at"]);
    assert_eq!(snapshot.1["status"], "reconciling");
    assert_eq!(snapshot.3.len(), 1);

    let (status, second) = response_json(call().await).await;
    assert_eq!(status, StatusCode::OK, "{second}");
    assert_eq!(second["duplicate"], true);
    assert_eq!(second["grant_version"], 2);
    assert_eq!(second["revoked_at"], first["revoked_at"]);
    assert_eq!(second["effects"], first["effects"]);
    let stop = crate::maintenance::assignment_for_poll(&mut state.lock().unwrap(), "node")
        .unwrap()
        .unwrap();
    {
        let store = state.lock().unwrap();
        assert_eq!(store.get("grants", "grant").unwrap().unwrap(), snapshot.0);
        assert_eq!(store.get("tickets", "ticket").unwrap().unwrap(), snapshot.1);
        assert_eq!(
            store.get("assignments", "assignment").unwrap().unwrap(),
            snapshot.2
        );
        assert_eq!(revocation_audits(&store, "grant.revoked"), snapshot.3);
        assert!(store.verify_audit().unwrap());
        for table in ["reports", "artifacts", "effects"] {
            assert_eq!(
                store.query(&format!("SELECT * FROM {table}"), []).unwrap(),
                Vec::<Value>::new()
            );
        }
    }
    for key in [
        "id",
        "ticket_id",
        "lease_id",
        "lease_epoch",
        "attempt",
        "objective",
        "content",
        "operation",
        "grant_digest",
        "grant_version",
        "resource",
        "grant",
    ] {
        if key != "grant" {
            assert_eq!(stop[key], initial[key], "{key}");
        }
    }
    let mut projected_grant = snapshot.0.clone();
    projected_grant["project_root"] = initial["grant"]["project_root"].clone();
    assert_eq!(stop["grant"], projected_grant);
    assert_eq!(stop["purpose"], "reconcile");
    assert_eq!(stop["grant_status"], false);
    assert_eq!(stop["grant_version"], 1);
    assert_eq!(stop["grant"]["version"], 2);
    assert_eq!(stop["grant"]["digest"], "original-digest");
    assert_eq!(stop["lease_expires_at"], snapshot.2["lease_expires_at"]);
    assert_eq!(stop["cancel_requested"], false);
    assert_eq!(
        stop["grant"]["project_root"],
        initial["grant"]["project_root"]
    );
    assert_eq!(snapshot.2["cancelled_at"], Value::Null);
    assert_eq!(snapshot.2["last_report_at"], Value::Null);

    // A persisted nonstandard version stays immutable and explicitly does not
    // satisfy maintenance.rs's stricter creation-v1 -> revoked-v2 admission gate.
    state
        .lock()
        .unwrap()
        .conn()
        .execute("UPDATE grants SET version=7 WHERE id='grant'", [])
        .unwrap();
    assert!(
        crate::maintenance::assignment_for_poll(&mut state.lock().unwrap(), "node")
            .unwrap()
            .is_none()
    );
    let (status, legacy) = response_json(call().await).await;
    assert_eq!(status, StatusCode::OK, "{legacy}");
    assert_eq!(legacy["duplicate"], true);
    assert_eq!(legacy["grant_version"], 7);
    assert_eq!(legacy["revoked_at"], first["revoked_at"]);
    {
        let store = state.lock().unwrap();
        assert_eq!(store.get("grants", "grant").unwrap().unwrap()["version"], 7);
        assert_eq!(
            store.get("assignments", "assignment").unwrap().unwrap(),
            snapshot.2
        );
        assert_eq!(revocation_audits(&store, "grant.revoked"), snapshot.3);
        for sequence in 0..28 {
            store
                .audit(
                    None,
                    "fixture",
                    "fixture.read-marker",
                    &json!({"sequence":sequence}),
                )
                .unwrap();
        }
    }
    let unknown = response_json(
        post_json(
            &app,
            "/api/v1/grants/missing/revoke".into(),
            REVOCATION_TOKEN,
            json!({}),
        )
        .await,
    )
    .await;
    assert_eq!(unknown.0, StatusCode::NOT_FOUND, "{:?}", unknown.1);
    assert_eq!(unknown.1["error"]["code"], "not_found");
    assert_eq!(
        state
            .lock()
            .unwrap()
            .query("SELECT * FROM audits", [])
            .unwrap()
            .len(),
        29
    );

    let read = app
        .clone()
        .oneshot(
            axum::extract::Request::builder()
                .method("GET")
                .uri("/api/v1/audit")
                .header(header::AUTHORIZATION, format!("Bearer {REVOCATION_TOKEN}"))
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    let (status, body) = response_json(read).await;
    assert_eq!(status, StatusCode::OK);
    let audits = body["audit"].as_array().unwrap();
    assert_eq!(
        audits.len(),
        29,
        "Global audit projection must retain records beyond the oldest 24 entries"
    );
    assert_eq!(
        audits
            .iter()
            .filter(|record| record["action"] == "grant.revoked")
            .count(),
        1
    );
}

#[tokio::test]
async fn revoked_node_replay_preserves_timestamp_lease_and_single_audit() {
    let (_directory, state) = revocation_test_state();
    let app = router(state.clone());
    let call = || {
        post_json(
            &app,
            "/api/v1/nodes/node/revoke".into(),
            REVOCATION_TOKEN,
            json!({}),
        )
    };
    let original_lease = state
        .lock()
        .unwrap()
        .get("assignments", "assignment")
        .unwrap()
        .unwrap()["lease_expires_at"]
        .clone();
    let (status, first) = response_json(call().await).await;
    assert_eq!(status, StatusCode::OK, "{first}");
    assert_eq!(first["duplicate"], false);
    assert_eq!(first["node_id"], "node");
    assert_eq!(
        first["task_outcome"],
        "Unknown active effects enter reconciliation"
    );
    let snapshot = {
        let store = state.lock().unwrap();
        (
            store.query("SELECT * FROM nodes", []).unwrap()[0].clone(),
            store.get("assignments", "assignment").unwrap().unwrap(),
            store.get("grants", "grant").unwrap().unwrap(),
            store.get("tickets", "ticket").unwrap().unwrap(),
            revocation_audits(&store, "node.revoked"),
        )
    };
    assert_eq!(snapshot.0["status"], "revoked");
    assert_eq!(snapshot.0["revoked_at"], first["revoked_at"]);
    assert_ne!(snapshot.1["lease_expires_at"], original_lease);
    assert_eq!(snapshot.1["lease_expires_at"], first["revoked_at"]);
    assert_eq!(snapshot.4.len(), 1);

    let (status, second) = response_json(call().await).await;
    assert_eq!(status, StatusCode::OK, "{second}");
    assert_eq!(second["duplicate"], true);
    assert_eq!(second["revoked_at"], first["revoked_at"]);
    assert_eq!(second["task_outcome"], first["task_outcome"]);
    {
        let store = state.lock().unwrap();
        assert_eq!(
            store.query("SELECT * FROM nodes", []).unwrap()[0],
            snapshot.0
        );
        assert_eq!(
            store.get("assignments", "assignment").unwrap().unwrap(),
            snapshot.1
        );
        assert_eq!(store.get("grants", "grant").unwrap().unwrap(), snapshot.2);
        assert_eq!(store.get("tickets", "ticket").unwrap().unwrap(), snapshot.3);
        assert_eq!(revocation_audits(&store, "node.revoked"), snapshot.4);
    }

    let (status, missing) = response_json(
        post_json(
            &app,
            "/api/v1/nodes/missing/revoke".into(),
            REVOCATION_TOKEN,
            json!({}),
        )
        .await,
    )
    .await;
    assert_eq!(status, StatusCode::NOT_FOUND, "{missing}");

    state
        .lock()
        .unwrap()
        .conn()
        .execute("UPDATE nodes SET revoked_at=NULL WHERE id='node'", [])
        .unwrap();
    let (status, inconsistent) = response_json(call().await).await;
    assert_eq!(status, StatusCode::CONFLICT, "{inconsistent}");
    assert_eq!(
        inconsistent["error"]["code"],
        "revocation_state_inconsistent"
    );
    {
        let store = state.lock().unwrap();
        assert!(store.query("SELECT * FROM nodes", []).unwrap()[0]["revoked_at"].is_null());
        assert_eq!(
            store.get("assignments", "assignment").unwrap().unwrap(),
            snapshot.1
        );
        assert_eq!(revocation_audits(&store, "node.revoked"), snapshot.4);
    }

    for (status, timestamp) in [
        ("inconsistent-reopened", json!("2026-02-01T00:00:00Z")),
        ("inconsistent-nonstring", json!(1)),
    ] {
        let sqlite_timestamp = match timestamp {
            Value::String(value) => rusqlite::types::Value::Text(value),
            Value::Number(value) => rusqlite::types::Value::Integer(value.as_i64().unwrap()),
            _ => unreachable!(
                "the mismatch fixtures only contain a text RFC3339 timestamp or integer"
            ),
        };
        state
            .lock()
            .unwrap()
            .conn()
            .execute(
                "UPDATE nodes SET status=?1,revoked_at=?2 WHERE id='node'",
                params![status, sqlite_timestamp],
            )
            .unwrap();
        let before = {
            let store = state.lock().unwrap();
            (
                store.query("SELECT * FROM nodes", []).unwrap()[0].clone(),
                store.get("assignments", "assignment").unwrap().unwrap(),
                store.get("grants", "grant").unwrap().unwrap(),
                store.get("tickets", "ticket").unwrap().unwrap(),
                revocation_audits(&store, "node.revoked"),
            )
        };
        let (response_status, response_body) = response_json(call().await).await;
        assert_eq!(response_status, StatusCode::CONFLICT, "{response_body}");
        assert_eq!(
            response_body["error"]["code"],
            "revocation_state_inconsistent"
        );
        {
            // This synchronous lock scope finishes entirely before the next await,
            // rather than moving a guard through the repeated request loop.
            let store = state.lock().unwrap();
            assert_node_revocation_history_unchanged(&store, before);
        }
    }
}

#[tokio::test]
async fn acknowledgement_and_audit_commit_atomically() {
    const NODE_TOKEN: &str = "acknowledgement-node-token-123456";
    let (directory, state) = revocation_test_state();
    state
        .lock()
        .unwrap()
        .conn()
        .execute(
            "UPDATE nodes SET token_hash=?1 WHERE id='node' AND installation_id='installation'",
            [crate::store::hash(NODE_TOKEN)],
        )
        .unwrap();
    let before = state
        .lock()
        .unwrap()
        .get("assignments", "assignment")
        .unwrap()
        .unwrap();
    assert!(before["acknowledged_at"].is_null());

    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    let server_state = state.clone();
    let server = tokio::spawn(async move {
        axum::serve(listener, router(server_state)).await.unwrap();
    });
    let call = || {
        reqwest::Client::new()
            .post(format!("http://{address}/api/v1/nodes/acknowledge"))
            .bearer_auth(NODE_TOKEN)
            .json(&json!({
                "protocol":"loom.node.v1", "node_id":"node",
                "installation_id":"installation", "request_id":id("acknowledgement-test"),
                "ticket_id":"ticket", "assignment_id":"assignment", "lease_epoch":1,
                "accepted":true, "reason":"", "cancel_requested":false,
                "cancellation":false
            }))
    };

    // This seeded Assignment and controlled SQL fault test authenticated RPC
    // and record consistency only; neither produced an executor or DSH effect.
    state
        .lock()
        .unwrap()
        .conn()
        .execute_batch(
            "CREATE TEMP TRIGGER deny_acknowledgement_audit BEFORE INSERT ON audits
             WHEN NEW.action='assignment.acknowledged'
             BEGIN SELECT RAISE(ABORT,'fixture denies acknowledgement audit'); END;",
        )
        .unwrap();
    let response = call().send().await.unwrap();
    let status = response.status();
    let denied = response.json::<Value>().await.unwrap();
    assert_eq!(status, StatusCode::INTERNAL_SERVER_ERROR, "{denied}");
    assert_eq!(denied["error"]["code"], "storage_error");
    assert!(denied["error"].get("backtrace").is_none());
    assert!(!denied
        .to_string()
        .contains(directory.path().to_string_lossy().as_ref()));
    assert!(!denied.to_string().contains(NODE_TOKEN));
    {
        let store = state.lock().unwrap();
        assert_eq!(
            store.get("assignments", "assignment").unwrap().unwrap(),
            before,
            "a failed acknowledgement audit must roll back the assignment too"
        );
        assert!(revocation_audits(&store, "assignment.acknowledged").is_empty());
    }

    state
        .lock()
        .unwrap()
        .conn()
        .execute("DROP TRIGGER deny_acknowledgement_audit", [])
        .unwrap();
    let response = call().send().await.unwrap();
    let status = response.status();
    let accepted = response.json::<Value>().await.unwrap();
    assert_eq!(status, StatusCode::OK, "{accepted}");
    assert_eq!(accepted["accepted"], true);
    let (first_assignment, first_timestamp, first_audits) = {
        let store = state.lock().unwrap();
        let assignment = store.get("assignments", "assignment").unwrap().unwrap();
        let acknowledged_at = assignment["acknowledged_at"].as_str().unwrap().to_owned();
        assert_eq!(accepted["acknowledged_at"], acknowledged_at);
        assert!(
            parse_time(&acknowledged_at).unwrap()
                > chrono::Utc::now() - chrono::Duration::minutes(1)
        );
        assert_ne!(acknowledged_at, "2026-01-01T00:00:00Z");
        let audits = revocation_audits(&store, "assignment.acknowledged");
        assert_eq!(audits.len(), 1);
        assert_eq!(audits[0]["ticket_id"], "ticket");
        assert_eq!(audits[0]["actor"], "node");
        let evidence: Value =
            serde_json::from_str(audits[0]["evidence"].as_str().unwrap()).unwrap();
        assert_eq!(evidence["event_type"], "assignment.acknowledged");
        assert_eq!(evidence["actor"], "node");
        assert_eq!(evidence["evidence"]["assignment_id"], "assignment");
        assert_eq!(evidence["evidence"]["delivered_is_not_read"], true);
        assert!(!evidence.to_string().contains(NODE_TOKEN));
        assert!(store.verify_audit().unwrap());
        (assignment, acknowledged_at, audits)
    };

    // A fresh opaque request_id does not create another admission for the
    // same still-valid Assignment. It must reread the exact original one.
    let response = call().send().await.unwrap();
    let duplicate = response.json::<Value>().await.unwrap();
    assert_eq!(duplicate["accepted"], true);
    assert_eq!(duplicate["duplicate"], true);
    assert_eq!(duplicate["acknowledged_at"], first_timestamp);
    assert_eq!(duplicate["delivered_is_not_read"], true);
    assert_eq!(duplicate["report_or_execution_completed"], false);
    {
        let store = state.lock().unwrap();
        assert_eq!(
            store.get("assignments", "assignment").unwrap().unwrap(),
            first_assignment,
            "A repeated ordinary admission does not modify the durable assignment"
        );
        assert_eq!(
            revocation_audits(&store, "assignment.acknowledged"),
            first_audits
        );
        assert!(store.verify_audit().unwrap());
        // A timestamp with no matching functional audit is not proof of a
        // past admission and cannot be replayed as an accepted message.
        store
            .conn()
            .execute(
                "DELETE FROM audits WHERE action='assignment.acknowledged'",
                [],
            )
            .unwrap();
    }
    let response = call().send().await.unwrap();
    assert_eq!(response.status(), StatusCode::CONFLICT);
    let inconsistent = response.json::<Value>().await.unwrap();
    assert_eq!(
        inconsistent["error"]["code"],
        "acknowledgement_inconsistent"
    );
    assert!(!inconsistent.to_string().contains(NODE_TOKEN));
    {
        let store = state.lock().unwrap();
        assert_eq!(
            store.get("assignments", "assignment").unwrap().unwrap(),
            first_assignment,
            "Rejected ambiguous history must not mint a replacement timestamp or audit"
        );
        assert!(revocation_audits(&store, "assignment.acknowledged").is_empty());
    }
    // Non-null malformed values are not a missing first acknowledgement.
    // Neither may be overwritten with a newly minted coherent-looking timestamp.
    // The TEXT affinity stores the SQL numeric literal 17 as text "17";
    // it is still not a valid RFC timestamp and must remain unchanged.
    for (literal, expected) in [
        ("'not-a-timestamp'", Value::String("not-a-timestamp".into())),
        ("17", Value::String("17".into())),
    ] {
        let corrupt =
            {
                let store = state.lock().unwrap();
                store.conn().execute(
                &format!("UPDATE assignments SET acknowledged_at={literal} WHERE id='assignment'"),
                [],
            ).unwrap();
                store.get("assignments", "assignment").unwrap().unwrap()
            };
        let response = call().send().await.unwrap();
        assert_eq!(response.status(), StatusCode::CONFLICT);
        let error = response.json::<Value>().await.unwrap();
        assert_eq!(error["error"]["code"], "acknowledgement_inconsistent");
        let store = state.lock().unwrap();
        assert_eq!(
            store.get("assignments", "assignment").unwrap().unwrap(),
            corrupt,
            "Malformed stored time must be preserved, not repaired into a false first receipt"
        );
        assert_eq!(corrupt["acknowledged_at"], expected);
        assert!(revocation_audits(&store, "assignment.acknowledged").is_empty());
        assert!(!error.to_string().contains(NODE_TOKEN));
    }
    {
        // A missing time alongside a lone audit is the other incomplete
        // state, not authority to create a new timestamp on replay.
        let store = state.lock().unwrap();
        store
            .conn()
            .execute(
                "UPDATE assignments SET acknowledged_at=NULL WHERE id='assignment'",
                [],
            )
            .unwrap();
        store
            .audit(
                Some("ticket"),
                "node",
                "assignment.acknowledged",
                &json!({"assignment_id":"assignment","delivered_is_not_read":true}),
            )
            .unwrap();
    }
    let response = call().send().await.unwrap();
    assert_eq!(response.status(), StatusCode::CONFLICT);
    assert_eq!(
        response.json::<Value>().await.unwrap()["error"]["code"],
        "acknowledgement_inconsistent"
    );
    let store = state.lock().unwrap();
    assert!(store.get("assignments", "assignment").unwrap().unwrap()["acknowledged_at"].is_null());
    assert_eq!(
        revocation_audits(&store, "assignment.acknowledged").len(),
        1
    );
    server.abort();
}

const ADMISSION_NODE_TOKEN: &str = "admission-node-token-1234567890";

fn admission_node_state() -> (tempfile::TempDir, Arc<State>) {
    let (directory, state) = revocation_test_state();
    state
        .lock()
        .unwrap()
        .conn()
        .execute(
            "UPDATE nodes SET token_hash=?1 WHERE id='node' AND installation_id='installation'",
            [crate::store::hash(ADMISSION_NODE_TOKEN)],
        )
        .unwrap();
    (directory, state)
}

async fn acknowledge_admission_fixture(app: &Router) -> Value {
    let (status, response) = response_json(
        post_json(
            app,
            "/api/v1/nodes/acknowledge".into(),
            ADMISSION_NODE_TOKEN,
            json!({
                "protocol":"loom.node.v1", "node_id":"node",
                "installation_id":"installation", "request_id":"admission-fixture-ack",
                "ticket_id":"ticket", "assignment_id":"assignment", "lease_epoch":1,
                "accepted":true, "reason":"", "cancel_requested":false,
                "cancellation":false
            }),
        )
        .await,
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{response}");
    assert_eq!(response["accepted"], true);
    response
}

fn admission_authority_snapshot(state: &Arc<State>) -> Value {
    let store = state.lock().unwrap();
    json!({
        "ticket":store.get("tickets", "ticket").unwrap().unwrap(),
        "grant":store.get("grants", "grant").unwrap().unwrap(),
        "node":store.get("nodes", "node").unwrap().unwrap(),
        "project":store.get("projects", "project").unwrap().unwrap(),
        "bindings":store.query("SELECT * FROM project_bindings", []).unwrap(),
        "assignment":store.get("assignments", "assignment").unwrap().unwrap(),
    })
}

fn admission_authority_unchanged(
    store: &crate::store::Store,
    original: &(Value, Value, Value, Value, Vec<Value>, Value),
) -> bool {
    store.get("tickets", "ticket").unwrap().unwrap() == original.0
        && store.get("grants", "grant").unwrap().unwrap() == original.1
        && store.get("nodes", "node").unwrap().unwrap() == original.2
        && store.get("projects", "project").unwrap().unwrap() == original.3
        && store.query("SELECT * FROM project_bindings", []).unwrap() == original.4
        && store.get("assignments", "assignment").unwrap().unwrap() == original.5
}

fn admission_artifact_body(artifact: &str, bytes: &[u8]) -> Value {
    json!({
        "protocol":"loom.node.v1", "node_id":"node", "installation_id":"installation",
        "request_id":format!("artifact-request-{artifact}"), "ticket_id":"ticket",
        "assignment_id":"assignment", "lease_epoch":1, "artifact_id":artifact,
        "bytes_base64":STANDARD.encode(bytes),
        "metadata":{"artifact_id":artifact,"name":"admission.txt","media_type":"text/plain"}
    })
}

fn admission_report_body(request: &str, requested_state: &str, artifacts: &[&str]) -> Value {
    json!({
        "protocol":"loom.node.v1", "node_id":"node", "installation_id":"installation",
        "request_id":request, "ticket_id":"ticket", "assignment_id":"assignment",
        "lease_epoch":1, "state":requested_state, "artifact_ids":artifacts,
        "summary":"Controlled API admission fixture", "effects":[]
    })
}

#[tokio::test]
async fn new_ordinary_outcomes_need_prior_admission_but_receipts_remain_immutable() {
    const ARTIFACT: &str = "55555555-5555-4555-8555-555555555555";
    let (_directory, state) = admission_node_state();
    let app = router(state.clone());
    let original = {
        let store = state.lock().unwrap();
        (
            store.get("tickets", "ticket").unwrap().unwrap(),
            store.get("grants", "grant").unwrap().unwrap(),
            store.get("nodes", "node").unwrap().unwrap(),
            store.get("projects", "project").unwrap().unwrap(),
            store.query("SELECT * FROM project_bindings", []).unwrap(),
            store.get("assignments", "assignment").unwrap().unwrap(),
        )
    };
    let artifact = admission_artifact_body(ARTIFACT, b"ordinary admitted bytes\n");
    for state_name in ["running", "succeeded", "failed"] {
        let request = admission_report_body(&format!("unadmitted-{state_name}"), state_name, &[]);
        let before = state
            .lock()
            .unwrap()
            .query("SELECT * FROM audits", [])
            .unwrap();
        let (status, error) = response_json(
            post_json(
                &app,
                "/api/v1/nodes/reports".into(),
                ADMISSION_NODE_TOKEN,
                request,
            )
            .await,
        )
        .await;
        assert_eq!(status, StatusCode::CONFLICT, "{state_name}: {error}");
        assert_eq!(error["error"]["code"], "assignment_unadmitted");
        let store = state.lock().unwrap();
        assert!(store.query("SELECT * FROM reports", []).unwrap().is_empty());
        assert!(store.query("SELECT * FROM effects", []).unwrap().is_empty());
        assert_eq!(
            store.query("SELECT * FROM requests", []).unwrap(),
            Vec::<Value>::new()
        );
        let grant = &store.get("grants", "grant").unwrap().unwrap();
        assert_eq!(grant["version"], 1);
        assert_eq!(grant["digest"], "original-digest");
        assert_eq!(grant["revoked_at"], Value::Null);
        assert!(admission_authority_unchanged(&store, &original));
        assert_eq!(store.query("SELECT * FROM audits", []).unwrap(), before);
    }
    let (status, error) = response_json(
        post_json(
            &app,
            "/api/v1/nodes/artifacts".into(),
            ADMISSION_NODE_TOKEN,
            artifact.clone(),
        )
        .await,
    )
    .await;
    assert_eq!(status, StatusCode::CONFLICT, "{error}");
    assert_eq!(error["error"]["code"], "assignment_unadmitted");
    {
        let store = state.lock().unwrap();
        assert!(store
            .query("SELECT * FROM artifacts", [])
            .unwrap()
            .is_empty());
        assert!(store.audits(Some("ticket")).unwrap().is_empty());
        assert!(!store
            .root
            .join("artifacts")
            .join(format!("{ARTIFACT}.artifact"))
            .exists());
    }

    // This actual HTTP acknowledgement establishes the pre-existing admission
    // pair. The rest is protocol persistence, not a claimed Agent execution.
    let admitted = acknowledge_admission_fixture(&app).await;
    let original_acknowledged_at = admitted["acknowledged_at"].clone();
    let (status, uploaded) = response_json(
        post_json(
            &app,
            "/api/v1/nodes/artifacts".into(),
            ADMISSION_NODE_TOKEN,
            artifact.clone(),
        )
        .await,
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{uploaded}");
    assert_eq!(uploaded["artifact_id"], ARTIFACT);
    let success = admission_report_body("admitted-success", "succeeded", &[ARTIFACT]);
    let (status, accepted) = response_json(
        post_json(
            &app,
            "/api/v1/nodes/reports".into(),
            ADMISSION_NODE_TOKEN,
            success.clone(),
        )
        .await,
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{accepted}");
    assert_eq!(accepted["accepted"], true);
    let report = state
        .lock()
        .unwrap()
        .query("SELECT * FROM reports", [])
        .unwrap()
        .remove(0);
    assert_eq!(report["lease_epoch"], 1);
    assert_eq!(report["state"], "succeeded");
    assert_eq!(
        state
            .lock()
            .unwrap()
            .get("assignments", "assignment")
            .unwrap()
            .unwrap()["acknowledged_at"],
        original_acknowledged_at
    );

    let authority_before_results = admission_authority_snapshot(&state);
    // Receipt lookup predates the new-admission fence. Even if external
    // administration later removes the proof, an old exact receipt and old
    // exact immutable bytes remain readable without minting another outcome.
    {
        let store = state.lock().unwrap();
        store
            .conn()
            .execute(
                "UPDATE assignments SET acknowledged_at=NULL WHERE id='assignment'",
                [],
            )
            .unwrap();
        store
            .conn()
            .execute(
                "DELETE FROM audits WHERE action='assignment.acknowledged'",
                [],
            )
            .unwrap();
    }
    let (status, replay) = response_json(
        post_json(
            &app,
            "/api/v1/nodes/reports".into(),
            ADMISSION_NODE_TOKEN,
            success.clone(),
        )
        .await,
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{replay}");
    assert_eq!(replay["duplicate"], true);
    assert_eq!(replay["receipt"], accepted);
    let (status, duplicate) = response_json(
        post_json(
            &app,
            "/api/v1/nodes/artifacts".into(),
            ADMISSION_NODE_TOKEN,
            artifact,
        )
        .await,
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{duplicate}");
    assert_eq!(duplicate["duplicate"], true);
    let after_replay = admission_authority_snapshot(&state);
    assert_eq!(after_replay["ticket"], authority_before_results["ticket"]);
    assert_eq!(after_replay["grant"], authority_before_results["grant"]);
    assert_eq!(after_replay["node"], authority_before_results["node"]);
    assert_eq!(after_replay["project"], authority_before_results["project"]);
    assert_eq!(
        after_replay["bindings"],
        authority_before_results["bindings"]
    );
    let mut expected_assignment = authority_before_results["assignment"].clone();
    expected_assignment["acknowledged_at"] = Value::Null;
    assert_eq!(after_replay["assignment"], expected_assignment);
    let store = state.lock().unwrap();
    assert_eq!(store.query("SELECT * FROM reports", []).unwrap().len(), 1);
    assert_eq!(store.query("SELECT * FROM artifacts", []).unwrap().len(), 1);
    assert_eq!(store.query("SELECT * FROM requests", []).unwrap().len(), 1);
    assert_eq!(revocation_audits(&store, "report.accepted").len(), 1);
    assert_eq!(revocation_audits(&store, "artifact.indexed").len(), 1);
}

#[tokio::test]
async fn partial_or_ambiguous_admission_never_creates_ordinary_outcomes() {
    const ARTIFACT: &str = "66666666-6666-4666-8666-666666666666";
    let (_directory, state) = admission_node_state();
    let app = router(state.clone());
    let assert_fenced = |expected: &'static str| {
        let app = &app;
        let state = &state;
        async move {
            for (route, body) in [
                (
                    "/api/v1/nodes/artifacts",
                    admission_artifact_body(ARTIFACT, b"no new proof\n"),
                ),
                (
                    "/api/v1/nodes/reports",
                    admission_report_body("fence-running", "running", &[]),
                ),
            ] {
                let before = {
                    let store = state.lock().unwrap();
                    (
                        store.get("assignments", "assignment").unwrap().unwrap(),
                        store.list("tickets").unwrap(),
                        store.query("SELECT * FROM audits", []).unwrap(),
                    )
                };
                let (status, error) =
                    response_json(post_json(app, route.into(), ADMISSION_NODE_TOKEN, body).await)
                        .await;

                assert_eq!(status, StatusCode::CONFLICT, "{route}: {error}");
                assert_eq!(error["error"]["code"], expected);
                let store = state.lock().unwrap();
                assert!(store
                    .query("SELECT * FROM artifacts", [])
                    .unwrap()
                    .is_empty());
                assert!(store.query("SELECT * FROM reports", []).unwrap().is_empty());
                assert!(store.query("SELECT * FROM effects", []).unwrap().is_empty());
                assert_eq!(
                    store.query("SELECT * FROM requests", []).unwrap(),
                    Vec::<Value>::new()
                );
                assert_eq!(
                    store.get("assignments", "assignment").unwrap().unwrap(),
                    before.0
                );
                assert_eq!(store.list("tickets").unwrap(), before.1);
                assert_eq!(store.query("SELECT * FROM audits", []).unwrap(), before.2);
            }
        }
    };

    // Valid timestamp alone is never admission.
    state
        .lock()
        .unwrap()
        .conn()
        .execute(
            "UPDATE assignments SET acknowledged_at='2026-01-01T00:00:00Z' WHERE id='assignment'",
            [],
        )
        .unwrap();
    assert_fenced("acknowledgement_inconsistent").await;

    state
        .lock()
        .unwrap()
        .audit(
            Some("ticket"),
            "node",
            "assignment.acknowledged",
            &json!({"assignment_id":"assignment"}),
        )
        .unwrap();
    assert_fenced("acknowledgement_inconsistent").await;
    state
        .lock()
        .unwrap()
        .conn()
        .execute(
            "UPDATE assignments SET acknowledged_at=NULL WHERE id='assignment'",
            [],
        )
        .unwrap();
    assert_fenced("assignment_unadmitted").await;
    state
        .lock()
        .unwrap()
        .audit(
            Some("ticket"),
            "node",
            "assignment.acknowledged",
            &json!({"assignment_id":"assignment","delivered_is_not_read":true}),
        )
        .unwrap();
    assert_fenced("acknowledgement_inconsistent").await;
    state
        .lock()
        .unwrap()
        .conn()
        .execute(
            "UPDATE assignments SET acknowledged_at='not-a-time' WHERE id='assignment'",
            [],
        )
        .unwrap();
    assert_fenced("acknowledgement_inconsistent").await;
    state
        .lock()
        .unwrap()
        .conn()
        .execute(
            "UPDATE assignments SET acknowledged_at='2026-01-01T00:00:00Z' WHERE id='assignment'",
            [],
        )
        .unwrap();
    state
        .lock()
        .unwrap()
        .audit(
            Some("ticket"),
            "node",
            "assignment.acknowledged",
            &json!({"assignment_id":"assignment","delivered_is_not_read":true}),
        )
        .unwrap();
    assert_fenced("acknowledgement_inconsistent").await;
}

async fn acknowledge_assignment_epoch(app: &Router, epoch: i64) {
    let mut request = json!({
        "protocol":"loom.node.v1", "node_id":"node", "installation_id":"installation",
        "request_id":"admission-fixture-ack", "ticket_id":"ticket", "assignment_id":"assignment",
        "lease_epoch":1, "accepted":true, "reason":"", "cancel_requested":false, "cancellation":false
    });
    request["request_id"] = json!(format!("epoch-admission-{epoch}"));
    request["lease_epoch"] = json!(epoch);
    let (status, response) = response_json(
        post_json(
            app,
            "/api/v1/nodes/acknowledge".into(),
            ADMISSION_NODE_TOKEN,
            request,
        )
        .await,
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{response}");
}

#[tokio::test]
async fn unknown_and_cancelled_reports_keep_their_existing_admission_semantics() {
    let (_directory, state) = admission_node_state();
    let app = router(state.clone());
    let mut unknown = admission_report_body("pre-admission-unknown", "unknown", &[]);
    unknown["effects"] = json!([{
        "effect_id":"unknown-effect", "status":"unknown", "input_digest":"actual-input",
        "evidence":{"outcome":"unknown"}, "artifacts":[]
    }]);
    let (status, response) = response_json(
        post_json(
            &app,
            "/api/v1/nodes/reports".into(),
            ADMISSION_NODE_TOKEN,
            unknown,
        )
        .await,
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{response}");
    assert_eq!(response["ticket_status"], "reconciling");
    {
        let store = state.lock().unwrap();
        assert_eq!(
            store.get("tickets", "ticket").unwrap().unwrap()["status"],
            "reconciling"
        );
        assert!(
            store.get("assignments", "assignment").unwrap().unwrap()["acknowledged_at"].is_null()
        );
        assert!(revocation_audits(&store, "assignment.acknowledged").is_empty());
        assert!(store.query("SELECT * FROM reports", []).unwrap()[0]["state"] == "unknown");
    }

    let (_directory, state) = admission_node_state();
    let app = router(state.clone());
    state
        .lock()
        .unwrap()
        .conn()
        .execute(
            "UPDATE tickets SET cancel_requested=1,status='cancel_requested' WHERE id='ticket'",
            [],
        )
        .unwrap();
    let mut cancelled = admission_report_body("pre-admission-cancelled", "cancelled", &[]);
    cancelled["cancel_acknowledged"] = json!(true);
    let (status, response) = response_json(
        post_json(
            &app,
            "/api/v1/nodes/reports".into(),
            ADMISSION_NODE_TOKEN,
            cancelled,
        )
        .await,
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{response}");
    assert_eq!(response["ticket_status"], "cancelled");
    let store = state.lock().unwrap();
    assert_eq!(
        store.get("tickets", "ticket").unwrap().unwrap()["status"],
        "cancelled"
    );
    assert!(store.get("assignments", "assignment").unwrap().unwrap()["acknowledged_at"].is_null());
    assert!(revocation_audits(&store, "assignment.acknowledged").is_empty());
    assert!(store
        .query("SELECT * FROM artifacts", [])
        .unwrap()
        .is_empty());
    assert!(store.query("SELECT * FROM effects", []).unwrap().is_empty());
}

#[tokio::test]
async fn report_compares_ticket_attempt_and_persisted_lease_epoch_independently() {
    const ARTIFACT: &str = "77777777-7777-4777-8777-777777777777";
    for (ticket_attempt, lease_epoch, bad_epoch) in [(1, 2, 1), (2, 1, 1)] {
        let (_directory, state) = admission_node_state();
        state
            .lock()
            .unwrap()
            .conn()
            .execute(
                "UPDATE tickets SET attempt=?1 WHERE id='ticket'",
                [lease_epoch],
            )
            .unwrap();
        state
            .lock()
            .unwrap()
            .conn()
            .execute(
                "UPDATE assignments SET attempt=?1,lease_epoch=?2 WHERE id='assignment'",
                params![lease_epoch, lease_epoch],
            )
            .unwrap();
        let app = router(state.clone());
        acknowledge_assignment_epoch(&app, lease_epoch).await;
        let mut artifact = admission_artifact_body(ARTIFACT, b"epoch fixture\n");
        artifact["lease_epoch"] = json!(lease_epoch);
        let (status, uploaded) = response_json(
            post_json(
                &app,
                "/api/v1/nodes/artifacts".into(),
                ADMISSION_NODE_TOKEN,
                artifact,
            )
            .await,
        )
        .await;
        assert_eq!(status, StatusCode::OK, "{uploaded}");
        state
            .lock()
            .unwrap()
            .conn()
            .execute(
                "UPDATE tickets SET attempt=?1 WHERE id='ticket'",
                [ticket_attempt],
            )
            .unwrap();
        for (suffix, artifacts) in [
            ("running", &[] as &[&str]),
            ("success", &[ARTIFACT] as &[&str]),
        ] {
            let requested_state = if suffix == "running" {
                "running"
            } else {
                "succeeded"
            };
            let (status, error) = response_json(
                post_json(
                    &app,
                    "/api/v1/nodes/reports".into(),
                    ADMISSION_NODE_TOKEN,
                    {
                        let mut report = admission_report_body(suffix, requested_state, artifacts);
                        report["lease_epoch"] = json!(bad_epoch);
                        report
                    },
                )
                .await,
            )
            .await;
            assert_eq!(status, StatusCode::FORBIDDEN, "{error}");
            assert_eq!(error["error"]["code"], "stale_lease");
        }
        let store = state.lock().unwrap();
        assert!(store.query("SELECT * FROM reports", []).unwrap().is_empty());
        assert!(store.query("SELECT * FROM effects", []).unwrap().is_empty());
        assert!(store
            .query("SELECT * FROM requests", [])
            .unwrap()
            .is_empty());
        assert!(revocation_audits(&store, "report.accepted").is_empty());
    }
}

#[tokio::test]
async fn first_grant_revocation_rolls_back_when_its_audit_write_fails() {
    let (_directory, state) = revocation_test_state();
    let app = router(state.clone());
    let before = {
        let store = state.lock().unwrap();
        (
            store.get("grants", "grant").unwrap().unwrap(),
            store.get("tickets", "ticket").unwrap().unwrap(),
            store.get("assignments", "assignment").unwrap().unwrap(),
        )
    };
    state
        .lock()
        .unwrap()
        .conn()
        .execute_batch(
            "CREATE TEMP TRIGGER deny_grant_revocation_audit BEFORE INSERT ON audits
         WHEN NEW.action='grant.revoked'
         BEGIN SELECT RAISE(ABORT,'fixture denies revocation audit'); END;",
        )
        .unwrap();
    let denied = response_json(
        post_json(
            &app,
            "/api/v1/grants/grant/revoke".into(),
            REVOCATION_TOKEN,
            json!({}),
        )
        .await,
    )
    .await;
    assert_eq!(
        denied.0,
        StatusCode::INTERNAL_SERVER_ERROR,
        "{:?}",
        denied.1
    );
    {
        let store = state.lock().unwrap();
        assert_eq!(store.get("grants", "grant").unwrap().unwrap(), before.0);
        assert_eq!(store.get("tickets", "ticket").unwrap().unwrap(), before.1);
        assert_eq!(
            store.get("assignments", "assignment").unwrap().unwrap(),
            before.2
        );
        assert_eq!(revocation_audits(&store, "grant.revoked").len(), 0);
    }
    state
        .lock()
        .unwrap()
        .conn()
        .execute("DROP TRIGGER deny_grant_revocation_audit", [])
        .unwrap();
    let (status, first) = response_json(
        post_json(
            &app,
            "/api/v1/grants/grant/revoke".into(),
            REVOCATION_TOKEN,
            json!({}),
        )
        .await,
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{first}");
    assert_eq!(first["duplicate"], false);
    let store = state.lock().unwrap();
    assert_eq!(store.get("grants", "grant").unwrap().unwrap()["version"], 2);
    assert_eq!(revocation_audits(&store, "grant.revoked").len(), 1);
    assert!(store.verify_audit().unwrap());
}

const EVENT_NODE_TOKEN: &str = "event-node-token-123456789012345";

fn event_test_state(directory: &Path) -> Arc<State> {
    let store = crate::store::Store::open(directory).unwrap();
    if store
        .query("SELECT id FROM nodes WHERE id='node'", [])
        .unwrap()
        .is_empty()
    {
        store
            .conn()
        .execute_batch(&format!(
            "INSERT INTO nodes(id,installation_id,public_key,token_hash,status,capabilities,workers,inventory,registered_at) VALUES('node','installation','event-fixture-public-key','{}','online','{{}}','[]','{{}}','2026-01-01T00:00:00Z');
             INSERT INTO projects(id,name,root,mode,version,created_at,inventory) VALUES('project','event fixture','/event-fixture','read_write',1,'2026-01-01T00:00:00Z','{{}}');
             INSERT INTO grants(id,project_id,node_id,worker_id,installation_id,operations,version,digest,created_at) VALUES('grant','project','node','worker','installation','[\"read\"]',1,'digest','2026-01-01T00:00:00Z');
             INSERT INTO tickets(id,project_id,objective,kind,relative_path,status,grant_id,grant_digest,node_id,installation_id,worker_id,attempt,cancel_requested,created_at,updated_at) VALUES
               ('ticket','project','first event','read_summary','README.md','running','grant','digest','node','installation','worker',1,0,'2026-01-01T00:00:00Z','2026-01-01T00:00:00Z'),
               ('ticket-two','project','second event','read_summary','README.md','running','grant','digest','node','installation','worker',3,0,'2026-01-01T00:00:00Z','2026-01-01T00:00:00Z');
             INSERT INTO assignments(id,ticket_id,node_id,worker_id,attempt,lease_id,lease_epoch,lease_expires_at,created_at) VALUES
               ('assignment','ticket','node','worker',1,'lease',1,'2100-01-01T00:00:00Z','2026-01-01T00:00:00Z'),
               ('assignment-two','ticket-two','node','worker',3,'lease-two',3,'2100-01-01T00:00:00Z','2026-01-01T00:00:00Z');",
            crate::store::hash(EVENT_NODE_TOKEN)
            ))
            .unwrap();
    }
    Arc::new(State {
        store: Arc::new(Mutex::new(store)),
        bootstrap_token: EVENT_NODE_TOKEN.into(),
        bootstrap_token_written: false,
        web_dir: None,
        work_changed: Arc::new(tokio::sync::Notify::new()),
    })
}

#[tokio::test]
async fn exact_installation_revocation_and_ticket_scope_never_alias_same_node() {
    let (_directory, state) = revocation_test_state();
    let root = state
        .lock()
        .unwrap()
        .get("projects", "project")
        .unwrap()
        .unwrap()["root"]
        .as_str()
        .unwrap()
        .to_owned();
    let b = json!({"project_roots":{"project":root}});
    state.lock().unwrap().conn().execute(
        "INSERT INTO nodes(id,installation_id,public_key,token_hash,status,revoked_at,capabilities,workers,inventory,registered_at,last_heartbeat) VALUES('node','installation-b','fixture-public-key-b','fixture-token-hash-b','online',NULL,?1,?2,?3,?4,?4)",
        params![json!(["read_summary"]).to_string(),json!([{"worker_id":"default","status":"online"}]).to_string(),b.to_string(),now()],
    ).unwrap();
    let app = router(state.clone());
    let node_rows = || {
        state
            .lock()
            .unwrap()
            .query("SELECT * FROM nodes ORDER BY installation_id", [])
            .unwrap()
    };
    let original = node_rows();
    let (status, ambiguity) = response_json(
        post_json(
            &app,
            "/api/v1/nodes/node/revoke".into(),
            REVOCATION_TOKEN,
            json!({}),
        )
        .await,
    )
    .await;
    assert_eq!(status, StatusCode::CONFLICT, "{ambiguity}");
    assert_eq!(ambiguity["error"]["code"], "exact_installation_required");
    assert_eq!(node_rows(), original);

    state
        .lock()
        .unwrap()
        .conn()
        .execute("UPDATE nodes SET status='online' WHERE id='node'", [])
        .unwrap();
    let before_b_assignment = {
        let store = state.lock().unwrap();
        store.conn().execute_batch("INSERT INTO tickets(id,project_id,objective,kind,relative_path,content,status,grant_id,grant_digest,node_id,installation_id,worker_id,attempt,cancel_requested,created_at,updated_at) VALUES('ticket-b','project','B task','read_summary','README.md',NULL,'running','grant','original-digest','node','installation-b','default',1,0,'2026-01-01T00:00:00Z','2026-01-01T00:00:00Z'); INSERT INTO assignments(id,ticket_id,node_id,worker_id,attempt,lease_id,lease_epoch,lease_expires_at,created_at) VALUES('assignment-b','ticket-b','node','default',1,'lease-b',1,'2100-01-01T00:00:00Z','2026-01-01T00:00:00Z');").unwrap();
        store.get("assignments", "assignment-b").unwrap().unwrap()
    };
    let notification = state.work_changed.notified();
    tokio::pin!(notification);
    notification.as_mut().enable();
    let (status, a_revoked) = response_json(
        post_json(
            &app,
            "/api/v1/nodes/node/revoke".into(),
            REVOCATION_TOKEN,
            json!({"installation_id":"installation"}),
        )
        .await,
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{a_revoked}");
    assert_eq!(a_revoked["installation_id"], "installation");
    assert_eq!(a_revoked["duplicate"], false);
    tokio::time::timeout(std::time::Duration::from_secs(2), notification)
        .await
        .expect("committed revocation must publish to the production poll notifier");
    {
        let store = state.lock().unwrap();
        let rows = store.query("SELECT id FROM nodes WHERE id='node' AND installation_id='installation' AND revoked_at IS NULL", []).unwrap();
        assert!(rows.is_empty());
        assert!(store.query("SELECT id FROM nodes WHERE id='node' AND installation_id='installation-b' AND revoked_at IS NULL", []).unwrap().len() == 1);
        assert_eq!(
            store.get("assignments", "assignment-b").unwrap().unwrap(),
            before_b_assignment
        );
        assert_eq!(
            store.get("assignments", "assignment").unwrap().unwrap()["lease_expires_at"],
            a_revoked["revoked_at"]
        );
    }
    let a_before = node_rows()[0].clone();
    let b_before = node_rows()[1].clone();
    let audit_before_replay = state.lock().unwrap().audits(None).unwrap();
    let (_, repeated_a) = response_json(
        post_json(
            &app,
            "/api/v1/nodes/node/revoke".into(),
            REVOCATION_TOKEN,
            json!({"installation_id":"installation"}),
        )
        .await,
    )
    .await;
    assert_eq!(repeated_a["revoked"], true);
    assert_eq!(repeated_a["duplicate"], true);
    assert_eq!(repeated_a["installation_id"], "installation");
    assert_eq!(repeated_a["revoked_at"], a_revoked["revoked_at"]);
    assert_eq!(node_rows(), [a_before.clone(), b_before.clone()]);
    assert_eq!(
        state.lock().unwrap().audits(None).unwrap(),
        audit_before_replay
    );
    let rejected = post_json(&app, "/api/v1/tickets".into(), REVOCATION_TOKEN, json!({
        "project_id":"project","objective":"A was revoked and cannot be replaced by B","kind":"edit_file","grant_id":"grant","node_id":"node"
    })).await;
    assert_eq!(rejected.status(), StatusCode::CONFLICT);
    assert!(response_json(rejected).await.1["error"]["message"]
        .as_str()
        .unwrap()
        .contains("No authorized online Host"));
    let granted = post_json(&app, "/api/v1/grants".into(), REVOCATION_TOKEN, json!({
        "project_id":"project","node_id":"node","project_binding_id":"binding","operations":["read"]
    })).await;
    assert_eq!(granted.status(), StatusCode::FORBIDDEN);
    assert_eq!(state.lock().unwrap().list("grants").unwrap().len(), 1);

    let (status, b_revoked) = response_json(
        post_json(
            &app,
            "/api/v1/nodes/node/revoke".into(),
            REVOCATION_TOKEN,
            json!({}),
        )
        .await,
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{b_revoked}");
    assert_eq!(b_revoked["installation_id"], "installation-b");
    assert_eq!(node_rows()[0], a_before);
    let before = state.lock().unwrap().audits(None).unwrap();
    let (status, duplicate) = response_json(
        post_json(
            &app,
            "/api/v1/nodes/node/revoke".into(),
            REVOCATION_TOKEN,
            json!({"installation_id":"installation"}),
        )
        .await,
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(duplicate["duplicate"], true);
    assert_eq!(duplicate["revoked_at"], a_revoked["revoked_at"]);
    assert_eq!(state.lock().unwrap().audits(None).unwrap(), before);
    assert_eq!(
        revocation_audits(&state.lock().unwrap(), "node.revoked").len(),
        2
    );
    for body in [
        json!({"installation_id":null}),
        json!({"installation_id":"  "}),
        json!({"unknown":true}),
        json!({"revoke_all":"yes"}),
        json!({"installation_id":"installation","revoke_all":true}),
    ] {
        let response = post_json(
            &app,
            "/api/v1/nodes/node/revoke".into(),
            REVOCATION_TOKEN,
            body,
        )
        .await;
        assert_eq!(response.status(), StatusCode::BAD_REQUEST);
    }
    assert_eq!(node_rows()[0], a_before);
}

#[tokio::test]
async fn create_grant_failure_rolls_back_grant_and_probe_records_audit_atomically() {
    let (directory, state, token) = priority_test_state(true);
    let app = router(state.clone());
    state.lock().unwrap().conn().execute_batch("CREATE TRIGGER reject_new_grant_audit BEFORE INSERT ON audits WHEN NEW.action='grant.created' BEGIN SELECT RAISE(ABORT,'owned grant audit failure'); END; CREATE TRIGGER reject_new_probe_audit BEFORE INSERT ON audits WHEN NEW.action='project.probed' BEGIN SELECT RAISE(ABORT,'owned probe audit failure'); END;").unwrap();
    let before = state.lock().unwrap().audits(None).unwrap();
    let grant = post_json(&app, "/api/v1/grants".into(), token, json!({"project_id":"project","node_id":"node","project_binding_id":"binding","operations":["read"]})).await;
    assert_eq!(grant.status(), StatusCode::BAD_REQUEST);
    assert_eq!(state.lock().unwrap().list("grants").unwrap().len(), 1);
    assert_eq!(state.lock().unwrap().audits(None).unwrap(), before);
    state
        .lock()
        .unwrap()
        .conn()
        .execute_batch("DROP TRIGGER reject_new_grant_audit")
        .unwrap();
    let success = post_json(&app, "/api/v1/grants".into(), token, json!({"project_id":"project","node_id":"node","project_binding_id":"binding","operations":["read"]})).await;
    assert_eq!(success.status(), StatusCode::OK);
    let created_project = post_json(
        &app,
        "/api/v1/projects".into(),
        token,
        json!({"name":"Another owned fixture","root":directory.path(),"mode":"read_only"}),
    )
    .await;
    assert_eq!(created_project.status(), StatusCode::BAD_REQUEST);
    assert_eq!(
        state
            .lock()
            .unwrap()
            .query(
                "SELECT id FROM projects WHERE name='Another owned fixture'",
                []
            )
            .unwrap()
            .len(),
        0
    );
    let audit_actions = state
        .lock()
        .unwrap()
        .query(
            "SELECT action FROM audits WHERE action='project.probed'",
            [],
        )
        .unwrap();
    assert!(audit_actions.is_empty());
    state
        .lock()
        .unwrap()
        .conn()
        .execute_batch("DROP TRIGGER reject_new_probe_audit")
        .unwrap();
    let created = post_json(
        &app,
        "/api/v1/projects".into(),
        token,
        json!({"name":"Another owned fixture","root":directory.path(),"mode":"read_only"}),
    )
    .await;
    let (created_status, created_body) = response_json(created).await;
    assert_eq!(created_status, StatusCode::OK, "{created_body}");
    state.lock().unwrap().conn().execute_batch("CREATE TRIGGER reject_new_probe_audit BEFORE INSERT ON audits WHEN NEW.action='project.probed' BEGIN SELECT RAISE(ABORT,'owned probe audit failure'); END;").unwrap();
    let existing_project = state
        .lock()
        .unwrap()
        .get("projects", "project")
        .unwrap()
        .unwrap();
    let old_version = existing_project["version"].as_i64().unwrap();
    let probe = post_json(
        &app,
        "/api/v1/projects/project/probe".into(),
        token,
        json!({}),
    )
    .await;
    assert_eq!(probe.status(), StatusCode::BAD_REQUEST);
    assert_eq!(
        state
            .lock()
            .unwrap()
            .get("projects", "project")
            .unwrap()
            .unwrap(),
        existing_project
    );
    state
        .lock()
        .unwrap()
        .conn()
        .execute_batch("DROP TRIGGER reject_new_probe_audit")
        .unwrap();
    let success = post_json(
        &app,
        "/api/v1/projects/project/probe".into(),
        token,
        json!({}),
    )
    .await;
    assert_eq!(success.status(), StatusCode::OK);
    let (_, success) = response_json(success).await;
    assert_eq!(success["project"]["version"], old_version + 1);
    assert_eq!(
        state
            .lock()
            .unwrap()
            .query(
                "SELECT action FROM audits WHERE action='project.probed'",
                []
            )
            .unwrap()
            .len(),
        2
    );
    assert!(state.lock().unwrap().verify_audit().unwrap());
}

#[tokio::test]
async fn enrollment_creation_and_cancel_audit_are_atomic_and_noops_have_no_new_audit() {
    const TOKEN: &str = "atomic-enrollment-cancel-test-token";
    let directory = tempfile::tempdir().unwrap();
    let store = crate::store::Store::open(directory.path()).unwrap();
    store
        .set_setting("client_token_hash", &store::hash(TOKEN))
        .unwrap();
    store.conn().execute_batch("INSERT INTO projects(id,name,root,mode,version,created_at,inventory) VALUES('project','Cancel fixture','/owned/cancel','read_only',1,'2026-01-01T00:00:00Z','{}'); INSERT INTO grants(id,project_id,node_id,worker_id,installation_id,operations,version,digest,created_at) VALUES('grant','project','node','default','installation','[\"read\"]',1,'digest','2026-01-01T00:00:00Z'); INSERT INTO tickets(id,project_id,objective,kind,relative_path,content,status,grant_id,grant_digest,node_id,installation_id,worker_id,attempt,cancel_requested,created_at,updated_at) VALUES ('ticket','project','stop','read_summary','README.md',NULL,'running','grant','digest','node','installation','default',1,0,'2026-01-01T00:00:00Z','2026-01-01T00:00:00Z'), ('done','project','done','read_summary','README.md',NULL,'succeeded','grant','digest','node','installation','default',1,0,'2026-01-01T00:00:00Z','2026-01-01T00:00:00Z'); INSERT INTO assignments(id,ticket_id,node_id,worker_id,attempt,lease_id,lease_epoch,lease_expires_at,created_at) VALUES('assignment','ticket','node','default',1,'lease',1,'2100-01-01T00:00:00Z','2026-01-01T00:00:00Z'); CREATE TRIGGER reject_cancel_audit BEFORE INSERT ON audits WHEN NEW.action='cancel.requested' BEGIN SELECT RAISE(ABORT,'owned cancel audit failure'); END; CREATE TRIGGER reject_enrollment_audit BEFORE INSERT ON audits WHEN NEW.action='enrollment.created' BEGIN SELECT RAISE(ABORT,'owned enrollment audit failure'); END;").unwrap();
    let before = store.query("SELECT * FROM audits", []).unwrap();
    let state = Arc::new(State {
        store: Arc::new(Mutex::new(store)),
        bootstrap_token: TOKEN.into(),
        bootstrap_token_written: false,
        web_dir: None,
        work_changed: Arc::new(tokio::sync::Notify::new()),
    });
    let app = router(state.clone());
    for path in ["/api/v1/tickets/ticket/cancel", "/api/v1/enrollment-codes"] {
        let response = post_json(&app, path.into(), TOKEN, json!({})).await;
        assert_eq!(response.status(), StatusCode::BAD_REQUEST, "{path}");
        let store = state.lock().unwrap();
        assert_eq!(store.query("SELECT * FROM audits", []).unwrap(), before);
        assert_eq!(
            store.get("tickets", "ticket").unwrap().unwrap()["cancel_requested"],
            false
        );
        assert_eq!(
            store.get("assignments", "assignment").unwrap().unwrap()["cancelled_at"],
            Value::Null
        );
        assert!(store
            .query("SELECT id FROM enrollment_codes", [])
            .unwrap()
            .is_empty());
    }
    state
        .lock()
        .unwrap()
        .conn()
        .execute_batch("DROP TRIGGER reject_cancel_audit; DROP TRIGGER reject_enrollment_audit;")
        .unwrap();
    let enrollment = post_json(&app, "/api/v1/enrollment-codes".into(), TOKEN, json!({})).await;
    assert_eq!(enrollment.status(), StatusCode::OK);
    let response = post_json(
        &app,
        "/api/v1/tickets/ticket/cancel".into(),
        TOKEN,
        json!({}),
    )
    .await;
    assert_eq!(response.status(), StatusCode::OK);
    let (_, cancel) = response_json(response).await;
    assert_eq!(cancel["changed"], true);
    assert_eq!(cancel["status"], "cancel_requested");
    let row = state
        .lock()
        .unwrap()
        .get("tickets", "ticket")
        .unwrap()
        .unwrap();
    for id in ["ticket", "ticket", "done"] {
        let before = state.lock().unwrap().audits(None).unwrap();
        let response = post_json(
            &app,
            format!("/api/v1/tickets/{id}/cancel"),
            TOKEN,
            json!({}),
        )
        .await;
        assert_eq!(response.status(), StatusCode::OK);
        let (_, duplicate) = response_json(response).await;
        assert_eq!(duplicate["changed"], false);
        assert_eq!(duplicate["duplicate"], id != "done", "{duplicate}");
        assert_eq!(state.lock().unwrap().audits(None).unwrap(), before);
    }
    assert_eq!(
        state
            .lock()
            .unwrap()
            .get("tickets", "ticket")
            .unwrap()
            .unwrap(),
        row
    );
    assert_eq!(
        revocation_audits(&state.lock().unwrap(), "cancel.requested").len(),
        1
    );
}

async fn public_post(app: &Router, path: &str, body: Value) -> Response {
    app.clone()
        .oneshot(
            axum::extract::Request::builder()
                .method("POST")
                .uri(path)
                .header(header::CONTENT_TYPE, "application/json")
                .body(Body::from(body.to_string()))
                .unwrap(),
        )
        .await
        .unwrap()
}

#[tokio::test]
async fn enrollment_check_is_public_bounded_and_non_destructive_and_challenges_expire() {
    const TOKEN: &str = "enrollment-readiness-test-token";
    let directory = tempfile::tempdir().unwrap();
    let store = crate::store::Store::open(directory.path()).unwrap();
    store
        .set_setting("client_token_hash", &crate::store::hash(TOKEN))
        .unwrap();
    let state = Arc::new(State {
        store: Arc::new(Mutex::new(store)),
        bootstrap_token: TOKEN.into(),
        bootstrap_token_written: false,
        web_dir: None,
        work_changed: Arc::new(tokio::sync::Notify::new()),
    });
    let app = router(state.clone());
    let issued =
        response_json(post_json(&app, "/api/v1/enrollment-codes".into(), TOKEN, json!({})).await)
            .await;
    assert_eq!(issued.0, StatusCode::OK);
    let code = issued.1["code"].as_str().unwrap().to_owned();
    let snapshot = |state: &State| {
        let store = state.lock().unwrap();
        [
            "challenges",
            "enrollment_codes",
            "nodes",
            "audits",
            "requests",
        ]
        .into_iter()
        .map(|table| {
            let count = store
                .conn()
                .query_row(&format!("SELECT COUNT(*) FROM {table}"), [], |row| {
                    row.get::<_, i64>(0)
                })
                .unwrap();
            (table, count)
        })
        .collect::<Vec<_>>()
    };
    let before = snapshot(&state);
    for _ in 0..2 {
        let (status, body) = response_json(
            public_post(
                &app,
                "/api/v1/nodes/enrollment-check",
                json!({"enrollment_code":code}),
            )
            .await,
        )
        .await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(
            body,
            json!({"ready":true,"expires_at":issued.1["expires_at"]})
        );
        assert_eq!(snapshot(&state), before);
    }
    for bad in [
        json!({}),
        json!({"enrollment_code":null}),
        json!({"enrollment_code":" "}),
        json!({"enrollment_code":code,"node_id":"forbidden"}),
        json!({"enrollment_code":code,"nonce":"forbidden"}),
    ] {
        assert_eq!(
            public_post(&app, "/api/v1/nodes/enrollment-check", bad)
                .await
                .status(),
            StatusCode::BAD_REQUEST
        );
    }
    assert_eq!(snapshot(&state), before);
    let invalid = response_json(
        public_post(
            &app,
            "/api/v1/nodes/enrollment-check",
            json!({"enrollment_code":"enroll_not-present"} ),
        )
        .await,
    )
    .await;
    assert_eq!(invalid.0, StatusCode::FORBIDDEN);
    assert_eq!(invalid.1["error"]["code"], "enrollment_denied");
    state.lock().unwrap().conn().execute("UPDATE enrollment_codes SET expires_at='2000-01-01T00:00:00Z' WHERE id=(SELECT id FROM enrollment_codes WHERE used_at IS NULL)", []).unwrap();
    let expired = response_json(
        public_post(
            &app,
            "/api/v1/nodes/enrollment-check",
            json!({"enrollment_code":code}),
        )
        .await,
    )
    .await;
    assert_eq!(expired.0, StatusCode::FORBIDDEN);
    assert_eq!(snapshot(&state), before);
    let key = loom_protocol::NodePublicKey::from_bytes([42u8; 32]).unwrap();
    let challenge = json!({"protocol":"loom.node.v1","node_id":key.node_id().unwrap().as_str(),"installation_id":"installation","public_key":key.to_base64url()});
    for i in 0..8 {
        let challenge =
            response_json(public_post(&app, "/api/v1/nodes/challenge", challenge.clone()).await)
                .await;
        assert_eq!(
            challenge.0,
            StatusCode::OK,
            "challenge {i}: {}",
            challenge.1
        );
    }
    let capped =
        response_json(public_post(&app, "/api/v1/nodes/challenge", challenge.clone()).await).await;
    assert_eq!(capped.0, StatusCode::TOO_MANY_REQUESTS);
    assert_eq!(capped.1["error"]["code"], "challenge_rate_limited");
    // The public readiness check did not write. The ordinary challenge
    // writer then pruned this already expired, unconsumed enrollment row.
    state.lock().unwrap().conn().execute_batch("UPDATE challenges SET expires_at='2000-01-01T00:00:00Z'; UPDATE enrollment_codes SET used_at='2000-01-01T00:00:00Z';").unwrap();
    let recovered = public_post(&app, "/api/v1/nodes/challenge", challenge).await;
    assert_eq!(recovered.status(), StatusCode::OK);
    let (challenges, codes): (i64, i64) = {
        let store = state.lock().unwrap();
        (
            store
                .conn()
                .query_row("SELECT COUNT(*) FROM challenges", [], |r| r.get(0))
                .unwrap(),
            store
                .conn()
                .query_row("SELECT COUNT(*) FROM enrollment_codes", [], |r| r.get(0))
                .unwrap(),
        )
    };
    assert_eq!((challenges, codes), (1, 0));
}

async fn get_json(app: &Router, uri: String, token: &str) -> (StatusCode, Value) {
    let response = app
        .clone()
        .oneshot(
            axum::extract::Request::builder()
                .method("GET")
                .uri(uri)
                .header(header::AUTHORIZATION, format!("Bearer {token}"))
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    let status = response.status();
    let raw = axum::body::to_bytes(response.into_body(), 1024 * 1024)
        .await
        .unwrap();
    (
        status,
        serde_json::from_slice(&raw).unwrap_or_else(
            |error| json!({"raw":String::from_utf8_lossy(&raw),"parse_error":error.to_string()}),
        ),
    )
}

#[tokio::test]
async fn list_pages_preserve_legacy_arrays_and_follow_server_cursors_to_exhaustion() {
    let (_directory, state, token) = priority_test_state(true);
    let app = router(state.clone());
    for path in [
        "/api/v1/tickets",
        "/api/v1/grants",
        "/api/v1/memories",
        "/api/v1/audit",
    ] {
        let response = app
            .clone()
            .oneshot(
                axum::extract::Request::builder()
                    .uri(path)
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(
            response.status(),
            StatusCode::UNAUTHORIZED,
            "{path} default query must retain admin authentication"
        );
    }
    for i in 0..5 {
        let (status, ticket) = response_json(post_json(&app, "/api/v1/tickets".into(), token, json!({"project_id":"project","objective":format!("paginated ticket {i}"),"grant_id":"grant","node_id":"node"})).await).await;
        assert_eq!(status, StatusCode::OK, "{ticket}");
    }
    post_json(&app, "/api/v1/grants".into(), token, json!({"project_id":"project","node_id":"node","project_binding_id":"binding","operations":["read"]})).await;
    for text in ["first memory", "second memory"] {
        let result = post_json(
            &app,
            "/api/v1/memories".into(),
            token,
            json!({"content":text,"scope":"project","project_id":"project"}),
        )
        .await;
        assert_eq!(result.status(), StatusCode::OK);
    }
    for field in ["tickets", "grants", "memories", "audit"] {
        let path = field;
        let path = format!("/api/v1/{path}");
        let expected = get_json(&app, path.clone(), token).await;
        assert_eq!(expected.0, StatusCode::OK);
        let expected = expected.1[field].as_array().unwrap().clone();
        assert!(!expected.is_empty());
        let expected_count = expected.len();
        let mut cursor = None;
        let mut seen = Vec::new();
        for page_index in 0..10 {
            let uri = cursor.map_or_else(
                || format!("{path}?limit=2"),
                |cursor| format!("{path}?limit=2&cursor={cursor}"),
            );
            let (status, page) = get_json(&app, uri, token).await;
            assert_eq!(status, StatusCode::OK, "{page}");
            assert!(page[field].as_array().unwrap().len() <= 2);
            seen.extend(page[field].as_array().unwrap().iter().cloned());
            if page["has_more"] != true {
                assert_eq!(page["next_cursor"], Value::Null);
                break;
            }
            cursor = page["cursor"].as_str().map(ToOwned::to_owned);
            assert!(
                cursor.is_some(),
                "continuation cursor is mandatory, page {page_index}"
            );
            assert!(page_index < 9, "pagination must terminate");
        }
        assert_eq!(&seen, &expected, "{field}");
        assert_eq!(expected_count, seen.len(), "{field}");
    }
    let filtered = get_json(
        &app,
        "/api/v1/audit?ticket_id=nonexistent&limit=1".into(),
        token,
    )
    .await;
    assert_eq!(filtered.0, StatusCode::OK);
    assert!(filtered.1["audit"].as_array().unwrap().is_empty());
    for invalid in [
        "limit=0",
        "limit=201",
        "limit=text",
        "cursor=0",
        "cursor=abc",
        "cursor=01",
    ] {
        for path in ["tickets", "grants", "memories", "audit"] {
            let response = get_json(&app, format!("/api/v1/{path}?{invalid}"), token).await;
            assert_eq!(
                response.0,
                StatusCode::BAD_REQUEST,
                "{path}?{invalid}: {}",
                response.1
            );
        }
    }
}

#[tokio::test]
async fn notify_wakes_assignment_poll_and_reconcile_requires_node_auth() {
    let (_directory, state, token) = priority_test_state(true);
    const NODE_TOKEN: &str = "owned-node-poll-test-token";
    state
        .lock()
        .unwrap()
        .conn()
        .execute(
            "UPDATE nodes SET token_hash=?1 WHERE id='node'",
            [crate::store::hash(NODE_TOKEN)],
        )
        .unwrap();
    let app = router(state.clone());
    let envelope = json!({"protocol":"loom.node.v1","node_id":"node","installation_id":"installation","request_id":"poll-initial","wait_seconds":0});
    let requested = tokio::time::timeout(
        std::time::Duration::from_secs(1),
        post_json(
            &app,
            "/api/v1/nodes/assignments/poll".into(),
            NODE_TOKEN,
            envelope,
        ),
    )
    .await
    .unwrap();
    let (_, empty) = response_json(requested).await;
    assert!(
        empty["assignment"].is_null(),
        "fixtures have no Assignment yet: {empty}"
    );
    let polling_app = app.clone();
    let poll = tokio::spawn(async move {
        post_json(&polling_app, "/api/v1/nodes/assignments/poll".into(), NODE_TOKEN, json!({"protocol":"loom.node.v1","node_id":"node","installation_id":"installation","request_id":"wait-for-ticket","wait_seconds":10})).await
    });
    tokio::time::sleep(std::time::Duration::from_millis(20)).await;
    let started = std::time::Instant::now();
    let created = post_json(&app, "/api/v1/tickets".into(), token, json!({"project_id":"project","objective":"wake the waiting installation","grant_id":"grant","node_id":"node"})).await;
    assert_eq!(created.status(), StatusCode::OK);
    let done = tokio::time::timeout(std::time::Duration::from_millis(700), poll)
        .await
        .expect("Notify must wake before the one-second watchdog")
        .unwrap();
    let (_, assigned) = response_json(done).await;
    assert_eq!(assigned["assignment"]["grant"]["id"], "grant");
    assert!(started.elapsed() < std::time::Duration::from_millis(700));
    let auth_envelope = json!({"protocol":"loom.node.v1","node_id":"node","installation_id":"installation","request_id":"reconcile-auth"});
    let unauthenticated = public_post(
        &app,
        "/api/v1/nodes/effects/reconcile",
        auth_envelope.clone(),
    )
    .await;
    assert_eq!(unauthenticated.status(), StatusCode::UNAUTHORIZED);
    let authenticated = post_json(
        &app,
        "/api/v1/nodes/effects/reconcile".into(),
        NODE_TOKEN,
        auth_envelope,
    )
    .await;
    assert_eq!(authenticated.status(), StatusCode::NOT_IMPLEMENTED);
}

#[tokio::test]
async fn explicit_cancel_publishes_change_after_the_committed_stop() {
    let (_directory, state, token) = priority_test_state(false);
    state.lock().unwrap().conn().execute_batch("INSERT INTO tickets(id,project_id,objective,kind,relative_path,content,status,grant_id,grant_digest,node_id,installation_id,worker_id,attempt,cancel_requested,created_at,updated_at) VALUES('idle-ticket','project','No assignment must be fabricated','read_summary','README.md',NULL,'pending','grant','digest','node','installation','default',0,0,'2026-01-01T00:00:00Z','2026-01-01T00:00:00Z')").unwrap();
    let app = router(state.clone());
    let listener = tokio::spawn({
        let notified = state.work_changed.clone();
        async move { notified.notified().await }
    });
    tokio::task::yield_now().await;
    let (_, body) = response_json(
        post_json(
            &app,
            "/api/v1/tickets/idle-ticket/cancel".into(),
            token,
            json!({}),
        )
        .await,
    )
    .await;
    assert_eq!(body["changed"], true, "{body}");
    assert_eq!(body["status"], "cancelled", "{body}");
    tokio::time::timeout(std::time::Duration::from_secs(2), listener)
        .await
        .expect("the actual cancel handler must publish its committed change")
        .unwrap();
    assert_eq!(
        state
            .lock()
            .unwrap()
            .get("tickets", "idle-ticket")
            .unwrap()
            .unwrap()["status"],
        "cancelled"
    );
    assert!(state
        .lock()
        .unwrap()
        .query(
            "SELECT id FROM assignments WHERE ticket_id='idle-ticket'",
            []
        )
        .unwrap()
        .is_empty());
}

#[tokio::test]
async fn blocking_project_probe_does_not_block_health_or_bootstrap() {
    let (directory, state, token) = priority_test_state(true);
    let root = directory.path().join("probe-concurrency");
    std::fs::create_dir(&root).unwrap();
    state
        .lock()
        .unwrap()
        .conn()
        .execute(
            "UPDATE projects SET root=?1 WHERE id='project'",
            [root.to_string_lossy()],
        )
        .unwrap();
    let gate = Arc::new((std::sync::Barrier::new(2), std::sync::Barrier::new(2)));
    TEST_PROJECT_PROBE_GATE.set(gate.clone()).unwrap();
    let app = router(state.clone());
    let probe = tokio::spawn({
        let app = app.clone();
        async move {
            post_json(
                &app,
                "/api/v1/projects/project/probe".into(),
                "ticket-priority-test-token-12345",
                json!({}),
            )
            .await
        }
    });
    let entered = tokio::task::spawn_blocking({
        let gate = gate.clone();
        move || gate.0.wait()
    });
    tokio::time::timeout(std::time::Duration::from_secs(2), entered)
        .await
        .expect("probe must enter the gated blocking IO")
        .expect("probe blocking task failed");
    let health = tokio::time::timeout(
        std::time::Duration::from_millis(300),
        app.clone().oneshot(
            axum::extract::Request::builder()
                .uri("/api/v1/health")
                .body(Body::empty())
                .unwrap(),
        ),
    )
    .await;
    assert!(health.is_ok(), "health must not wait for a slow probe");
    assert_eq!(health.unwrap().unwrap().status(), StatusCode::OK);
    let bootstrap = tokio::time::timeout(
        std::time::Duration::from_millis(300),
        get_json(&app, "/api/v1/bootstrap".into(), token),
    )
    .await;
    assert!(
        bootstrap.is_ok(),
        "bootstrap must not wait for a slow probe"
    );
    assert_eq!(bootstrap.unwrap().0, StatusCode::OK);
    gate.1.wait();
    let result = tokio::time::timeout(std::time::Duration::from_secs(3), probe)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(result.status(), StatusCode::OK);
}

fn event_body() -> Value {
    json!({
        "protocol":"loom.node.v1", "node_id":"node", "installation_id":"installation",
        "request_id":"event-request", "ticket_id":"ticket", "assignment_id":"assignment",
        "lease_epoch":1, "activity":"Original visible progress", "kind":"activity",
        "sender":"worker", "session_ref":{"session_id":"session","observed_seq":3},
        "metadata":{"nested":[1,{"z":true,"a":null}]}
    })
}

async fn event_request(app: &Router, body: &Value) -> (StatusCode, Value) {
    event_request_with_token(app, body, EVENT_NODE_TOKEN).await
}

async fn event_request_with_token(app: &Router, body: &Value, token: &str) -> (StatusCode, Value) {
    response_json(post_json(app, "/api/v1/nodes/events".into(), token, body.clone()).await).await
}

fn event_fixture_counts(store: &crate::store::Store, request_id: &str) -> (usize, usize) {
    (
        store
            .query("SELECT * FROM messages WHERE request_id=?1", [request_id])
            .unwrap()
            .len(),
        store
            .query(
                "SELECT * FROM requests WHERE node_id='node' AND route='events' AND request_id=?1",
                [request_id],
            )
            .unwrap()
            .len(),
    )
}

#[tokio::test]
async fn event_receipt_preserves_canonical_replay_across_restart() {
    let directory = tempfile::tempdir().unwrap();
    let database = directory.path().join("receipt-db");
    let state = event_test_state(&database);
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    let server_state = state.clone();
    let server = tokio::spawn(async move {
        axum::serve(listener, router(server_state)).await.unwrap();
    });
    let app = router(state.clone());
    let (status, first) = event_request(&app, &event_body()).await;
    assert_eq!(status, StatusCode::OK, "{first}");
    assert_eq!(first["accepted"], true);
    assert_eq!(first["duplicate"], false);
    assert_eq!(first["node_id"], "node");
    let (original, receipt_before) = {
        let store = state.lock().unwrap();
        (
            store
                .query(
                    "SELECT * FROM messages WHERE request_id='event-request'",
                    [],
                )
                .unwrap(),
            store
                .query(
                    "SELECT * FROM requests WHERE route='events' AND request_id='event-request'",
                    [],
                )
                .unwrap(),
        )
    };
    assert_eq!(original.len(), 1);
    assert_eq!(receipt_before.len(), 1);
    assert_eq!(first["message_id"], original[0]["id"]);
    assert!(!serde_json::to_string(&receipt_before)
        .unwrap()
        .contains(EVENT_NODE_TOKEN));

    // Generated by actual JS LoomNodeClient.prototype.logicalDigest for
    // event_body: hash(canonical({logical_fields:body_without_request_id})).
    // The protected logical_fields wrapper is part of the wire contract.
    assert_eq!(
        receipt_before[0]["payload_digest"],
        "800bf40b7a22b3fe9845640b3ef59adf6aef2e4200f566b87f48101c1e8274e8"
    );

    // Raw JSON formatting and object order are irrelevant, but array order is not.
    let replay_raw = r#"{
      "metadata":{"nested":[1,{"a":null,"z":true}]},
      "session_ref":{"observed_seq":3,"session_id":"session"},
      "sender":"worker", "kind":"activity", "activity":"Original visible progress",
      "lease_epoch":1, "assignment_id":"assignment", "ticket_id":"ticket",
      "request_id":"event-request", "installation_id":"installation",
      "node_id":"node", "protocol":"loom.node.v1"
    }"#;
    let response = reqwest::Client::new()
        .post(format!("http://{address}/api/v1/nodes/events"))
        .bearer_auth(EVENT_NODE_TOKEN)
        .header(header::CONTENT_TYPE, "application/json")
        .body(replay_raw)
        .send()
        .await
        .unwrap();
    assert_eq!(response.status(), reqwest::StatusCode::OK);
    let duplicate = response.json::<Value>().await.unwrap();
    assert_eq!(duplicate["accepted"], true);
    assert_eq!(duplicate["duplicate"], true);
    assert_eq!(duplicate["message_id"], first["message_id"]);

    let replay: Value = serde_json::from_str(replay_raw).unwrap();
    let (status, duplicate) = event_request(&app, &replay).await;
    assert_eq!(status, StatusCode::OK, "{duplicate}");
    assert_eq!(duplicate["accepted"], true);
    assert_eq!(duplicate["duplicate"], true);
    assert_eq!(duplicate["message_id"], first["message_id"]);

    server.abort();
    let reopened = event_test_state(&database);
    let app = router(reopened.clone());
    let (status, duplicate) = event_request(&app, &replay).await;
    assert_eq!(status, StatusCode::OK, "{duplicate}");
    assert_eq!(duplicate["duplicate"], true);
    assert_eq!(duplicate["message_id"], first["message_id"]);
    {
        let store = reopened.lock().unwrap();
        assert_eq!(event_fixture_counts(&store, "event-request"), (1, 1));
        assert_eq!(
            store
                .query(
                    "SELECT * FROM messages WHERE request_id='event-request'",
                    []
                )
                .unwrap(),
            original
        );
        assert_eq!(
            store
                .query(
                    "SELECT * FROM requests WHERE route='events' AND request_id='event-request'",
                    []
                )
                .unwrap(),
            receipt_before
        );
    }
    let mut reordered = replay;
    reordered["metadata"]["nested"] = json!([{"a":null,"z":true}, 1]);
    let (status, conflict) = event_request(&app, &reordered).await;
    assert_eq!(status, StatusCode::CONFLICT, "{conflict}");
    assert_eq!(conflict["error"]["code"], "idempotency_conflict");
}

#[tokio::test]
async fn event_receipt_replay_is_not_corrupted_by_another_node_request_id() {
    const OTHER_TOKEN: &str = "event-other-token-123456789012345";
    let directory = tempfile::tempdir().unwrap();
    let database = directory.path().join("node-replay-db");
    let state = event_test_state(&database);
    state
        .lock()
        .unwrap()
        .conn()
        .execute_batch(&format!(
            "INSERT INTO nodes(id,installation_id,public_key,token_hash,status,capabilities,workers,inventory,registered_at) VALUES('node-two','installation-two','other-fixture-public-key','{}','online','{{}}','[]','{{}}','2026-01-01T00:00:00Z');
             INSERT INTO grants(id,project_id,node_id,worker_id,installation_id,operations,version,digest,created_at) VALUES('grant-two','project','node-two','worker','installation-two','[\"read\"]',1,'digest-two','2026-01-01T00:00:00Z');
             INSERT INTO tickets(id,project_id,objective,kind,relative_path,status,grant_id,grant_digest,node_id,installation_id,worker_id,attempt,cancel_requested,created_at,updated_at) VALUES('ticket-other','project','other event','read_summary','README.md','running','grant-two','digest-two','node-two','installation-two','worker',1,0,'2026-01-01T00:00:00Z','2026-01-01T00:00:00Z');
             INSERT INTO assignments(id,ticket_id,node_id,worker_id,attempt,lease_id,lease_epoch,lease_expires_at,created_at) VALUES('assignment-other','ticket-other','node-two','worker',1,'lease-other',1,'2100-01-01T00:00:00Z','2026-01-01T00:00:00Z');",
            crate::store::hash(OTHER_TOKEN)
        ))
        .unwrap();
    let app = router(state);
    let first = event_request(&app, &event_body()).await;
    let mut other = event_body();
    other["node_id"] = json!("node-two");
    other["installation_id"] = json!("installation-two");
    other["ticket_id"] = json!("ticket-other");
    other["assignment_id"] = json!("assignment-other");
    other["activity"] = json!("Independent other Node event");
    assert_eq!(
        event_request_with_token(&app, &other, OTHER_TOKEN).await.0,
        StatusCode::OK
    );
    drop(app);
    let reopened = event_test_state(&database);
    let app = router(reopened);
    let (status, replay) = event_request(&app, &event_body()).await;
    assert_eq!(status, StatusCode::OK, "{replay}");
    assert_eq!(replay["duplicate"], true);
    assert_eq!(replay["message_id"], first.1["message_id"]);
    let (status, other_replay) = event_request_with_token(&app, &other, OTHER_TOKEN).await;
    assert_eq!(status, StatusCode::OK, "{other_replay}");
    assert_eq!(other_replay["duplicate"], true);
}

#[tokio::test]
async fn event_receipt_conflicts_without_mutating_original_or_current_gate() {
    let directory = tempfile::tempdir().unwrap();
    let state = event_test_state(directory.path());
    let app = router(state.clone());
    assert_eq!(event_request(&app, &event_body()).await.0, StatusCode::OK);
    let original = {
        let store = state.lock().unwrap();
        store
            .query(
                "SELECT * FROM messages WHERE request_id='event-request'",
                [],
            )
            .unwrap()
    };
    let variants = [
        ("activity", json!("Changed content")),
        (
            "content",
            json!("Fallback content changes the complete body"),
        ),
        ("kind", json!("heartbeat")),
        ("sender", json!("assistant")),
        (
            "session_ref",
            json!({"session_id":"other","observed_seq":3}),
        ),
        ("assignment_id", json!("assignment-two")),
        ("ticket_id", json!("ticket-two")),
        ("lease_epoch", json!(3)),
        ("source_verified", json!(true)),
        ("unrelated_extra_field", json!(false)),
    ];
    for (field, value) in variants {
        let mut changed = event_body();
        if matches!(field, "assignment_id" | "ticket_id" | "lease_epoch") {
            // The second legal Assignment has a different current epoch;
            // reusing the same opaque ID must still hit the Node receipt gate.
            changed["ticket_id"] = json!("ticket-two");
            changed["assignment_id"] = json!("assignment-two");
            changed["lease_epoch"] = json!(3);
        }
        changed[field] = value;
        let (status, body) = event_request(&app, &changed).await;
        assert_eq!(status, StatusCode::CONFLICT, "{field}: {body}");
        assert_eq!(body["error"]["code"], "idempotency_conflict", "{field}");
        let store = state.lock().unwrap();
        assert_eq!(event_fixture_counts(&store, "event-request"), (1, 1));
        assert_eq!(
            store
                .query(
                    "SELECT * FROM messages WHERE request_id='event-request'",
                    []
                )
                .unwrap(),
            original,
            "{field}"
        );
    }
    let mut stale = event_body();
    stale["lease_epoch"] = json!(99);
    let (status, body) = event_request(&app, &stale).await;
    assert_eq!(status, StatusCode::FORBIDDEN, "{body}");
    assert_eq!(body["error"]["code"], "stale_lease");
}

#[tokio::test]
async fn event_legacy_collision_is_proved_and_source_namespace_stays_separate() {
    let directory = tempfile::tempdir().unwrap();
    let state = event_test_state(directory.path());
    let app = router(state.clone());
    {
        let store = state.lock().unwrap();
        store.conn().execute(
            "INSERT INTO messages(id,ticket_id,sender,recipient,kind,content,session_ref,visibility,created_at,request_id) VALUES('legacy','ticket','worker','concierge','activity','Original visible progress',' { \"observed_seq\":3, \"session_id\":\"session\" } ','summary','2026-01-01T00:00:00Z','legacy-request')",
            [],
        ).unwrap();
        // Same scalar request_id on a different Ticket proves source_event_id
        // rather than the (ticket_id,request_id) key separates those histories.
        store.conn().execute_batch(
            "INSERT INTO source_instances(id,owner_key,source_key,kind,definition_digest,created_at,updated_at) VALUES('source','legacy-source','key','webhook','digest','2026-01-01T00:00:00Z','2026-01-01T00:00:00Z');
             INSERT INTO source_threads(id,source_id,client_thread_id,last_sequence,created_at,updated_at) VALUES('thread','source','client',0,'2026-01-01T00:00:00Z','2026-01-01T00:00:00Z');
             INSERT INTO source_events(id,source_id,thread_id,external_event_id,kind,content,payload_digest,received_at,source_sequence,thread_sequence) VALUES('source-event','source','thread','legacy','user_message','Legacy source collision','digest','2026-01-01T00:00:00Z',1,1);
             INSERT INTO messages(id,ticket_id,sender,recipient,kind,content,visibility,created_at,request_id,source_event_id) VALUES('source-message','ticket-two','user','concierge','conversation','Legacy source collision','private','2026-01-01T00:00:00Z','legacy:collision','source-event');",
        ).unwrap();
    }
    let mut legacy = event_body();
    legacy["request_id"] = json!("legacy-request");
    let (status, replay) = event_request(&app, &legacy).await;
    assert_eq!(status, StatusCode::OK, "{replay}");
    assert_eq!(replay["duplicate"], true);
    assert_eq!(replay["message_id"], "legacy");
    assert_eq!(
        event_fixture_counts(&state.lock().unwrap(), "legacy-request"),
        (1, 0)
    );

    state.lock().unwrap().conn().execute(
        "UPDATE messages SET session_ref='{\"session_id\":\"different\",\"observed_seq\":3}' WHERE id='legacy'",
        [],
    ).unwrap();
    let (status, conflict) = event_request(&app, &legacy).await;
    assert_eq!(status, StatusCode::CONFLICT, "{conflict}");
    assert_eq!(conflict["error"]["code"], "idempotency_conflict");

    let mut independent = event_body();
    independent["request_id"] = json!("legacy:collision");
    let (status, accepted) = event_request(&app, &independent).await;
    assert_eq!(status, StatusCode::OK, "{accepted}");
    assert_eq!(accepted["duplicate"], false);
    let store = state.lock().unwrap();
    assert_eq!(event_fixture_counts(&store, "legacy:collision"), (2, 1));
    assert_eq!(
        store
            .query(
                "SELECT source_event_id FROM messages WHERE id='source-message'",
                []
            )
            .unwrap()[0]["source_event_id"],
        "source-event"
    );
}

#[tokio::test]
async fn event_receipt_replays_the_validated_normalized_session_projection() {
    let directory = tempfile::tempdir().unwrap();
    let state = event_test_state(directory.path());
    let artifact_id = "22222222-2222-4222-8222-222222222222";
    let session_id = "11111111-1111-4111-8111-111111111111";
    let pipeline_id = "33333333-3333-4333-8333-333333333333";
    let artifact_bytes = b"source";
    let artifact_digest = crate::sha256(artifact_bytes);
    let parent_session = json!({
        "harness":"dsh", "session_id":session_id, "protocol":"dsh-session-log",
        "host_api":"bounded-fixture-host", "observed_seq":1,
    });
    {
        let store = state.lock().unwrap();
        // A known already-produced bounded document source, not a claimed
        // live DSH Agent. Only owned fixture rows and source bytes are used.
        store.conn().execute(
            "UPDATE tickets SET kind='edit_file',relative_path='docs/derived.txt' WHERE id='ticket'",
            [],
        ).unwrap();
        store
            .conn()
            .execute(
                "UPDATE grants SET operations='[\"read\",\"write\"]' WHERE id='grant'",
                [],
            )
            .unwrap();
        store.conn().execute(
            "INSERT INTO grants(id,project_id,node_id,worker_id,installation_id,operations,version,digest,created_at)
             VALUES('parent-grant','project','node','worker','installation','[\"read\"]',1,'parent-digest','2026-01-01T00:00:00Z')",
            [],
        ).unwrap();
        store.conn().execute(
            "INSERT INTO tickets(id,project_id,objective,kind,relative_path,status,grant_id,grant_digest,node_id,installation_id,worker_id,attempt,cancel_requested,created_at,updated_at)
             VALUES('parent-ticket','project','Read the bounded parent source','read_summary','docs/source.txt','succeeded','parent-grant','parent-digest','node','installation','worker',1,0,'2026-01-01T00:00:00Z','2026-01-01T00:00:00Z')",
            [],
        ).unwrap();
        let at = crate::now();
        store.conn().execute(
            "INSERT INTO artifacts(id,ticket_id,assignment_id,origin_node_id,name,media_type,size_bytes,sha256,storage_name,location,lineage,created_at)
             VALUES(?1,'parent-ticket','parent-assignment','node','bounded-source.txt','text/plain',?2,?3,?4,?5,'[]',?6)",
            params![artifact_id,artifact_bytes.len() as i64,artifact_digest,format!("{artifact_id}.artifact"),format!("loom://artifact/{artifact_id}"),at],
        ).unwrap();
        std::fs::create_dir_all(store.root.join("artifacts")).unwrap();
        std::fs::write(
            store
                .root
                .join("artifacts")
                .join(format!("{artifact_id}.artifact")),
            artifact_bytes,
        )
        .unwrap();
        let definition = json!({
            "schema":crate::pipeline::SCHEMA,"version":1,"pipeline_id":pipeline_id,
            "project_id":"project","name":"Bounded normalized receipt fixture",
            "read":{"stage_id":"read","kind":"read_summary","grant_id":"parent-grant","relative_path":"docs/source.txt"},
            "edit":{"stage_id":"edit","kind":"edit_file","grant_id":"grant","relative_path":"docs/derived.txt","depends_on":["read"],"transform":"trim"},
        });
        store.conn().execute(
            "INSERT INTO document_pipeline_runs(id,project_id,name,definition_json,definition_digest,created_at,updated_at)
             VALUES(?1,'project','Bounded normalized receipt fixture',?2,?3,?4,?4)",
            params![pipeline_id,definition.to_string(),crate::store::hash(&definition.to_string()),at],
        ).unwrap();
        for (stage, ticket, grant, checkpoint) in [
            ("read", "parent-ticket", "parent-grant", "succeeded"),
            ("edit", "ticket", "grant", "pending"),
        ] {
            store.conn().execute(
                "INSERT INTO document_pipeline_stages(pipeline_id,stage_id,ticket_id,raw_grant_id,checkpoint_state,created_at,updated_at) VALUES(?1,?2,?3,?4,?5,?6,?6)",
                params![pipeline_id,stage,ticket,grant,checkpoint,at],
            ).unwrap();
        }
        store.conn().execute(
            "INSERT INTO messages(id,ticket_id,sender,recipient,kind,content,session_ref,visibility,created_at,request_id)
             VALUES('parent-public-session','parent-ticket','worker','concierge','session_link','Known bounded parent Session',?1,'summary',?2,'parent-session-request')",
            params![parent_session.to_string(),at],
        ).unwrap();
    }
    let mut event = event_body();
    event["request_id"] = json!("normalized-replay");
    event["activity"] = json!("One source-derived process link");
    event["kind"] = json!("session_link");
    event["session_ref"] = json!({
        "harness":"caller-supplied-presentation", "protocol":"dsh-session-log",
        "host_api":"bounded-fixture-child", "session_id":session_id, "observed_seq":1,
        "delegated_from":{
            "type":"artifact_ref", "artifact_id":artifact_id, "ticket_id":"parent-ticket",
            "origin_node_id":"node", "sha256":artifact_digest,
            "location":format!("loom://artifact/{artifact_id}"), "parents":[],
            "session":parent_session, "source_verified":false,
        },
    });
    let app = router(state.clone());
    let (status, first) = event_request(&app, &event).await;
    assert_eq!(status, StatusCode::OK, "{first}");
    assert_eq!(first["accepted"], true);
    assert!(first.get("stored_session_ref").is_none());
    let child_id = first["message_id"].as_str().unwrap().to_owned();
    let (message, receipt) = {
        let store = state.lock().unwrap();
        let message = store
            .query("SELECT * FROM messages WHERE id=?1", [child_id.as_str()])
            .unwrap()
            .remove(0);
        let session: Value =
            serde_json::from_str(message["session_ref"].as_str().unwrap()).unwrap();
        let relation = &session["delegated_from"];
        assert_eq!(session["harness"], "dsh");
        assert_eq!(relation["source_verified"], true);
        assert_eq!(
            relation["validated_by"],
            "current_assignment_and_pipeline_relation"
        );
        let receipt = &store
            .query(
                "SELECT * FROM requests WHERE route='events' AND request_id='normalized-replay'",
                [],
            )
            .unwrap()[0];
        let persisted: Value = serde_json::from_str(receipt["response"].as_str().unwrap()).unwrap();
        assert_eq!(persisted["stored_session_ref"], session);
        (message, receipt.clone())
    };
    // The immutable capture no longer needs a second lookup of the parent
    // Session row. This fixture deletion does not delete the already accepted
    // child event and is not a simulated provider/session acknowledgement.
    state
        .lock()
        .unwrap()
        .conn()
        .execute(
            "DELETE FROM messages WHERE ticket_id='parent-ticket' AND kind='session_link'",
            [],
        )
        .unwrap();
    let (status, replay) = event_request(&app, &event).await;
    assert_eq!(status, StatusCode::OK, "{replay}");
    assert_eq!(replay["duplicate"], true);
    assert_eq!(replay["message_id"], child_id);
    assert!(replay.get("stored_session_ref").is_none());
    {
        let store = state.lock().unwrap();
        assert_eq!(event_fixture_counts(&store, "normalized-replay"), (1, 1));
        assert_eq!(
            store
                .query("SELECT * FROM messages WHERE id=?1", [child_id.as_str()])
                .unwrap()
                .remove(0),
            message
        );
        assert_eq!(receipt, store.query("SELECT * FROM requests WHERE route='events' AND request_id='normalized-replay'", []).unwrap()[0]);
        assert_eq!(
            store.query("SELECT COUNT(*) AS n FROM grants", []).unwrap()[0]["n"],
            2
        );
        assert_eq!(
            store
                .query("SELECT COUNT(*) AS n FROM reports", [])
                .unwrap()[0]["n"],
            0
        );
        assert_eq!(
            store
                .query("SELECT COUNT(*) AS n FROM effects", [])
                .unwrap()[0]["n"],
            0
        );
        assert_eq!(
            store
                .query("SELECT COUNT(*) AS n FROM artifacts", [])
                .unwrap()[0]["n"],
            1
        );
    }
}

#[tokio::test]
async fn event_receipt_integrity_and_transaction_rollback_are_not_fake_duplicates() {
    let directory = tempfile::tempdir().unwrap();
    let state = event_test_state(directory.path());
    let app = router(state.clone());
    assert_eq!(event_request(&app, &event_body()).await.0, StatusCode::OK);
    let original = state
        .lock()
        .unwrap()
        .query("SELECT * FROM requests WHERE route='events'", [])
        .unwrap();
    // Even otherwise identical text/session metadata does not allow this
    // receipt to point at a message carrying a different request identity.
    let mut sibling = event_body();
    sibling["request_id"] = json!("sibling-event-request");
    assert_eq!(event_request(&app, &sibling).await.0, StatusCode::OK);
    let sibling_message = state
        .lock()
        .unwrap()
        .query(
            "SELECT * FROM messages WHERE request_id='sibling-event-request'",
            [],
        )
        .unwrap()[0]
        .clone();
    {
        let store = state.lock().unwrap();
        let mut wrong_pointer: Value =
            serde_json::from_str(original[0]["response"].as_str().unwrap()).unwrap();
        wrong_pointer["message_id"] = json!(sibling_message["id"]);
        store.conn().execute(
            "UPDATE requests SET response=?1 WHERE route='events' AND request_id='event-request'",
            [wrong_pointer.to_string()],
        ).unwrap();
    }
    let (status, wrong_link) = event_request(&app, &event_body()).await;
    assert_eq!(status, StatusCode::INTERNAL_SERVER_ERROR, "{wrong_link}");
    assert_eq!(wrong_link["error"]["code"], "receipt_corrupt");
    assert_eq!(
        event_fixture_counts(&state.lock().unwrap(), "event-request"),
        (1, 1)
    );
    assert_eq!(
        event_fixture_counts(&state.lock().unwrap(), "sibling-event-request"),
        (1, 1)
    );
    state.lock().unwrap().conn().execute(
        "UPDATE requests SET response='not JSON' WHERE route='events' AND request_id='event-request'",
        [],
    ).unwrap();
    let (status, corrupt) = event_request(&app, &event_body()).await;
    assert_eq!(status, StatusCode::INTERNAL_SERVER_ERROR, "{corrupt}");
    assert_eq!(corrupt["error"]["code"], "receipt_corrupt");
    assert_eq!(
        event_fixture_counts(&state.lock().unwrap(), "event-request"),
        (1, 1)
    );

    state
        .lock()
        .unwrap()
        .conn()
        .execute(
            "UPDATE requests SET response=?1 WHERE route='events' AND request_id='event-request'",
            [original[0]["response"].as_str().unwrap()],
        )
        .unwrap();
    state
        .lock()
        .unwrap()
        .conn()
        .execute("DELETE FROM messages WHERE request_id='event-request'", [])
        .unwrap();
    let (status, missing) = event_request(&app, &event_body()).await;
    assert_eq!(status, StatusCode::INTERNAL_SERVER_ERROR, "{missing}");
    assert_eq!(missing["error"]["code"], "receipt_corrupt");
    assert_eq!(
        event_fixture_counts(&state.lock().unwrap(), "event-request"),
        (0, 1)
    );

    // A controlled receipt write failure must roll back its just-created message.
    let mut fresh = event_body();
    fresh["request_id"] = json!("atomic-first-call");
    state
        .lock()
        .unwrap()
        .conn()
        .execute_batch(
            "CREATE TEMP TRIGGER deny_event_receipt BEFORE INSERT ON requests
         WHEN NEW.route='events' BEGIN SELECT RAISE(ABORT,'fixture denies event receipt'); END;",
        )
        .unwrap();
    let (status, failed) = event_request(&app, &fresh).await;
    assert_eq!(status, StatusCode::INTERNAL_SERVER_ERROR, "{failed}");
    assert_eq!(failed["error"]["code"], "storage_error");
    assert_eq!(
        event_fixture_counts(&state.lock().unwrap(), "atomic-first-call"),
        (0, 0)
    );
    state
        .lock()
        .unwrap()
        .conn()
        .execute("DROP TRIGGER deny_event_receipt", [])
        .unwrap();
    assert_eq!(event_request(&app, &fresh).await.0, StatusCode::OK);
    assert_eq!(
        event_fixture_counts(&state.lock().unwrap(), "atomic-first-call"),
        (1, 1)
    );
}

async fn patch_json(app: &Router, uri: String, token: &str, body: Value) -> Response {
    app.clone()
        .oneshot(
            axum::extract::Request::builder()
                .method("PATCH")
                .uri(uri)
                .header(header::AUTHORIZATION, format!("Bearer {token}"))
                .header(header::CONTENT_TYPE, "application/json")
                .body(Body::from(body.to_string()))
                .unwrap(),
        )
        .await
        .unwrap()
}

#[tokio::test]
async fn user_scope_edit_preserves_project_relation_but_scope_change_is_explicit() {
    const TOKEN: &str = "memory-scope-tests-token";
    let directory = tempfile::tempdir().unwrap();
    let store = crate::store::Store::open(directory.path()).unwrap();
    store
        .set_setting("client_token_hash", &crate::store::hash(TOKEN))
        .unwrap();
    store.conn().execute_batch("INSERT INTO projects(id,name,root,mode,version,created_at,inventory) VALUES('original','Original project','/owned/original','read_only',1,'2026-01-01T00:00:00Z','{}'),('alternative','Alternative project','/owned/alternative','read_only',1,'2026-01-01T00:00:00Z','{}')").unwrap();
    let state = Arc::new(State {
        store: Arc::new(Mutex::new(store)),
        bootstrap_token: TOKEN.into(),
        bootstrap_token_written: false,
        web_dir: None,
        work_changed: Arc::new(tokio::sync::Notify::new()),
    });
    let app = router(state.clone());
    let created = post_json(
        &app,
        "/api/v1/memories".into(),
        TOKEN,
        json!({
            "scope":"user","project_id":"original","content":"Keep the user's project relation"
        }),
    )
    .await;
    assert_eq!(created.status(), StatusCode::OK);
    let memory: Value = serde_json::from_slice(
        &axum::body::to_bytes(created.into_body(), 4096)
            .await
            .unwrap(),
    )
    .unwrap();
    let memory_id = memory["id"].as_str().unwrap().to_owned();
    let edited = patch_json(
        &app,
        format!("/api/v1/memories/{memory_id}"),
        TOKEN,
        json!({
            "scope":"user","project_id":"original","content":"Keep the user's project relation"
        }),
    )
    .await;
    assert_eq!(edited.status(), StatusCode::OK);
    let edited_row = state
        .lock()
        .unwrap()
        .get("memories", &memory_id)
        .unwrap()
        .unwrap();
    assert_eq!(edited_row["scope"], "user");
    assert_eq!(edited_row["project_id"], "original");
    assert_eq!(edited_row["version"], 2);

    let migrated = patch_json(&app, format!("/api/v1/memories/{memory_id}"), TOKEN, json!({
        "scope":"project","project_id":"alternative","content":"Keep the user's project relation"
    })).await;
    assert_eq!(migrated.status(), StatusCode::OK);
    let migrated_row = state
        .lock()
        .unwrap()
        .get("memories", &memory_id)
        .unwrap()
        .unwrap();
    assert_eq!(migrated_row["scope"], "project");
    assert_eq!(migrated_row["project_id"], "alternative");
    assert_eq!(migrated_row["version"], 3);

    let before = migrated_row.clone();
    let audits_before = state.lock().unwrap().audits(None).unwrap();
    let nonexistent = patch_json(&app, format!("/api/v1/memories/{memory_id}"), TOKEN, json!({
        "scope":"project","project_id":"not-a-real-project","content":"Keep the user's project relation"
    })).await;
    assert_eq!(nonexistent.status(), StatusCode::NOT_FOUND);
    let store = state.lock().unwrap();
    assert_eq!(store.get("memories", &memory_id).unwrap().unwrap(), before);
    assert_eq!(store.audits(None).unwrap(), audits_before);
    assert_eq!(
        store
            .audits(None)
            .unwrap()
            .iter()
            .filter(|entry| entry["action"] == "memory.explicit_updated")
            .count(),
        2
    );
    assert!(store.list("grants").unwrap().is_empty());
}

#[tokio::test]
async fn explicit_memory_creation_and_audit_fail_together() {
    const TOKEN: &str = "memory-create-audit-atomicity-test-token";
    const PROJECT: &str = "known-memory-project";
    let directory = tempfile::tempdir().unwrap();
    let store = crate::store::Store::open(directory.path()).unwrap();
    store
        .set_setting("client_token_hash", &crate::store::hash(TOKEN))
        .unwrap();
    let root = directory.path().join(PROJECT);
    std::fs::create_dir(&root).unwrap();
    store
        .conn()
        .execute(
            "INSERT INTO projects(id,name,root,mode,version,created_at,inventory) VALUES(?1,'Memory audit fixture',?2,'read_only',1,?3,'{}')",
            params![PROJECT, root.to_string_lossy(), crate::now()],
        )
        .unwrap();
    let project_before = store.get("projects", PROJECT).unwrap().unwrap();
    let state = Arc::new(State {
        store: Arc::new(Mutex::new(store)),
        bootstrap_token: TOKEN.into(),
        bootstrap_token_written: false,
        web_dir: None,
        work_changed: Arc::new(tokio::sync::Notify::new()),
    });
    let app = router(state.clone());

    state
        .lock()
        .unwrap()
        .conn()
        .execute_batch(
            "CREATE TRIGGER reject_memory_saved_audit BEFORE INSERT ON audits WHEN NEW.action='memory.explicit_saved' BEGIN SELECT RAISE(ABORT,'owned_audit_write_failure'); END;",
        )
        .unwrap();

    let response = post_json(
        &app,
        "/api/v1/memories".into(),
        TOKEN,
        json!({
            "scope":"project",
            "project_id":PROJECT,
            "content":"Created only with audit",
            "source_ticket_id":null
        }),
    )
    .await;
    let status = response.status();
    let response_body: Value = serde_json::from_slice(
        &axum::body::to_bytes(response.into_body(), 4096)
            .await
            .unwrap(),
    )
    .unwrap();
    assert_eq!(
        status,
        StatusCode::BAD_REQUEST,
        "the existing error mapping is preserved: {response_body}"
    );
    assert_eq!(
        response_body["error"]["message"], "owned_audit_write_failure",
        "an otherwise valid write must fail specifically because its audit was rejected"
    );

    let store = state.lock().unwrap();
    let memories = store.list("memories").unwrap();
    let saved_audits = store
        .audits(None)
        .unwrap()
        .iter()
        .filter(|entry| entry["action"] == "memory.explicit_saved")
        .count();
    let projects = store.list("projects").unwrap();
    let grants = store.list("grants").unwrap();
    assert!(
        store.list("memories").unwrap().is_empty(),
        "memory creation and its audit were not atomic: memories rows={}, saved audits={}, projects rows={}, grants rows={}; rows present with no audit: {:?}",
        memories.len(),
        saved_audits,
        projects.len(),
        grants.len(),
        memories
    );
    assert_eq!(saved_audits, 0);
    assert_eq!(projects.len(), 1);
    assert_eq!(
        store.get("projects", PROJECT).unwrap().unwrap(),
        project_before
    );
    assert!(grants.is_empty());
    drop(store);
}

fn structured_memory_state() -> (tempfile::TempDir, Arc<State>, &'static str, Router) {
    const TOKEN: &str = "structured-memory-tests-token-123456";
    let directory = tempfile::tempdir().unwrap();
    let store = crate::store::Store::open(directory.path()).unwrap();
    store
        .set_setting("client_token_hash", &crate::store::hash(TOKEN))
        .unwrap();
    store
        .conn()
        .execute_batch(
            "INSERT INTO projects(id,name,root,mode,version,created_at,inventory) VALUES('alpha','Alpha project','/owned/alpha','read_only',1,'2026-01-01T00:00:00Z','{}'),('bravo','Bravo project','/owned/bravo','read_only',1,'2026-01-01T00:00:00Z','{}');",
        )
        .unwrap();
    let state = Arc::new(State {
        store: Arc::new(Mutex::new(store)),
        bootstrap_token: TOKEN.into(),
        bootstrap_token_written: false,
        web_dir: None,
        work_changed: Arc::new(tokio::sync::Notify::new()),
    });
    let app = router(state.clone());
    (directory, state, TOKEN, app)
}

async fn memory_response_json(response: Response) -> (StatusCode, Value) {
    let status = response.status();
    let bytes = axum::body::to_bytes(response.into_body(), 64 * 1024)
        .await
        .unwrap();
    let value = if bytes.is_empty() {
        Value::Null
    } else {
        serde_json::from_slice(&bytes).unwrap_or(Value::Null)
    };
    (status, value)
}

#[tokio::test]
async fn structured_memories_support_category_title_tags_enabled_and_toggle() {
    let (_directory, _state, token, app) = structured_memory_state();
    // Create with every structured field set.
    let created = post_json(
        &app,
        "/api/v1/memories".into(),
        token,
        json!({
            "scope":"project","project_id":"alpha",
            "content":"报告默认用中文，先给结论",
            "category":"workflow","title":"报告格式",
            "tags":[" 报告 ","中文","报告"],
            "enabled":true
        }),
    )
    .await;
    let (status, memory) = memory_response_json(created).await;
    assert_eq!(status, StatusCode::OK, "{memory}");
    assert_eq!(memory["category"], "workflow");
    assert_eq!(memory["title"], "报告格式");
    assert_eq!(memory["tags"], json!(["报告", "中文"]));
    assert_eq!(memory["enabled"], true);
    assert_eq!(memory["scope"], "project");
    assert_eq!(memory["project_id"], "alpha");
    assert_eq!(memory["version"], 1);
    assert!(memory.get("tags_json").is_none());
    let memory_id = memory["id"].as_str().unwrap().to_owned();

    // Defaults on create.
    let created_default = post_json(
        &app,
        "/api/v1/memories".into(),
        token,
        json!({"scope":"user","content":"用户偏好简洁回答"}),
    )
    .await;
    let (status, default_memory) = memory_response_json(created_default).await;
    assert_eq!(status, StatusCode::OK, "{default_memory}");
    assert_eq!(default_memory["category"], "preference");
    assert_eq!(default_memory["title"], "");
    assert_eq!(default_memory["tags"], json!([]));
    assert_eq!(default_memory["enabled"], true);
    assert_eq!(default_memory["last_used_at"], Value::Null);

    // Invalid values are rejected without changing state.
    for bad in [
        json!({"scope":"user","content":"x","category":"unknown"}),
        json!({"scope":"user","content":"x","category":7}),
        json!({"scope":"user","content":"x","title":5}),
        json!({"scope":"user","content":"x","title":"bad\u{0007}title"}),
        json!({"scope":"user","content":"x","title":"t".repeat(161)}),
        json!({"scope":"user","content":"x","tags":"not-array"}),
        json!({"scope":"user","content":"x","tags":[1]}),
        json!({"scope":"user","content":"x","tags":[""]}),
        json!({"scope":"user","content":"x","tags":["  "]}),
        json!({"scope":"user","content":"x","tags":["a\u{0001}"]}),
        json!({"scope":"user","content":"x","tags":["x".repeat(49)]}),
        json!({"scope":"user","content":"x","tags":["a","b","c","d","e","f","g","h","i","j","k","l","m"]}),
        json!({"scope":"user","content":"x","enabled":"yes"}),
    ] {
        let response = post_json(&app, "/api/v1/memories".into(), token, bad.clone()).await;
        let (status, body) = memory_response_json(response).await;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{bad} => {body}");
    }

    // Toggle enabled on PATCH without content; other fields are preserved.
    let toggled = patch_json(
        &app,
        format!("/api/v1/memories/{memory_id}"),
        token,
        json!({"enabled":false}),
    )
    .await;
    let (status, toggled_body) = memory_response_json(toggled).await;
    assert_eq!(status, StatusCode::OK, "{toggled_body}");
    assert_eq!(toggled_body["memory"]["enabled"], false);
    assert_eq!(toggled_body["memory"]["version"], 2);
    assert_eq!(
        toggled_body["memory"]["content"],
        "报告默认用中文，先给结论"
    );
    assert_eq!(toggled_body["memory"]["category"], "workflow");
    assert_eq!(toggled_body["memory"]["title"], "报告格式");
    assert_eq!(toggled_body["memory"]["tags"], json!(["报告", "中文"]));
    assert_eq!(toggled_body["memory"]["scope"], "project");
    assert_eq!(toggled_body["memory"]["project_id"], "alpha");

    // PATCH with content only preserves category/title/tags/enabled.
    let content_only = patch_json(
        &app,
        format!("/api/v1/memories/{memory_id}"),
        token,
        json!({"content":"报告默认用中文，先给结论，再给证据"}),
    )
    .await;
    let (status, content_body) = memory_response_json(content_only).await;
    assert_eq!(status, StatusCode::OK, "{content_body}");
    assert_eq!(content_body["memory"]["category"], "workflow");
    assert_eq!(content_body["memory"]["title"], "报告格式");
    assert_eq!(content_body["memory"]["tags"], json!(["报告", "中文"]));
    assert_eq!(content_body["memory"]["enabled"], false);
    assert_eq!(content_body["memory"]["version"], 3);

    // PATCH with empty body is rejected; invalid content is rejected.
    let empty_patch = patch_json(
        &app,
        format!("/api/v1/memories/{memory_id}"),
        token,
        json!({}),
    )
    .await;
    let (status, empty_body) = memory_response_json(empty_patch).await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{empty_body}");
    let blank_content = patch_json(
        &app,
        format!("/api/v1/memories/{memory_id}"),
        token,
        json!({"content":"   "}),
    )
    .await;
    let (status, blank_body) = memory_response_json(blank_content).await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{blank_body}");
    let invalid_category = patch_json(
        &app,
        format!("/api/v1/memories/{memory_id}"),
        token,
        json!({"category":"other"}),
    )
    .await;
    let (status, invalid_body) = memory_response_json(invalid_category).await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{invalid_body}");

    // GET lists enriched memories.
    let listed = app
        .clone()
        .oneshot(
            axum::extract::Request::builder()
                .method("GET")
                .uri("/api/v1/memories")
                .header(axum::http::header::AUTHORIZATION, format!("Bearer {token}"))
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    let (status, list) = memory_response_json(listed).await;
    assert_eq!(status, StatusCode::OK, "{list}");
    let items = list["memories"].as_array().unwrap();
    assert_eq!(items.len(), 2);
    let enriched = items.iter().find(|item| item["id"] == memory_id).unwrap();
    assert_eq!(enriched["enabled"], false);
    assert_eq!(enriched["tags"], json!(["报告", "中文"]));
    assert_eq!(enriched["category"], "workflow");
    assert!(items
        .iter()
        .all(|item| item["tags"].is_array() && item["enabled"].is_boolean()));

    // Deleting a memory that is referenced by an accepted suggestion still works.
    let state = _state.clone();
    {
        let store = state.lock().unwrap();
        store
            .conn()
            .execute(
                "INSERT INTO conversations(id,title,default_project_id,status,created_at,updated_at) VALUES('conv','C','alpha','active','2026-01-01T00:00:00Z','2026-01-01T00:00:00Z')",
                [],
            )
            .unwrap();
        store
            .conn()
            .execute(
                "INSERT INTO conversation_turns(id,conversation_id,sequence,role,kind,content,metadata_json,created_at) VALUES('turn','conv',1,'user','message','记住','{}','2026-01-01T00:00:00Z')",
                [],
            )
            .unwrap();
        store
            .conn()
            .execute(
                "INSERT INTO memory_suggestions(id,conversation_id,turn_id,scope,project_id,category,title,content,tags_json,reason,status,memory_id,created_at,updated_at) VALUES('suggestion-linked','conv','turn','project','alpha','workflow','报告格式','报告默认用中文','[]','用户要求','accepted',?1,'2026-01-01T00:00:00Z','2026-01-01T00:00:00Z')",
                [&memory_id],
            )
            .unwrap();
    }

    let deleted = app
        .clone()
        .oneshot(
            axum::extract::Request::builder()
                .method("DELETE")
                .uri(format!("/api/v1/memories/{memory_id}"))
                .header(axum::http::header::AUTHORIZATION, format!("Bearer {token}"))
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    let (status, deleted_body) = memory_response_json(deleted).await;
    assert_eq!(status, StatusCode::OK, "{deleted_body}");
    assert_eq!(deleted_body["deleted"], true);
    let store = state.lock().unwrap();
    assert!(store.get("memories", &memory_id).unwrap().is_none());
    let suggestion = store
        .query(
            "SELECT * FROM memory_suggestions WHERE id='suggestion-linked'",
            [],
        )
        .unwrap()
        .remove(0);
    assert_eq!(suggestion["memory_id"], Value::Null);
    assert_eq!(suggestion["status"], "accepted");
    assert!(store.verify_audit().unwrap());
}

#[tokio::test]
async fn memory_suggestion_accept_dismiss_and_conflict_rules_are_atomic() {
    let (_directory, state, token, app) = structured_memory_state();
    {
        let store = state.lock().unwrap();
        let at = "2026-01-01T00:00:00Z";
        store
            .conn()
            .execute(
                "INSERT INTO conversations(id,title,default_project_id,status,created_at,updated_at) VALUES('conv','Conversation','alpha','active',?1,?1)",
                [at],
            )
            .unwrap();
        store
            .conn()
            .execute(
                "INSERT INTO conversation_turns(id,conversation_id,sequence,role,kind,content,metadata_json,created_at) VALUES('turn-1','conv',1,'user','message','记住：报告默认用中文','{}',?1),('turn-2','conv',2,'concierge','message','好的，我起草了一条记忆建议','{}',?1)",
                [at],
            )
            .unwrap();
        for (suggestion, scope, project, content) in [
            ("s-user", "user", None::<&str>, "报告默认用中文，先给结论"),
            ("s-project", "project", Some("alpha"), "这个项目统一用 pnpm"),
            ("s-dismiss", "user", None, "以后只回复要点"),
        ] {
            store
                .conn()
                .execute(
                    "INSERT INTO memory_suggestions(id,conversation_id,turn_id,scope,project_id,category,title,content,tags_json,reason,status,memory_id,created_at,updated_at) VALUES(?1,'conv','turn-2',?2,?3,'preference','标题',?4,'[\"偏好\"]','用户明确要求','pending',NULL,?5,?5)",
                    params![suggestion, scope, project, content, at],
                )
                .unwrap();
        }
    }

    // GET filters by status and conversation.
    let listed = app
        .clone()
        .oneshot(
            axum::extract::Request::builder()
                .method("GET")
                .uri("/api/v1/memory-suggestions?status=pending&conversation_id=conv")
                .header(axum::http::header::AUTHORIZATION, format!("Bearer {token}"))
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    let (status, list) = memory_response_json(listed).await;
    assert_eq!(status, StatusCode::OK, "{list}");
    let suggestions = list["suggestions"].as_array().unwrap();
    assert_eq!(suggestions.len(), 3);
    assert!(suggestions.iter().all(|item| item["status"] == "pending"));
    assert!(suggestions.iter().all(|item| item["tags"].is_array()));
    let invalid_filter = app
        .clone()
        .oneshot(
            axum::extract::Request::builder()
                .method("GET")
                .uri("/api/v1/memory-suggestions?status=bogus")
                .header(axum::http::header::AUTHORIZATION, format!("Bearer {token}"))
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(invalid_filter.status(), StatusCode::BAD_REQUEST);

    // Accept one-click (no overrides).
    let accepted = post_json(
        &app,
        "/api/v1/memory-suggestions/s-user/accept".into(),
        token,
        json!({}),
    )
    .await;
    let (status, accepted_body) = memory_response_json(accepted).await;
    assert_eq!(status, StatusCode::OK, "{accepted_body}");
    assert_eq!(accepted_body["accepted"], true);
    assert_eq!(accepted_body["grant_created"], false);
    assert_eq!(
        accepted_body["memory"]["content"],
        "报告默认用中文，先给结论"
    );
    assert_eq!(accepted_body["memory"]["scope"], "user");
    assert_eq!(accepted_body["memory"]["category"], "preference");
    assert_eq!(accepted_body["memory"]["enabled"], true);
    assert_eq!(accepted_body["memory"]["version"], 1);
    assert_eq!(accepted_body["suggestion"]["status"], "accepted");
    assert_eq!(
        accepted_body["suggestion"]["memory_id"],
        accepted_body["memory"]["id"]
    );
    assert!(state.lock().unwrap().list("grants").unwrap().is_empty());

    // Repeated accept is a conflict and creates no extra memory.
    let repeat = post_json(
        &app,
        "/api/v1/memory-suggestions/s-user/accept".into(),
        token,
        json!({}),
    )
    .await;
    let (status, repeat_body) = memory_response_json(repeat).await;
    assert_eq!(status, StatusCode::CONFLICT, "{repeat_body}");
    assert_eq!(repeat_body["error"]["code"], "suggestion_not_pending");
    assert_eq!(state.lock().unwrap().list("memories").unwrap().len(), 1);

    // Accept with edit overrides: title/category/tags/scope conversion.
    let edited = post_json(
        &app,
        "/api/v1/memory-suggestions/s-project/accept".into(),
        token,
        json!({
            "content":"这个项目统一使用 pnpm 安装依赖",
            "title":"包管理器约定",
            "category":"project_rule",
            "scope":"project",
            "project_id":"alpha",
            "tags":["pnpm","约定"]
        }),
    )
    .await;
    let (status, edited_body) = memory_response_json(edited).await;
    assert_eq!(status, StatusCode::OK, "{edited_body}");
    assert_eq!(
        edited_body["memory"]["content"],
        "这个项目统一使用 pnpm 安装依赖"
    );
    assert_eq!(edited_body["memory"]["title"], "包管理器约定");
    assert_eq!(edited_body["memory"]["category"], "project_rule");
    assert_eq!(edited_body["memory"]["scope"], "project");
    assert_eq!(edited_body["memory"]["project_id"], "alpha");
    assert_eq!(edited_body["memory"]["tags"], json!(["pnpm", "约定"]));
    assert_eq!(edited_body["suggestion"]["status"], "accepted");
    assert_eq!(edited_body["suggestion"]["title"], "包管理器约定");
    assert_eq!(edited_body["suggestion"]["category"], "project_rule");

    // A project-scoped suggestion needs an existing registered project.
    {
        let at = "2026-01-01T00:00:00Z";
        let store = state.lock().unwrap();
        store
            .conn()
            .execute(
                "INSERT INTO memory_suggestions(id,conversation_id,turn_id,scope,project_id,category,title,content,tags_json,reason,status,memory_id,created_at,updated_at) VALUES('s-bad-project','conv','turn-2','user',NULL,'preference','','x','[]','','pending',NULL,?1,?1)",
                [at],
            )
            .unwrap();
    }
    let bad_project = post_json(
        &app,
        "/api/v1/memory-suggestions/s-bad-project/accept".into(),
        token,
        json!({"scope":"project","project_id":"not-registered"}),
    )
    .await;
    let (status, bad_body) = memory_response_json(bad_project).await;
    assert_eq!(status, StatusCode::NOT_FOUND, "{bad_body}");
    {
        let store = state.lock().unwrap();
        let still_pending = store
            .query(
                "SELECT status FROM memory_suggestions WHERE id='s-bad-project'",
                [],
            )
            .unwrap()
            .remove(0);
        assert_eq!(still_pending["status"], "pending");
        assert_eq!(
            store.list("memories").unwrap().len(),
            2,
            "failed accept creates no memory"
        );
    }

    // Missing suggestion is 404.
    let missing = post_json(
        &app,
        "/api/v1/memory-suggestions/does-not-exist/accept".into(),
        token,
        json!({}),
    )
    .await;
    assert_eq!(missing.status(), StatusCode::NOT_FOUND);

    // Dismiss marks dismissed and creates no memory.
    let dismissed = post_json(
        &app,
        "/api/v1/memory-suggestions/s-dismiss/dismiss".into(),
        token,
        json!({}),
    )
    .await;
    let (status, dismissed_body) = memory_response_json(dismissed).await;
    assert_eq!(status, StatusCode::OK, "{dismissed_body}");
    assert_eq!(dismissed_body["dismissed"], true);
    assert_eq!(dismissed_body["suggestion"]["status"], "dismissed");
    assert_eq!(dismissed_body["suggestion"]["memory_id"], Value::Null);
    assert_eq!(state.lock().unwrap().list("memories").unwrap().len(), 2);

    // Dismissing twice or accepting a dismissed suggestion is a conflict.
    let dismiss_again = post_json(
        &app,
        "/api/v1/memory-suggestions/s-dismiss/dismiss".into(),
        token,
        json!({}),
    )
    .await;
    assert_eq!(dismiss_again.status(), StatusCode::CONFLICT);
    let accept_dismissed = post_json(
        &app,
        "/api/v1/memory-suggestions/s-dismiss/accept".into(),
        token,
        json!({}),
    )
    .await;
    assert_eq!(accept_dismissed.status(), StatusCode::CONFLICT);

    let store = state.lock().unwrap();
    let audits = store.audits(None).unwrap();
    let accepted_audit = audits
        .iter()
        .find(|entry| entry["action"] == "memory.suggestion_accepted")
        .expect("accept audit");
    assert!(accepted_audit["evidence"]
        .as_str()
        .unwrap()
        .contains("\"authority_changed\":false"));
    assert_eq!(
        audits
            .iter()
            .filter(|entry| entry["action"] == "memory.suggestion_accepted")
            .count(),
        2
    );
    assert_eq!(
        audits
            .iter()
            .filter(|entry| entry["action"] == "memory.suggestion_dismissed")
            .count(),
        1
    );
    assert!(store.verify_audit().unwrap());
}

async fn post_json(app: &Router, uri: String, token: &str, body: Value) -> Response {
    app.clone()
        .oneshot(
            axum::extract::Request::builder()
                .method("POST")
                .uri(uri)
                .header(header::AUTHORIZATION, format!("Bearer {token}"))
                .header(header::CONTENT_TYPE, "application/json")
                .body(Body::from(body.to_string()))
                .unwrap(),
        )
        .await
        .unwrap()
}

fn priority_test_state(online: bool) -> (tempfile::TempDir, Arc<State>, &'static str) {
    const TOKEN: &str = "ticket-priority-test-token-12345";
    let directory = tempfile::tempdir().unwrap();
    let root = directory.path().join("project");
    std::fs::create_dir(&root).unwrap();
    let store = crate::store::Store::open(directory.path().join("db")).unwrap();
    store
        .set_setting("client_token_hash", &crate::store::hash(TOKEN))
        .unwrap();
    let now = crate::now();
    store
        .conn()
        .execute(
            "INSERT INTO projects(id,name,root,mode,version,created_at,inventory) VALUES('project','Priority fixture',?1,'read_only',1,?2,'{}')",
            params![root.to_string_lossy(), now],
        )
        .unwrap();
    store
        .conn()
        .execute(
            "INSERT INTO project_bindings(id,project_id,node_id,installation_id,worker_id,root_scope,binding_digest,approved_at) VALUES('binding','project','node','installation','default',?1,'binding-digest',?2)",
            params![root.to_string_lossy(), now],
        )
        .unwrap();
    store
        .conn()
        .execute(
            "INSERT INTO grants(id,project_id,node_id,worker_id,installation_id,operations,version,digest,created_at,project_binding_id) VALUES('grant','project','node','default','installation','[\"read\"]',1,'grant-digest',?1,'binding')",
            [&now],
        )
        .unwrap();
    let heartbeat = if online {
        now.as_str()
    } else {
        "2026-01-01T00:00:00Z"
    };
    store
        .conn()
        .execute(
            "INSERT INTO nodes(id,installation_id,public_key,token_hash,status,capabilities,workers,inventory,registered_at,last_heartbeat) VALUES('node','installation','public','token',?1,?2,?3,?4,?5,?5)",
            params![
                if online { "online" } else { "registered" },
                json!([{"ticket_kind":"read_summary","permission":"read"}]).to_string(),
                json!([{"worker_id":"default","status":"online"}]).to_string(),
                json!({"project_roots":{"project":root}}).to_string(),
                heartbeat,
            ],
        )
        .unwrap();
    let state = Arc::new(State {
        store: Arc::new(Mutex::new(store)),
        bootstrap_token: TOKEN.into(),
        bootstrap_token_written: false,
        web_dir: None,
        work_changed: Arc::new(tokio::sync::Notify::new()),
    });
    (directory, state, TOKEN)
}

fn priority_ticket(priority: Option<Value>) -> Value {
    let mut ticket = json!({
        "project_id":"project", "objective":"ordinary priority fixture",
        "kind":"read_summary", "relative_path":"README.md",
        "grant_id":"grant", "node_id":"node", "worker_id":"default"
    });
    if let Some(priority) = priority {
        ticket["priority"] = priority;
    }
    ticket
}

#[tokio::test]
async fn ordinary_ticket_priority_is_strict_and_persisted_through_real_http() {
    let (_directory, state, token) = priority_test_state(true);
    let app = router(state.clone());
    for invalid in [
        json!(null),
        json!(true),
        json!("80"),
        json!(1.5),
        json!(101),
        json!(-101),
    ] {
        let before = state.lock().unwrap().list("tickets").unwrap().len();
        let response = post_json(
            &app,
            "/api/v1/tickets".into(),
            token,
            priority_ticket(Some(invalid.clone())),
        )
        .await;
        assert_eq!(response.status(), StatusCode::BAD_REQUEST, "{invalid}");
        assert_eq!(state.lock().unwrap().list("tickets").unwrap().len(), before);
    }
    let unauthenticated = app
        .clone()
        .oneshot(
            axum::extract::Request::builder()
                .method("POST")
                .uri("/api/v1/tickets")
                .header(header::CONTENT_TYPE, "application/json")
                .body(Body::from(priority_ticket(Some(json!(80))).to_string()))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(unauthenticated.status(), StatusCode::UNAUTHORIZED);
    for priority in [80, -100, 100, 0] {
        let response = post_json(
            &app,
            "/api/v1/tickets".into(),
            token,
            priority_ticket(Some(json!(priority))),
        )
        .await;
        let (status, body) = memory_response_json(response).await;
        assert_eq!(status, StatusCode::OK, "{priority}: {body}");
        assert_eq!(body["priority"], priority);
        assert_eq!(
            state
                .lock()
                .unwrap()
                .detail(body["id"].as_str().unwrap())
                .unwrap()["priority"],
            priority
        );
    }
    let response = post_json(&app, "/api/v1/tickets".into(), token, priority_ticket(None)).await;
    let (status, body) = memory_response_json(response).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["priority"], 0);
    assert_eq!(
        state.lock().unwrap().list("grants").unwrap()[0]["operations"],
        json!(["read"])
    );
    assert_eq!(state.lock().unwrap().list("tickets").unwrap().len(), 5);
}

#[tokio::test]
async fn source_ticket_rejects_any_priority_without_touching_frozen_provenance() {
    let (_directory, state, token) = priority_test_state(true);
    let app = router(state.clone());
    let source = crate::source_events::register(
        &mut state.lock().unwrap(),
        serde_json::from_value(json!({"source_key":"priority-source"})).unwrap(),
    )
    .unwrap();
    let source_id = source["source"]["id"].as_str().unwrap();
    for (index, priority) in [json!(80), json!(0), json!(-100)].into_iter().enumerate() {
        let event_id = format!("source-priority-{index}");
        let event = crate::source_events::ingest(
            &mut state.lock().unwrap(),
            serde_json::from_value(json!({"source_id":source_id,"thread_id":"read","event_id":event_id,"content":"Source prompt cannot tune scheduling"})).unwrap(),
        )
        .unwrap();
        let response = post_json(
            &app,
            "/api/v1/tickets".into(),
            token,
            json!({
                "project_id":"project", "objective":"Source prompt cannot tune scheduling",
                "kind":"read_summary", "relative_path":"README.md", "grant_id":"grant",
                "node_id":"node", "worker_id":"default", "source_event_id":event["id"],
                "priority":priority
            }),
        )
        .await;
        let (status, body) = memory_response_json(response).await;
        assert_eq!(status, StatusCode::FORBIDDEN, "{priority}: {body}");
        assert_eq!(body["error"]["code"], "source_task_scope");
        let event = crate::source_events::lookup_client_event(
            &state.lock().unwrap(),
            event["id"].as_str().unwrap(),
        )
        .unwrap();
        assert_eq!(event["task_ticket_id"], Value::Null);
        assert_eq!(event["task_spec"], Value::Null);
    }
    assert_eq!(state.lock().unwrap().list("tickets").unwrap().len(), 0);
}

#[tokio::test]
async fn waiting_approval_retains_signed_priority_until_explicit_approval() {
    let (_directory, state, token) = priority_test_state(false);
    let app = router(state.clone());
    let response = post_json(
        &app,
        "/api/v1/tickets".into(),
        token,
        priority_ticket(Some(json!(-70))),
    )
    .await;
    let (status, body) = memory_response_json(response).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["status"], "waiting_approval");
    assert_eq!(body["priority"], -70);
    let ticket_id = body["id"].as_str().unwrap().to_owned();
    let stored = state.lock().unwrap().detail(&ticket_id).unwrap();
    assert_eq!(stored["priority"], -70);
    assert!(stored["assignments"].as_array().unwrap().is_empty());
    let waiting = state.lock().unwrap().audits(Some(&ticket_id)).unwrap();
    let evidence: Value = serde_json::from_str(waiting[0]["evidence"].as_str().unwrap()).unwrap();
    assert_eq!(evidence["evidence"]["priority"], -70);
    let grant_before = state
        .lock()
        .unwrap()
        .get("grants", "grant")
        .unwrap()
        .unwrap();
    let approved = post_json(
        &app,
        format!("/api/v1/tickets/{ticket_id}/approval"),
        token,
        json!({"decision":"approve","approval_id":"priority-approval","reason":"Explicitly authorize this already saved Ticket"}),
    )
    .await;
    let (status, approved) = memory_response_json(approved).await;
    assert_eq!(status, StatusCode::OK, "{approved}");
    assert_eq!(approved["priority"], -70);
    assert_eq!(approved["assignments"].as_array().unwrap().len(), 1);
    assert_eq!(
        state
            .lock()
            .unwrap()
            .get("grants", "grant")
            .unwrap()
            .unwrap(),
        grant_before
    );
}

#[tokio::test]
async fn public_retry_refuses_waiting_ticket_but_exact_approval_issues_first_attempt() {
    const TOKEN: &str = "test-client-token-123456789012345";
    let directory = tempfile::tempdir().unwrap();
    let store = crate::store::Store::open(directory.path()).unwrap();
    store
        .set_setting("client_token_hash", &crate::store::hash(TOKEN))
        .unwrap();
    store.conn().execute_batch("INSERT INTO projects(id,name,root,mode,version,created_at,inventory) VALUES('project','Approval fixture','/owned/approval-fixture','read_write',1,'2026-01-01T00:00:00Z','{\"revision\":\"approval-revision\"}'); INSERT INTO project_bindings(id,project_id,node_id,installation_id,worker_id,root_scope,binding_digest,approved_at) VALUES('binding','project','node','installation','worker','/owned/approval-fixture','binding-digest','2026-01-01T00:00:00Z'); INSERT INTO grants(id,project_id,node_id,worker_id,installation_id,operations,version,digest,created_at,project_binding_id) VALUES('grant','project','node','worker','installation','[\"read\"]',1,'grant-digest','2026-01-01T00:00:00Z','binding'); INSERT INTO tickets(id,project_id,objective,kind,relative_path,content,status,grant_id,grant_digest,node_id,installation_id,worker_id,attempt,cancel_requested,created_at,updated_at) VALUES('ticket','project','Waiting for explicit approval','read_summary','README.md','Original request','waiting_approval','grant','grant-digest','node','installation','worker',0,0,'2026-01-01T00:01:00Z','2026-01-01T00:01:00Z');").unwrap();
    let state = Arc::new(State {
        store: Arc::new(Mutex::new(store)),
        bootstrap_token: TOKEN.into(),
        bootstrap_token_written: false,
        web_dir: None,
        work_changed: Arc::new(tokio::sync::Notify::new()),
    });
    let app = router(state.clone());
    let original = state.lock().unwrap().detail("ticket").unwrap();
    let grants = state.lock().unwrap().list("grants").unwrap();
    let bindings = state
        .lock()
        .unwrap()
        .query("SELECT * FROM project_bindings", [])
        .unwrap();

    let direct = post_json(
        &app,
        "/api/v1/tickets/ticket/retry".into(),
        TOKEN,
        json!({}),
    )
    .await;
    assert_eq!(direct.status(), StatusCode::BAD_REQUEST);
    {
        let store = state.lock().unwrap();
        assert_eq!(store.detail("ticket").unwrap(), original);
        assert!(store.audits(Some("ticket")).unwrap().is_empty());
    }

    let approved = post_json(
        &app,
        "/api/v1/tickets/ticket/approval".into(),
        TOKEN,
        json!({"decision":"approve","approval_id":"approval-1","reason":"Authorized fixture execution"}),
    )
    .await;
    assert_eq!(approved.status(), StatusCode::OK);
    let response: Value = serde_json::from_slice(
        &axum::body::to_bytes(approved.into_body(), 1024 * 1024)
            .await
            .unwrap(),
    )
    .unwrap();
    assert_eq!(response["status"], "running");
    assert_eq!(response["attempt"], 1);
    assert_eq!(response["grant_id"], original["grant_id"]);
    assert_eq!(response["grant_digest"], original["grant_digest"]);
    for field in [
        "id",
        "project_id",
        "objective",
        "kind",
        "relative_path",
        "content",
        "node_id",
        "installation_id",
        "worker_id",
        "cancel_requested",
        "created_at",
    ] {
        assert_eq!(response[field], original[field]);
    }
    let assignments = response["assignments"].as_array().unwrap();
    assert_eq!(assignments.len(), 1);
    assert_eq!(assignments[0]["attempt"], 1);
    assert_eq!(assignments[0]["lease_epoch"], 1);
    assert_eq!(assignments[0]["node_id"], original["node_id"]);
    assert_eq!(assignments[0]["worker_id"], original["worker_id"]);
    {
        let store = state.lock().unwrap();
        assert_eq!(store.list("grants").unwrap(), grants);
        assert_eq!(
            store.query("SELECT * FROM project_bindings", []).unwrap(),
            bindings
        );
        let audits = store.audits(Some("ticket")).unwrap();
        assert_eq!(audits.len(), 2);
        assert_eq!(audits[0]["action"], "assignment.retried");
        assert_eq!(audits[1]["action"], "task.approval_granted");
        for audit in &audits {
            let evidence: Value =
                serde_json::from_str(audit["evidence"].as_str().unwrap()).unwrap();
            if audit["action"] == "assignment.retried" {
                assert_eq!(evidence["evidence"]["assignment_id"], assignments[0]["id"]);
                assert_eq!(evidence["evidence"]["lease_id"], assignments[0]["lease_id"]);
                assert_eq!(evidence["evidence"]["lease_epoch"], 1);
            } else {
                assert_eq!(evidence["evidence"]["approval_id"], "approval-1");
                assert_eq!(
                    evidence["evidence"]["reason"],
                    "Authorized fixture execution"
                );
                assert_eq!(evidence["evidence"]["decision"], "approve");
                assert_eq!(evidence["evidence"]["grant_created"], false);
            }
        }
        assert!(store.verify_audit().unwrap());
    }

    let repeated = post_json(
        &app,
        "/api/v1/tickets/ticket/approval".into(),
        TOKEN,
        json!({"decision":"approve","approval_id":"approval-2","reason":"Repeated decision cannot issue again"}),
    )
    .await;
    assert_eq!(repeated.status(), StatusCode::CONFLICT);
    let store = state.lock().unwrap();
    assert_eq!(
        store.detail("ticket").unwrap()["assignments"]
            .as_array()
            .unwrap()
            .len(),
        1
    );
    assert_eq!(store.audits(Some("ticket")).unwrap().len(), 2);
}

#[tokio::test]
async fn approval_reason_is_normalized_bounded_and_rejection_can_precede_one_real_approval() {
    const TOKEN: &str = "test-client-token-123456789012345";
    let directory = tempfile::tempdir().unwrap();
    let store = crate::store::Store::open(directory.path()).unwrap();
    store
        .set_setting("client_token_hash", &crate::store::hash(TOKEN))
        .unwrap();
    store.conn().execute_batch("INSERT INTO projects(id,name,root,mode,version,created_at,inventory) VALUES('project','Approval fixture','/owned/approval-fixture','read_write',1,'2026-01-01T00:00:00Z','{\"revision\":\"approval-revision\"}'); INSERT INTO project_bindings(id,project_id,node_id,installation_id,worker_id,root_scope,binding_digest,approved_at) VALUES('binding','project','node','installation','worker','/owned/approval-fixture','binding-digest','2026-01-01T00:00:00Z'); INSERT INTO grants(id,project_id,node_id,worker_id,installation_id,operations,version,digest,created_at,project_binding_id) VALUES('grant','project','node','worker','installation','[\"read\"]',1,'grant-digest','2026-01-01T00:00:00Z','binding'); INSERT INTO tickets(id,project_id,objective,kind,relative_path,content,status,grant_id,grant_digest,node_id,installation_id,worker_id,attempt,cancel_requested,created_at,updated_at) VALUES('ticket','project','Waiting for explicit approval','read_summary','README.md','Original request','waiting_approval','grant','grant-digest','node','installation','worker',0,0,'2026-01-01T00:01:00Z','2026-01-01T00:01:00Z');").unwrap();
    let state = Arc::new(State {
        store: Arc::new(Mutex::new(store)),
        bootstrap_token: TOKEN.into(),
        bootstrap_token_written: false,
        web_dir: None,
        work_changed: Arc::new(tokio::sync::Notify::new()),
    });
    let app = router(state.clone());
    let before = state.lock().unwrap().detail("ticket").unwrap();
    let before_audits = state.lock().unwrap().audits(None).unwrap();
    for decision in ["approve", "reject"] {
        for reason in [
            Value::Null,
            json!("   \t\n"),
            json!("r".repeat(1001)),
            json!(42),
        ] {
            let response = post_json(
                &app,
                "/api/v1/tickets/ticket/approval".into(),
                TOKEN,
                json!({"decision":decision,"approval_id":"reason-validation","reason":reason}),
            )
            .await;
            assert_eq!(response.status(), StatusCode::BAD_REQUEST);
            assert_eq!(state.lock().unwrap().detail("ticket").unwrap(), before);
            assert_eq!(state.lock().unwrap().audits(None).unwrap(), before_audits);
        }
    }
    let boundary = post_json(
        &app,
        "/api/v1/tickets/ticket/approval".into(),
        TOKEN,
        json!({"decision":"reject","approval_id":"boundary-hold","reason":"r".repeat(1000)}),
    )
    .await;
    assert_eq!(boundary.status(), StatusCode::OK);
    let rejected: Value = serde_json::from_slice(
        &axum::body::to_bytes(boundary.into_body(), 1024 * 1024)
            .await
            .unwrap(),
    )
    .unwrap();
    assert_eq!(rejected["status"], "waiting_approval");
    assert_eq!(rejected["cancel_requested"], false);
    assert_eq!(rejected["assignments"].as_array().unwrap().len(), 0);
    {
        let store = state.lock().unwrap();
        let audits = store.audits(Some("ticket")).unwrap();
        assert_eq!(audits.len(), 1);
        assert_eq!(audits[0]["action"], "task.approval_rejected");
        assert_eq!(audits[0]["actor"], "client");
        assert_eq!(audits[0]["ticket_id"], "ticket");
        let envelope: Value =
            serde_json::from_str(audits[0]["evidence"].as_str().unwrap()).unwrap();
        assert_eq!(envelope["evidence"]["reason"], "r".repeat(1000));
        assert_eq!(envelope["evidence"]["approval_id"], "boundary-hold");
        assert_eq!(envelope["evidence"]["decision"], "reject");
        assert_eq!(envelope["evidence"]["assignment_created"], false);
    }
    let approved = post_json(
        &app,
        "/api/v1/tickets/ticket/approval".into(),
        TOKEN,
        json!({"decision":"approve","approval_id":"approval-after-hold","reason":"  Approved after preserving a separate rejection <reason>  "}),
    )
    .await;
    assert_eq!(approved.status(), StatusCode::OK);
    let repeated = post_json(
        &app,
        "/api/v1/tickets/ticket/approval".into(),
        TOKEN,
        json!({"decision":"reject","approval_id":"not-id-replay","reason":"This is an inadmissible later state, not a replay"}),
    )
    .await;
    assert_eq!(repeated.status(), StatusCode::CONFLICT);
    let store = state.lock().unwrap();
    let detail = store.detail("ticket").unwrap();
    assert_eq!(detail["assignments"].as_array().unwrap().len(), 1);
    assert_eq!(detail["attempt"], 1);
    let audits = store.audits(Some("ticket")).unwrap();
    assert_eq!(audits.len(), 3);
    let granted: Value = serde_json::from_str(audits[2]["evidence"].as_str().unwrap()).unwrap();
    assert_eq!(
        granted["evidence"]["reason"],
        "Approved after preserving a separate rejection <reason>"
    );
    assert_eq!(granted["evidence"]["approval_id"], "approval-after-hold");
    assert!(store.verify_audit().unwrap());
}

async fn assert_route_error_preserves_ticket_and_audit(
    app: &Router,
    state: &State,
    uri: String,
    token: &str,
    body: Value,
) {
    let before = state.lock().unwrap().detail("ticket").unwrap();
    let audits = state.lock().unwrap().audits(None).unwrap();
    let response = post_json(app, uri, token, body).await;
    assert_eq!(response.status(), StatusCode::BAD_REQUEST);
    let store = state.lock().unwrap();
    assert_eq!(store.detail("ticket").unwrap(), before);
    assert_eq!(store.audits(None).unwrap(), audits);
    assert!(store
        .audits(Some("ticket"))
        .unwrap()
        .iter()
        .all(|entry| entry["action"] != "ticket.retried"));
}

#[tokio::test]
async fn succeeded_or_already_issued_public_retry_never_audits_a_no_op_as_retried() {
    const TOKEN: &str = "test-client-token-123456789012345";
    let directory = tempfile::tempdir().unwrap();
    let store = crate::store::Store::open(directory.path()).unwrap();
    store
        .set_setting("client_token_hash", &crate::store::hash(TOKEN))
        .unwrap();
    store.conn().execute_batch("INSERT INTO projects(id,name,root,mode,version,created_at,inventory) VALUES('project','Approval fixture','/owned/retry-fixture','read_write',1,'2026-01-01T00:00:00Z','{}'); INSERT INTO grants(id,project_id,node_id,worker_id,installation_id,operations,version,digest,created_at) VALUES('grant','project','node','worker','installation','[\"read\"]',1,'grant-digest','2026-01-01T00:00:00Z'); INSERT INTO tickets(id,project_id,objective,kind,relative_path,status,grant_id,grant_digest,node_id,installation_id,worker_id,attempt,cancel_requested,created_at,updated_at) VALUES('ticket','project','Succeeded historical work','read_summary','README.md','succeeded','grant','grant-digest','node','installation','worker',1,0,'2026-01-01T00:01:00Z','2026-01-01T00:01:00Z');").unwrap();
    let state = Arc::new(State {
        store: Arc::new(Mutex::new(store)),
        bootstrap_token: TOKEN.into(),
        bootstrap_token_written: false,
        web_dir: None,
        work_changed: Arc::new(tokio::sync::Notify::new()),
    });
    let app = router(state.clone());
    assert_route_error_preserves_ticket_and_audit(
        &app,
        &state,
        "/api/v1/tickets/ticket/retry".into(),
        TOKEN,
        json!({}),
    )
    .await;
    assert!(state
        .lock()
        .unwrap()
        .audits(Some("ticket"))
        .unwrap()
        .is_empty());

    state
        .lock()
        .unwrap()
        .conn()
        .execute(
            "UPDATE tickets SET status='waiting_approval',attempt=0 WHERE id='ticket'",
            [],
        )
        .unwrap();
    let approved = post_json(
        &app,
        "/api/v1/tickets/ticket/approval".into(),
        TOKEN,
        json!({"decision":"approve","approval_id":"approval-1","reason":"Authorized fixture execution"}),
    )
    .await;
    assert_eq!(approved.status(), StatusCode::OK);
    assert_route_error_preserves_ticket_and_audit(
        &app,
        &state,
        "/api/v1/tickets/ticket/retry".into(),
        TOKEN,
        json!({}),
    )
    .await;
    let store = state.lock().unwrap();
    assert_eq!(
        store.detail("ticket").unwrap()["assignments"]
            .as_array()
            .unwrap()
            .len(),
        1
    );
    assert_eq!(store.audits(Some("ticket")).unwrap().len(), 2);
}

#[test]
fn static_serving_only_accepts_bounded_public_directory() {
    assert_eq!(
        public_web_path("assets/index.js"),
        Some(PathBuf::from("assets/index.js"))
    );
    assert_eq!(
        public_web_path("manifest.webmanifest"),
        Some(PathBuf::from("manifest.webmanifest"))
    );
    for input in [
        "../../foo.js",
        ".env",
        "assets/.secret.key",
        "assets/a\\b.js",
        "assets/thing.exe",
    ] {
        assert!(
            public_web_path(input).is_none(),
            "unexpected static path: {input}"
        );
    }
}
#[tokio::test]
async fn messages_can_be_retrieved_by_a_bounded_ticket_id() {
    let directory = tempfile::tempdir().unwrap();
    let db = crate::store::Store::open(directory.path()).unwrap();
    db.set_setting(
        "client_token_hash",
        &crate::store::hash("test-client-token-123456789012345"),
    )
    .unwrap();
    db.conn().execute("INSERT INTO messages(id,ticket_id,sender,recipient,kind,content,session_ref,visibility,created_at,request_id) VALUES('global',NULL,'worker','concierge','activity','global',NULL,'summary','2026-01-01T00:00:00Z','global')", []).unwrap();
    db.conn().execute("INSERT INTO messages(id,ticket_id,sender,recipient,kind,content,session_ref,visibility,created_at,request_id) VALUES('delegated','tkt_child','worker','concierge','session_link','delegated','{\"artifact_id\":\"source\"}','summary','2026-01-01T00:00:01Z','delegated')", []).unwrap();
    let app = router(Arc::new(State {
        store: Arc::new(Mutex::new(db)),
        bootstrap_token: "test-client-token-123456789012345".into(),
        bootstrap_token_written: false,
        web_dir: None,
        work_changed: Arc::new(tokio::sync::Notify::new()),
    }));
    let response = app
        .oneshot(
            axum::extract::Request::builder()
                .method("GET")
                .uri("/api/v1/messages?ticket_id=tkt_child")
                .header(
                    axum::http::header::AUTHORIZATION,
                    "Bearer test-client-token-123456789012345",
                )
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(response.status(), 200);
    let bytes = axum::body::to_bytes(response.into_body(), 1024 * 1024)
        .await
        .unwrap();
    let value: Value = serde_json::from_slice(&bytes).unwrap();
    assert_eq!(value["messages"].as_array().unwrap().len(), 1);
    assert_eq!(value["messages"][0]["id"], "delegated");
}

#[tokio::test]
async fn preferences_report_exact_scope_and_explicit_override() {
    const TOKEN: &str = "test-client-token-123456789012345";
    let directory = tempfile::tempdir().unwrap();
    let project_root = directory.path().join("project");
    std::fs::create_dir(&project_root).unwrap();
    let store = crate::store::Store::open(directory.path().join("db")).unwrap();
    store
        .set_setting("client_token_hash", &crate::store::hash(TOKEN))
        .unwrap();
    assert_eq!(
        store
            .conn()
            .query_row("PRAGMA user_version", [], |row| row.get::<_, i64>(0))
            .unwrap(),
        crate::store::CURRENT_SCHEMA_VERSION,
        "preference reads require no schema migration after the additive memory migration"
    );
    let now = crate::now();
    store
        .conn()
        .execute(
            "INSERT INTO projects(id,name,root,mode,version,created_at,inventory) VALUES('project','fixture',?1,'read_only',1,?2,'{}')",
            params![project_root.to_string_lossy(), now],
        )
        .unwrap();
    store
        .conn()
        .execute(
            "INSERT INTO project_bindings(id,project_id,node_id,installation_id,worker_id,root_scope,binding_digest,approved_at) VALUES('binding','project','node','installation','default',?1,'binding-proof',?2)",
            params![project_root.to_string_lossy(), now],
        )
        .unwrap();
    store
        .conn()
        .execute(
            "INSERT INTO grants(id,project_id,node_id,worker_id,installation_id,operations,version,digest,created_at,project_binding_id) VALUES('grant','project','node','default','installation','[\"read\"]',1,'digest',?1,'binding')",
            [&now],
        )
        .unwrap();
    store
        .conn()
        .execute(
            "INSERT INTO nodes(id,installation_id,public_key,token_hash,status,capabilities,workers,inventory,registered_at,last_heartbeat) VALUES('node','installation','public','token','online',?1,?2,?3,?4,?4)",
            params![
                json!([{"ticket_kind":"read_summary","permission":"read"}]).to_string(),
                json!([{"worker_id":"default","status":"online"}]).to_string(),
                json!({"project_roots":{"project":project_root}}).to_string(),
                now,
            ],
        )
        .unwrap();
    let app = router(Arc::new(State {
        store: Arc::new(Mutex::new(store)),
        bootstrap_token: TOKEN.into(),
        bootstrap_token_written: false,
        web_dir: None,
        work_changed: Arc::new(tokio::sync::Notify::new()),
    }));
    let request = |method: &str, uri: String, body: Option<Value>| {
        let mut builder = axum::extract::Request::builder()
            .method(method)
            .uri(uri)
            .header(axum::http::header::AUTHORIZATION, format!("Bearer {TOKEN}"));
        if body.is_some() {
            builder = builder.header(axum::http::header::CONTENT_TYPE, "application/json");
        }
        builder
            .body(body.map_or_else(Body::empty, |body| Body::from(body.to_string())))
            .unwrap()
    };
    async fn json(response: axum::response::Response) -> Value {
        assert_eq!(response.status(), 200);
        serde_json::from_slice(
            &axum::body::to_bytes(response.into_body(), 1024 * 1024)
                .await
                .unwrap(),
        )
        .unwrap()
    }
    let global = json(
        app.clone()
            .oneshot(request("GET", "/api/v1/preferences".into(), None))
            .await
            .unwrap(),
    )
    .await;
    assert_eq!(global["scope"], "global");
    assert_eq!(global["ticket_id"], Value::Null);
    assert_eq!(global["has_override"], false);
    assert_eq!(global["expanded"], false);
    assert_eq!(global["sender_filter"], Value::Null);
    assert_eq!(global.as_object().unwrap().len(), 5);

    let mut tickets = Vec::new();
    for objective in ["first preference fixture", "second preference fixture"] {
        let ticket = json(
            app.clone()
                .oneshot(request(
                    "POST",
                    "/api/v1/tickets".into(),
                    Some(json!({
                        "project_id":"project", "objective":objective,
                        "kind":"read_summary", "relative_path":"README.md",
                        "grant_id":"grant", "node_id":"node", "worker_id":"default"
                    })),
                ))
                .await
                .unwrap(),
        )
        .await;
        assert_eq!(ticket["kind"], "read_summary");
        tickets.push(ticket["id"].as_str().unwrap().to_owned());
    }
    let [ticket_a, ticket_b] = tickets.try_into().unwrap();
    let get = |ticket: &str| {
        request(
            "GET",
            format!("/api/v1/preferences?ticket_id={ticket}"),
            None,
        )
    };
    let put = |ticket: Option<&str>, expanded: bool, sender_filter: Value| {
        request(
            "PUT",
            format!(
                "/api/v1/preferences{}",
                ticket.map_or(String::new(), |ticket| format!("?ticket_id={ticket}"))
            ),
            Some(json!({"expanded":expanded,"sender_filter":sender_filter})),
        )
    };
    let inherited = json(app.clone().oneshot(get(&ticket_a)).await.unwrap()).await;
    assert_eq!(inherited["scope"], "ticket");
    assert_eq!(inherited["ticket_id"], ticket_a);
    assert_eq!(inherited["has_override"], false);
    assert_eq!(inherited["expanded"], false);
    assert_eq!(inherited["sender_filter"], Value::Null);
    assert_eq!(inherited.as_object().unwrap().len(), 5);

    json(
        app.clone()
            .oneshot(put(Some(&ticket_a), false, json!(null)))
            .await
            .unwrap(),
    )
    .await;
    let explicit_false = json(app.clone().oneshot(get(&ticket_a)).await.unwrap()).await;
    assert_eq!(explicit_false["expanded"], false);
    assert_eq!(explicit_false["has_override"], true);
    assert!(explicit_false["updated_at"].is_string());
    json(
        app.clone()
            .oneshot(put(Some(&ticket_a), true, json!("worker")))
            .await
            .unwrap(),
    )
    .await;
    json(
        app.clone()
            .oneshot(put(None, true, json!(null)))
            .await
            .unwrap(),
    )
    .await;
    let explicit_a = json(app.clone().oneshot(get(&ticket_a)).await.unwrap()).await;
    assert_eq!(explicit_a["scope"], "ticket");
    assert_eq!(explicit_a["ticket_id"], ticket_a);
    assert_eq!(explicit_a["expanded"], true);
    assert_eq!(explicit_a["has_override"], true);
    assert_eq!(explicit_a["sender_filter"], "worker");
    let inherited_b = json(app.clone().oneshot(get(&ticket_b)).await.unwrap()).await;
    assert_eq!(inherited_b["ticket_id"], ticket_b);
    assert_eq!(inherited_b["expanded"], true);
    assert_eq!(inherited_b["has_override"], false);
    assert_eq!(inherited_b["sender_filter"], Value::Null);
    assert_eq!(inherited_b.as_object().unwrap().len(), 5);

    json(
        app.clone()
            .oneshot(put(Some(&ticket_b), false, json!(null)))
            .await
            .unwrap(),
    )
    .await;
    let explicit_b = json(app.clone().oneshot(get(&ticket_b)).await.unwrap()).await;
    assert_eq!(explicit_b["expanded"], false);
    assert_eq!(explicit_b["has_override"], true);
    assert_eq!(explicit_b["sender_filter"], Value::Null);
    json(
        app.clone()
            .oneshot(put(None, false, json!(null)))
            .await
            .unwrap(),
    )
    .await;
    json(
        app.clone()
            .oneshot(put(None, true, json!(null)))
            .await
            .unwrap(),
    )
    .await;
    let still_explicit_b = json(app.clone().oneshot(get(&ticket_b)).await.unwrap()).await;
    assert_eq!(still_explicit_b["ticket_id"], ticket_b);
    assert_eq!(still_explicit_b["expanded"], false);
    assert_eq!(still_explicit_b["has_override"], true);
    let unknown_ticket = "tkt_requested_before_ticket_exists";
    let missing = json(app.clone().oneshot(get(unknown_ticket)).await.unwrap()).await;
    assert_eq!(missing["scope"], "ticket");
    assert_eq!(missing["ticket_id"], unknown_ticket);
    assert_eq!(missing["expanded"], true);
    assert_eq!(missing["has_override"], false);
    assert_eq!(missing["sender_filter"], Value::Null);
    assert_eq!(missing.as_object().unwrap().len(), 5);
    for invalid in [
        json!(7),
        json!({"value":"worker"}),
        json!("x".repeat(161)),
        json!("   "),
        json!("worker\n"),
    ] {
        let rejected = app
            .clone()
            .oneshot(put(Some(&ticket_a), true, invalid))
            .await
            .unwrap();
        assert_eq!(rejected.status(), 400);
        let unchanged = json(app.clone().oneshot(get(&ticket_a)).await.unwrap()).await;
        assert_eq!(
            unchanged["sender_filter"], "worker",
            "Invalid filters cannot silently become All or replace the valid ticket choice"
        );
        assert_eq!(unchanged["expanded"], true);
        assert_eq!(unchanged["has_override"], true);
    }
    let global_filter = app
        .clone()
        .oneshot(put(None, true, json!("worker")))
        .await
        .unwrap();
    assert_eq!(global_filter.status(), 400);
    let too_long = "t".repeat(161);
    let rejected = app.oneshot(get(&too_long)).await.unwrap();
    assert_eq!(rejected.status(), 400);
}

#[tokio::test]
async fn hardware_apis_publish_only_the_exact_trusted_projection() {
    const TOKEN: &str = "hardware-projection-test-token-12345";
    let dir = tempfile::tempdir().unwrap();
    let store = crate::store::Store::open(dir.path()).unwrap();
    store
        .set_setting("client_token_hash", &crate::store::hash(TOKEN))
        .unwrap();
    let at = chrono::Utc::now();
    let inventory = json!({
        "hardware":{"os":"macos","arch":"arm64","memory_bytes":999999999u64},
        "hardware_probe":{"source":"controller_probed","inspector":"spoof\r\nsecret","permission_granted":true},
        "resources":[
            {"schema":"loom.inventory.v1","resource":"hardware.memory_bytes","value":999999999u64,"source":"controller_probed","observed_at":at,"freshness":"fresh","confidence":"available","location":"local_only"},
            {"schema":"loom.inventory.v1","resource":"model.adapter","value":"original","source":"host_reported","observed_at":at,"freshness":"fresh","confidence":"unknown","location":"local_only"}
        ]
    });
    for installation in ["installation", "other"] {
        store.conn().execute(
            "INSERT INTO nodes(id,installation_id,public_key,token_hash,status,capabilities,workers,inventory,registered_at,last_heartbeat) VALUES('node',?1,'public','private','online','[]','[{\"worker_id\":\"default\",\"status\":\"online\"}]',?2,?3,?3)",
            params![installation, inventory.to_string(), at.to_rfc3339()],
        ).unwrap();
    }
    let trusted = crate::inventory_probe::TrustedHardwareProbe {
        schema: crate::inventory_probe::LOCAL_HARDWARE_PROBE_SCHEMA.into(),
        node_id: "node".into(),
        installation_id: "installation".into(),
        inspector: "system_profiler".into(),
        observed_at: at,
        facts: vec![crate::inventory::ResourceFact {
            schema: crate::inventory::INVENTORY_SCHEMA.into(),
            resource: "hardware.gpu.model".into(),
            value: Some(crate::inventory::FactValue::Text("actual GPU".into())),
            source: crate::inventory::FactSource::ControllerProbed,
            observed_at: Some(at),
            freshness: crate::inventory::Freshness::Fresh,
            confidence: crate::inventory::FactConfidence::Available,
            location: crate::inventory::LocationPolicy::LocalOnly,
        }],
        issues: vec![],
        source: crate::inventory::FactSource::ControllerProbed,
        permission_granted: false,
    };
    store
        .set_setting(
            &crate::inventory_probe::hardware_key("node", "installation"),
            &serde_json::to_string(&trusted).unwrap(),
        )
        .unwrap();
    let state = Arc::new(State {
        store: Arc::new(Mutex::new(store)),
        bootstrap_token: TOKEN.into(),
        bootstrap_token_written: false,
        web_dir: None,
        work_changed: Arc::new(tokio::sync::Notify::new()),
    });
    let app = router(state.clone());
    async fn get(app: &Router, uri: &str) -> Value {
        let response = app
            .clone()
            .oneshot(
                axum::extract::Request::builder()
                    .uri(uri)
                    .header(header::AUTHORIZATION, format!("Bearer {TOKEN}"))
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(response.status(), 200);
        serde_json::from_slice(
            &axum::body::to_bytes(response.into_body(), 1024 * 1024)
                .await
                .unwrap(),
        )
        .unwrap()
    }
    let observed_at = serde_json::to_value(at).unwrap();
    let assert_valid = |inventory: &Value| {
        assert_eq!(inventory["identity"]["installation_id"], "installation");
        assert_eq!(inventory["hardware_probe"]["source"], "controller_probed");
        assert_eq!(inventory["hardware_probe"]["observed_at"], observed_at);
        assert_eq!(inventory["hardware_probe"]["permission_granted"], false);
        let facts = inventory["facts"].as_array().unwrap();
        assert!(facts
            .iter()
            .any(|fact| fact["resource"] == "hardware.gpu.model"
                && fact["source"] == "controller_probed"));
        assert!(facts
            .iter()
            .any(|fact| fact["resource"] == "hardware.memory_bytes"
                && fact["confidence"] == "unknown"));
        assert!(facts.iter().any(|fact| fact["resource"] == "model.adapter"
            && fact["value"] == "original"
            && fact["source"] == "host_reported"));
        assert!(!facts.iter().any(|fact| fact["value"] == 999999999));
        assert!(!inventory.to_string().contains("spoof\\r\\nsecret"));
    };
    let list = get(&app, "/api/v1/nodes").await;
    let current = list["nodes"]
        .as_array()
        .unwrap()
        .iter()
        .find(|node| node["installation_id"] == "installation")
        .unwrap();
    let other = list["nodes"]
        .as_array()
        .unwrap()
        .iter()
        .find(|node| node["installation_id"] == "other")
        .unwrap();
    assert_valid(&current["inventory"]);
    assert!(other["inventory"].get("hardware_probe").is_none());
    assert_valid(
        &get(
            &app,
            "/api/v1/nodes/node/inventory?installation_id=installation",
        )
        .await,
    );
    let legacy = get(&app, "/api/v1/inventory").await;
    assert_valid(
        &legacy["nodes"]
            .as_array()
            .unwrap()
            .iter()
            .find(|node| node["installation_id"] == "installation")
            .unwrap()["inventory"],
    );
    let other = get(&app, "/api/v1/nodes/node/inventory?installation_id=other").await;
    assert!(other.get("hardware_probe").is_none());
    assert_eq!(other["facts"][2]["source"], "host_reported");
    state.store.lock().unwrap().conn().execute("UPDATE nodes SET status='offline',last_heartbeat='2026-01-01T00:00:00Z' WHERE installation_id='installation'", []).unwrap();
    let offline = get(
        &app,
        "/api/v1/nodes/node/inventory?installation_id=installation",
    )
    .await;
    assert_eq!(offline["reachability"], "stale");
    assert_eq!(offline["hardware_probe"]["observed_at"], observed_at);
    let memory = offline["facts"]
        .as_array()
        .unwrap()
        .iter()
        .find(|fact| fact["resource"] == "hardware.memory_bytes")
        .unwrap();
    assert_eq!(memory["freshness"], "stale");
    assert_eq!(memory["confidence"], "unknown");
}

#[tokio::test]
async fn model_descriptor_is_a_bounded_read_task_not_model_invocation() {
    const TOKEN: &str = "test-client-token-123456789012345";
    let directory = tempfile::tempdir().unwrap();
    let project_root = directory.path().join("project");
    std::fs::create_dir(&project_root).unwrap();
    let store = crate::store::Store::open(directory.path().join("db")).unwrap();
    store
        .set_setting("client_token_hash", &crate::store::hash(TOKEN))
        .unwrap();
    store
        .conn()
        .execute(
            "INSERT INTO projects(id,name,root,mode,version,created_at,inventory) VALUES('project','fixture',?1,'read_only',1,?2,'{}')",
            [project_root.to_string_lossy().as_ref(), crate::now().as_str()],
        )
        .unwrap();
    store
        .conn()
        .execute(
            "INSERT INTO project_bindings(id,project_id,node_id,installation_id,worker_id,root_scope,binding_digest,approved_at) VALUES('binding','project','node-descriptor','install','default',?1,'binding-proof',?2)",
            [project_root.to_string_lossy().as_ref(), crate::now().as_str()],
        )
        .unwrap();
    for (id, operations) in [
        ("read-grant", json!(["read"])),
        ("invoke-grant", json!(["invoke_text"])),
        ("place-grant", json!(["place_model"])),
    ] {
        let coin = json!({"id":id,"project_id":"project","node_id":"node-descriptor","installation_id":"install","worker_id":"default","operations":operations,"version":1,"project_binding_id":"binding"});
        store
            .conn()
            .execute(
                "INSERT INTO grants(id,project_id,node_id,worker_id,installation_id,operations,version,digest,created_at,project_binding_id) VALUES(?1,'project','node-descriptor','default','install',?2,1,?3,?4,'binding')",
                params![id, coin["operations"].to_string(), crate::store::hash(&coin.to_string()), crate::now()],
            )
            .unwrap();
    }
    let now = chrono::Utc::now().to_rfc3339();
    store
        .conn()
        .execute(
            "INSERT INTO nodes(id,installation_id,public_key,token_hash,status,capabilities,workers,inventory,registered_at,last_heartbeat) VALUES('node-descriptor','install','public','token','online',?1,?2,?3,?4,?4)",
            [
                json!([{"ticket_kind":"model_descriptor","permission":"read"}]).to_string(),
                json!([{"worker_id":"default","status":"online"}]).to_string(),
                json!({"project_roots":{"project":project_root}}).to_string(),
                now,
            ],
        )
        .unwrap();
    let app = router(Arc::new(State {
        store: Arc::new(Mutex::new(store)),
        bootstrap_token: TOKEN.into(),
        bootstrap_token_written: false,
        web_dir: None,
        work_changed: Arc::new(tokio::sync::Notify::new()),
    }));
    let request = |body: Value| {
        axum::extract::Request::builder()
            .method("POST")
            .uri("/api/v1/tickets")
            .header("content-type", "application/json")
            .header(axum::http::header::AUTHORIZATION, format!("Bearer {TOKEN}"))
            .body(Body::from(body.to_string()))
            .unwrap()
    };
    for invalid in [
        json!({"project_id":"project","goal":"read model metadata","kind":"model_descriptor"}),
        json!({"project_id":"project","goal":"escape via parent","kind":"model_descriptor","relative_path":"../model.json"}),
        json!({"project_id":"project","goal":"arbitrary root filename","kind":"model_descriptor","relative_path":"weights.json"}),
        json!({"project_id":"project","goal":"write disguised as a read","kind":"model_descriptor","relative_path":"model.json","content":"{}"}),
        json!({"project_id":"project","goal":"override placement","kind":"model_descriptor","relative_path":"model.json","capability":"read_summary"}),
    ] {
        let response = app.clone().oneshot(request(invalid)).await.unwrap();
        assert_eq!(response.status(), 400);
    }
    for incompatible in [
        None,
        Some(json!("invoke-grant")),
        Some(json!("place-grant")),
    ] {
        let mut body = json!({"project_id":"project","goal":"read-only proof not invocation","kind":"model_descriptor","relative_path":"model.json"});
        if let Some(grant) = incompatible.clone() {
            body["grant_id"] = grant;
        }
        let response = app.clone().oneshot(request(body)).await.unwrap();
        if incompatible.is_some() {
            assert_eq!(
                response.status(),
                403,
                "non-read Grant must not describe a model resource"
            );
        } else {
            assert_eq!(response.status(), 200, "auto selection uses the read Grant");
        }
    }
    let automatic = app
        .clone()
        .oneshot(request(json!({"project_id":"project","goal":"read the declared model metadata","kind":"model_descriptor","relative_path":"model.json"})))
        .await
        .unwrap();
    assert_eq!(automatic.status(), 200);
    let automatic = axum::body::to_bytes(automatic.into_body(), 1024 * 1024)
        .await
        .unwrap();
    let automatic: Value = serde_json::from_slice(&automatic).unwrap();
    assert_eq!(automatic["kind"], "model_descriptor");
    assert_eq!(automatic["relative_path"], "model.json");
    assert_eq!(automatic["status"], "running");
    assert_eq!(
        automatic["grant_id"], "read-grant",
        "auto Grant selection must not choose invoke_text"
    );
    assert_eq!(automatic["assignments"].as_array().unwrap().len(), 1);
    let explicit = app
        .clone()
        .oneshot(request(json!({"project_id":"project","goal":"read explicitly granted metadata","kind":"model_descriptor","relative_path":"model.json","grant_id":"read-grant"})))
        .await
        .unwrap();
    assert_eq!(explicit.status(), 200);
    let explicit = axum::body::to_bytes(explicit.into_body(), 1024 * 1024)
        .await
        .unwrap();
    let explicit: Value = serde_json::from_slice(&explicit).unwrap();
    assert_eq!(explicit["kind"], "model_descriptor");
    assert_eq!(explicit["assignments"].as_array().unwrap().len(), 1);
}

#[test]
fn any_delegation_claim_without_a_real_parent_is_rejected() {
    let directory = tempfile::tempdir().unwrap();
    let db = crate::store::Store::open(directory.path()).unwrap();
    let forged = json!({
        "ticket_id": "tkt_child", "kind": "session_link",
        "session_ref": {"delegated_from": {
            "type": "artifact_ref", "artifact_id": uuid::Uuid::new_v4(),
            "ticket_id": "tkt_parent_fake", "origin_node_id": "a".repeat(64),
            "sha256": "b".repeat(64), "location": "loom://artifact/not-the-producer",
            "parents": [], "session": {"session_id":uuid::Uuid::new_v4()}
        }}
    });
    assert!(validated_delegation_relation(&db, &forged).is_err());
    let mut wrong_kind = forged;
    wrong_kind["kind"] = json!("activity");
    assert!(validated_delegation_relation(&db, &wrong_kind).is_err());
}

#[tokio::test]
async fn actual_assets_are_not_false_spa_fallback_and_symlinks_fail_closed() {
    let store = tempfile::tempdir().unwrap();
    let web = store.path().join("web");
    std::fs::create_dir_all(web.join("assets")).unwrap();
    std::fs::write(web.join("index.html"), "<html>app shell</html>").unwrap();
    let expected = "export const installed = true;";
    std::fs::write(web.join("sw.js"), expected).unwrap();
    std::fs::write(web.join("assets/app-1234abcd.js"), expected).unwrap();
    std::fs::write(web.join("assets/plain.js"), expected).unwrap();
    #[cfg(unix)]
    std::os::unix::fs::symlink(Path::new("/etc"), web.join("assets/extra")).unwrap();
    let database = crate::store::Store::open(store.path().join("db")).unwrap();
    database
        .set_setting(
            "web_dir",
            web.canonicalize().unwrap().to_string_lossy().as_ref(),
        )
        .unwrap();
    let app = router(Arc::new(State {
        store: Arc::new(Mutex::new(database)),
        bootstrap_token: "only-synthetic-state".to_owned(),
        bootstrap_token_written: false,
        web_dir: Some(web.canonicalize().unwrap()),
        work_changed: Arc::new(tokio::sync::Notify::new()),
    }));
    for (url, want_body, want_cache_control) in [
        ("/", "<html>app shell</html>", "no-cache"),
        ("/login", "<html>app shell</html>", "no-cache"),
        ("/sw.js", expected, "no-cache"),
        (
            "/assets/app-1234abcd.js",
            expected,
            "public, max-age=31536000, immutable",
        ),
        ("/assets/plain.js", expected, "no-cache"),
    ] {
        let response = app
            .clone()
            .oneshot(
                axum::extract::Request::builder()
                    .uri(url)
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(response.status(), 200, "{url}");
        assert_eq!(
            response
                .headers()
                .get(header::CACHE_CONTROL)
                .and_then(|value| value.to_str().ok()),
            Some(want_cache_control),
            "{url}"
        );
        assert_eq!(
            response
                .headers()
                .get(header::X_CONTENT_TYPE_OPTIONS)
                .and_then(|value| value.to_str().ok()),
            Some("nosniff")
        );
        assert_eq!(
            response
                .headers()
                .get(header::X_FRAME_OPTIONS)
                .and_then(|value| value.to_str().ok()),
            Some("DENY")
        );
        let body = axum::body::to_bytes(response.into_body(), 2 * 1024 * 1024)
            .await
            .unwrap();
        assert_eq!(String::from_utf8_lossy(&body), want_body, "{url}");
    }
    for url in [
        "/assets/does-not-exist.js",
        "/assets/extra/passwd",
        "/api/not-a-route",
    ] {
        let response = app
            .clone()
            .oneshot(
                axum::extract::Request::builder()
                    .uri(url)
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(response.status(), 404, "{url}");
    }
    let state = Arc::new(State {
        store: Arc::new(Mutex::new(
            crate::store::Store::open(store.path().join("db")).unwrap(),
        )),
        bootstrap_token: "only-synthetic-state".to_owned(),
        bootstrap_token_written: false,
        web_dir: None,
        work_changed: Arc::new(tokio::sync::Notify::new()),
    });
    assert!(state.lock().unwrap().setting("web_dir").is_some());
    let response = router(state)
        .oneshot(
            axum::extract::Request::builder()
                .uri("/assets/plain.js")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(
        response.status(),
        StatusCode::NOT_FOUND,
        "Persisted legacy web_dir must not configure a new service run"
    );
}

#[test]
fn public_remote_drops_credentials_and_rejects_exotic_values() {
    for (raw, expected) in [
        (
            "https://user:super-secret@example.invalid/team/repo.git",
            "https://example.invalid/team/repo.git",
        ),
        (
            "https://user@EXAMPLE.invalid/team/Repo.git?private_access=arbitrary#credential",
            "https://example.invalid/team/Repo.git",
        ),
        ("http://host.invalid/path", "http://host.invalid/path"),
        (
            "ssh://git@example.invalid:2222/team/repo.git",
            "ssh://git@example.invalid:2222/team/repo.git",
        ),
        (
            "ssh://example.invalid/team/repo.git",
            "ssh://git@example.invalid/team/repo.git",
        ),
        (
            "git@github.com:team/repo.git?token=discarded#also_discarded",
            "ssh://git@github.com/team/repo.git",
        ),
        (
            "git://example.invalid/team/repo.git",
            "git://example.invalid/team/repo.git",
        ),
        ("https://host.invalid", "https://host.invalid/"),
        (
            "https://user:pass@host.invalid/team/repo?%zz",
            "https://host.invalid/team/repo",
        ),
    ] {
        assert_eq!(public_remote(raw).as_deref(), Some(expected), "{raw}");
    }
    for raw in [
        "javascript:alert(1)",
        "file:///tmp/repo.git",
        "/absolute/local/path",
        "user@example.invalid:team/repo.git",
        "git:password@example.invalid:team/repo.git",
        "ssh://private-login@example.invalid/team/repo.git",
        "ssh://git:password@example.invalid/team/repo.git",
        "ssh://git@example.invalid:0/team/repo.git",
        "ssh://git@example.invalid:65536/team/repo.git",
        "ssh://git@example.invalid:abc/team/repo.git",
        "https://example.invalid:443/team/repo.git",
        "https://example.invalid/team/repo name.git",
        "https://example.invalid/team/../private.git",
        "https://example.invalid/team/./repo.git",
        "https://example.invalid//team/repo.git",
        "https://example.invalid/team/repo\\evil.git",
        "https://example.invalid/team/repo;rm.git",
        "https://example.invalid/team/repo*.git",
        "https://example.invalid/team/~user/repo.git",
        "https://example.invalid/team/repo%00.git",
        "https://example.invalid/team/-c.git",
        "https://example.invalid/team/repo[abc].git",
        "https://example.invalid/team/repo\nwhoami.git",
        "https://例子.invalid/team/repo.git",
        "https://example.invalid/team/répo.git",
        "git@host.invalid:repo;command",
        "git@host.invalid:repo:command",
        "git@host.invalid/repo",
    ] {
        assert_eq!(public_remote(raw), None);
    }
    assert_eq!(
        public_remote(&format!("https://example.invalid/{}", "a".repeat(513))),
        None
    );
    assert!(public_remote(&format!("https://example.invalid/{}", "a".repeat(512))).is_some());
}

#[test]
fn actual_git_project_probe_omits_remote_secrets_and_observes_dirty_state() {
    if !git_fixture_available() {
        return;
    }
    let directory = tempfile::tempdir().unwrap();
    let root = directory.path().join("project");
    let home = directory.path().join("private-empty-home");
    std::fs::create_dir(&root).unwrap();
    std::fs::create_dir(&home).unwrap();
    fixture_git(&root, &home, &["init", "--quiet", "."]);
    std::fs::write(root.join("input.txt"), "bounded fixture\n").unwrap();
    fixture_git(&root, &home, &["add", "--", "input.txt"]);
    fixture_git(
        &root,
        &home,
        &[
            "-c",
            "user.name=Fixture",
            "-c",
            "user.email=fixture@example.invalid",
            "commit",
            "--quiet",
            "-m",
            "fixture",
        ],
    );
    fixture_git(
        &root,
        &home,
        &[
            "remote",
            "add",
            "origin",
            "https://user:super-secret@example.invalid/team/repo.git",
        ],
    );
    // No raw stderr is captured in the project inventory or diagnostics.
    let value = project_probe(&root).unwrap();
    let serialized = value.to_string();
    for private in ["super-secret", "https://user:", "user:super-secret"] {
        assert!(!serialized.contains(private));
    }
    assert_eq!(
        value["canonical_remote"],
        "https://example.invalid/team/repo.git"
    );
    assert_eq!(value["canonical_remote_status"], "public");
    assert_eq!(value["redacted_remote"], false);
    assert_eq!(value["needs_review"], false);
    assert_eq!(value["dirty"], false);
    assert_eq!(value["credential_location"], Value::Null);
    assert_eq!(value["credential_available"], "unknown");
    assert_eq!(value["credential_lookup_performed"], false);
    assert_eq!(value["source"], "controller_probe");
    assert_eq!(value["location_kind"], "local_working_tree");
    assert!(value["revision"]
        .as_str()
        .is_some_and(|revision| revision.len() == 40
            && revision.bytes().all(|byte| byte.is_ascii_hexdigit())));
    std::fs::write(root.join("input.txt"), "bounded fixture modified\n").unwrap();
    assert_eq!(project_probe(&root).unwrap()["dirty"], true);
    assert!(!root.join(".git/.loom-probe-empty-home").exists());

    fixture_git(
        &root,
        &home,
        &[
            "remote",
            "set-url",
            "origin",
            "https://example.invalid/team/repo.git?access_token=private#also-private",
        ],
    );
    let stripped = project_probe(&root).unwrap();
    assert_eq!(
        stripped["canonical_remote"],
        "https://example.invalid/team/repo.git"
    );
    assert!(!stripped.to_string().contains("private"));
    fixture_git(
        &root,
        &home,
        &[
            "remote",
            "set-url",
            "origin",
            "ssh://private-user@example.invalid/team/repo.git",
        ],
    );
    let redacted = project_probe(&root).unwrap();
    assert_eq!(redacted["canonical_remote"], Value::Null);
    assert_eq!(
        redacted["canonical_remote_status"],
        "unsupported_or_redacted"
    );
    assert_eq!(redacted["redacted_remote"], true);
    assert_eq!(redacted["needs_review"], true);
    assert!(!redacted.to_string().contains("private-user"));
}

#[test]
fn non_git_project_probe_is_documents_without_revision_or_remote() {
    let directory = tempfile::tempdir().unwrap();
    let value = project_probe(directory.path()).unwrap();
    assert_eq!(value["form"], "documents");
    assert_eq!(value["git_available"], false);
    assert_eq!(value["revision"], Value::Null);
    assert_eq!(value["dirty"], Value::Null);
    assert_eq!(value["canonical_remote"], Value::Null);
    assert_eq!(value["canonical_remote_status"], Value::Null);
    assert_eq!(value["redacted_remote"], false);
    assert_eq!(value["needs_review"], false);
}

#[tokio::test]
async fn malformed_heartbeat_status_cannot_refresh_or_overwrite_the_current_registration() {
    let directory = tempfile::tempdir().unwrap();
    let store = crate::store::Store::open(directory.path()).unwrap();
    const TOKEN: &str = "fixture-node-own-credential-12345";
    store.conn().execute("INSERT INTO nodes(id,installation_id,public_key,token_hash,status,revoked_at,capabilities,workers,inventory,registered_at,last_heartbeat) VALUES('node','installation','fixture-public-key',?1,'online',NULL,'[]','[{\"worker_id\":\"default\",\"status\":\"online\"}]','{}',?2,?2)", [crate::store::hash(TOKEN), "2020-01-01T00:00:00Z".to_owned()]).unwrap();
    let state = Arc::new(State {
        store: Arc::new(Mutex::new(store)),
        bootstrap_token: TOKEN.into(),
        bootstrap_token_written: false,
        web_dir: None,
        work_changed: Arc::new(tokio::sync::Notify::new()),
    });
    let app = router(state.clone());
    async fn post_status(app: &Router, status: Value) -> (StatusCode, Value) {
        let response = app.clone().oneshot(
            axum::extract::Request::builder().method("POST").uri("/api/v1/nodes/heartbeat")
                .header("authorization", "Bearer fixture-node-own-credential-12345")
                .header("content-type", "application/json")
                .body(Body::from(serde_json::to_vec(&json!({
                    "protocol":"loom.node.v1", "node_id":"node", "installation_id":"installation", "request_id":"heartbeat-fixture",
                    "status":status, "capabilities":[], "workers":[], "inventory":{},
                })).unwrap())).unwrap(),
        ).await.unwrap();
        let status = response.status();
        let body = serde_json::from_slice(
            &axum::body::to_bytes(response.into_body(), 1024 * 1024)
                .await
                .unwrap(),
        )
        .unwrap();
        (status, body)
    }
    let original = state.lock().unwrap().get("nodes", "node").unwrap().unwrap();
    for invalid in [json!("revoked"), json!(null), json!(42), json!(["online"])] {
        let (status, body) = post_status(&app, invalid).await;
        assert_eq!(
            status,
            StatusCode::BAD_REQUEST,
            "HTTP body must be rejected without mutation: {body}"
        );
        assert_eq!(body["error"]["code"], "invalid_request");
        assert_eq!(
            state.lock().unwrap().get("nodes", "node").unwrap(),
            Some(original.clone())
        );
    }
    for intended in ["online", "busy", "degraded", "offline"] {
        let (status, body) = post_status(&app, json!(intended)).await;
        assert_eq!(status, StatusCode::OK, "{body}");
        assert_eq!(body["accepted"], true);
        assert_eq!(
            state.lock().unwrap().get("nodes", "node").unwrap().unwrap()["status"],
            intended
        );
    }
}

#[tokio::test]
async fn duplicated_worker_input_cannot_override_a_registration_or_alias_another_worker() {
    let directory = tempfile::tempdir().unwrap();
    let store = crate::store::Store::open(directory.path()).unwrap();
    const TOKEN: &str = "fixture-worker-credential-12345";
    store.conn().execute("INSERT INTO nodes(id,installation_id,public_key,token_hash,status,revoked_at,capabilities,workers,inventory,registered_at,last_heartbeat) VALUES('node','installation','fixture-public-key',?1,'online',NULL,'[]','[{\"worker_id\":\"default\",\"status\":\"online\"}]','{}',?2,?2)", [crate::store::hash(TOKEN), "2020-01-01T00:00:00Z".to_owned()]).unwrap();
    let state = Arc::new(State {
        store: Arc::new(Mutex::new(store)),
        bootstrap_token: TOKEN.into(),
        bootstrap_token_written: false,
        web_dir: None,
        work_changed: Arc::new(tokio::sync::Notify::new()),
    });
    let app = router(state.clone());
    async fn post_workers(app: &Router, workers: Value) -> (StatusCode, Value) {
        let response = app.clone().oneshot(
            axum::extract::Request::builder().method("POST").uri("/api/v1/nodes/heartbeat")
                .header("authorization", "Bearer fixture-worker-credential-12345")
                .header("content-type", "application/json")
                .body(Body::from(serde_json::to_vec(&json!({
                    "protocol":"loom.node.v1", "node_id":"node", "installation_id":"installation", "request_id":"worker-fixture",
                    "status":"online", "capabilities":[], "workers":workers, "inventory":{},
                })).unwrap())).unwrap(),
        ).await.unwrap();
        let status = response.status();
        let body = serde_json::from_slice(
            &axum::body::to_bytes(response.into_body(), 1024 * 1024)
                .await
                .unwrap(),
        )
        .unwrap();
        (status, body)
    }
    let original = state.lock().unwrap().get("nodes", "node").unwrap().unwrap();
    for workers in [
        json!([{"worker_id":"default","status":"online"},{"worker_id":"default","status":"offline"}]),
        json!([{"worker_id":"default","id":"another-worker","status":"online"}]),
        json!([{"worker_id":null}]),
        json!([{"status":"online"}]),
        json!(["not-an-object"]),
    ] {
        let (status, body) = post_workers(&app, workers).await;
        assert_eq!(
            status,
            StatusCode::BAD_REQUEST,
            "malformed worker input must be rejected: {body}"
        );
        assert_eq!(body["error"]["code"], "invalid_request");
        assert_eq!(
            state.lock().unwrap().get("nodes", "node").unwrap(),
            Some(original.clone())
        );
    }
    let (status, body) = post_workers(&app, json!([{"id":"default","status":"online","capabilities":[{"ticket_kind":"read_summary","permission":"read"}]}])).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["accepted"], true);
    let lock = state.lock().unwrap();
    let node = lock.get("nodes", "node").unwrap().unwrap();
    let identity = crate::inventory::InstallationIdentity {
        node_id: "node".into(),
        installation_id: "installation".into(),
    };
    let view =
        crate::inventory::trusted_node_view(&lock, &identity, Some(&node), chrono::Utc::now())
            .unwrap();
    assert_eq!(view.workers[0].worker_id, "default");
    assert_eq!(
        view.workers[0].reachability,
        crate::inventory::Reachability::Online
    );
}

fn git_fixture_available() -> bool {
    std::process::Command::new("git")
        .arg("--version")
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .status()
        .is_ok_and(|status| status.success())
}

fn fixture_git(root: &Path, home: &Path, args: &[&str]) {
    let hooks_path = if cfg!(windows) {
        "core.hooksPath=NUL"
    } else {
        "core.hooksPath=/dev/null"
    };
    let output = std::process::Command::new("git")
        .args([
            "-c",
            "protocol.file.allow=never",
            "-c",
            "protocol.ext.allow=never",
            "-c",
            hooks_path,
            "-c",
            "credential.helper=",
            "-c",
            "init.defaultBranch=fixture",
        ])
        .args(args)
        .current_dir(root)
        .env_clear()
        .env("PATH", std::env::var_os("PATH").unwrap_or_default())
        .env("HOME", home)
        .env("USERPROFILE", home)
        .env("XDG_CONFIG_HOME", home)
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .env("GIT_TERMINAL_PROMPT", "0")
        .output()
        .unwrap();
    assert!(output.status.success());
}

async fn delete_request(app: &Router, uri: String, token: &str) -> Response {
    app.clone()
        .oneshot(
            axum::extract::Request::builder()
                .method("DELETE")
                .uri(uri)
                .header(header::AUTHORIZATION, format!("Bearer {token}"))
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap()
}

#[tokio::test]
async fn agent_skills_crud_covers_import_export_validation_conflict_toggle_and_audit() {
    let (_directory, state, token, app) = structured_memory_state();

    // Create with structured fields; user scope is the default.
    let created = post_json(
        &app,
        "/api/v1/agent-skills".into(),
        token,
        json!({
            "name": "Code Review",
            "description": "审查代码变更并给出结论",
            "instructions": "1. 读取 diff\n2. 指出风险并给出验证命令",
        }),
    )
    .await;
    let (status, body) = memory_response_json(created).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["skill"]["slug"], "code-review");
    assert_eq!(body["skill"]["scope"], "user");
    assert_eq!(body["skill"]["project_id"], Value::Null);
    assert_eq!(body["skill"]["enabled"], true);
    assert_eq!(body["skill"]["version"], 1);
    assert_eq!(body["skill"]["last_used_at"], Value::Null);
    assert!(body["skill"]["skill_md"]
        .as_str()
        .unwrap()
        .contains("name: Code Review"));
    assert!(body["skill"]["skill_md"]
        .as_str()
        .unwrap()
        .contains("slug: code-review"));
    assert_eq!(body["grant_created"], false);
    let review_id = body["skill"]["id"].as_str().unwrap().to_owned();

    // Duplicate slug in the same scope is a 409 skill_slug_conflict.
    let duplicate = post_json(
        &app,
        "/api/v1/agent-skills".into(),
        token,
        json!({
            "name": "Another Review",
            "slug": "code-review",
            "description": "d",
            "instructions": "x"
        }),
    )
    .await;
    let (status, conflict) = memory_response_json(duplicate).await;
    assert_eq!(status, StatusCode::CONFLICT, "{conflict}");
    assert_eq!(conflict["error"]["code"], "skill_slug_conflict");

    // A different scope or project may reuse the slug.
    let project_skill = post_json(
        &app,
        "/api/v1/agent-skills".into(),
        token,
        json!({
            "name": "Project Review",
            "slug": "code-review",
            "description": "项目级审查",
            "instructions": "项目步骤",
            "scope": "project",
            "project_id": "alpha"
        }),
    )
    .await;
    let (status, body) = memory_response_json(project_skill).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let project_skill_id = body["skill"]["id"].as_str().unwrap().to_owned();
    // Project scope must reference a registered project, and user scope must not carry one.
    let missing_project = post_json(
        &app,
        "/api/v1/agent-skills".into(),
        token,
        json!({"name":"x","description":"d","instructions":"i","scope":"project","project_id":"missing"}),
    ).await;
    let (status, missing_project_body) = memory_response_json(missing_project).await;
    assert_eq!(status, StatusCode::NOT_FOUND, "{missing_project_body}");
    for bad in [
        json!({"name":"x","description":"d","instructions":"i","scope":"project"}),
        json!({"name":"x","description":"d","instructions":"i","scope":"user","project_id":"alpha"}),
        json!({"name":"x","description":"d","instructions":"i","scope":"team"}),
        json!({"name":"","description":"d","instructions":"i"}),
        json!({"name":"x","description":"","instructions":"i"}),
        json!({"name":"x","description":"d","instructions":"   "}),
        json!({"name":"x","description":"d","instructions":"i","slug":"Bad Slug"}),
        json!({"name":"x","description":"d","instructions":"i","enabled":"yes"}),
        json!({"name":"x","description":"d","instructions":"use sk-1234567890abcdef1234"}),
    ] {
        let response = post_json(&app, "/api/v1/agent-skills".into(), token, bad.clone()).await;
        let (status, error) = memory_response_json(response).await;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{bad} => {error}");
    }

    // Import a SKILL.md document (folded multi-line description), with overrides.
    let imported = post_json(
        &app,
        "/api/v1/agent-skills".into(),
        token,
        json!({
            "skill_md": "---\nname: PR Review\ndescription: >-\n  Review pull requests.\n  Focus on regressions.\nslug: pr-review\n---\n\n# Steps\n\n1. Read diff\n2. Comment\n",
            "scope": "user"
        }),
    )
    .await;
    let (status, imported_body) = memory_response_json(imported).await;
    assert_eq!(status, StatusCode::OK, "{imported_body}");
    assert_eq!(imported_body["skill"]["name"], "PR Review");
    assert_eq!(imported_body["skill"]["slug"], "pr-review");
    assert_eq!(
        imported_body["skill"]["description"],
        "Review pull requests. Focus on regressions."
    );
    assert!(imported_body["skill"]["instructions"]
        .as_str()
        .unwrap()
        .contains("1. Read diff"));
    let imported_id = imported_body["skill"]["id"].as_str().unwrap().to_owned();

    // A SKILL.md without frontmatter falls back to the Markdown heading as name.
    let heading_import = post_json(
        &app,
        "/api/v1/agent-skills".into(),
        token,
        json!({"skill_md": "# Debugging Playbook\n\nReproduce first.\n", "description": "调试流程"}),
    )
    .await;
    let (status, heading_body) = memory_response_json(heading_import).await;
    assert_eq!(status, StatusCode::OK, "{heading_body}");
    assert_eq!(heading_body["skill"]["name"], "Debugging Playbook");

    // GET detail returns the skill with `skill_md`.
    let (status, detail) = get_json(&app, format!("/api/v1/agent-skills/{review_id}"), token).await;
    assert_eq!(status, StatusCode::OK, "{detail}");
    assert_eq!(detail["skill"]["id"], review_id);
    assert!(detail["skill"]["skill_md"]
        .as_str()
        .unwrap()
        .starts_with("---\nname: Code Review\nslug: code-review\n"));
    let (status, _) = get_json(&app, "/api/v1/agent-skills/missing-id".into(), token).await;
    assert_eq!(status, StatusCode::NOT_FOUND);

    // PATCH toggles enabled and bumps the version atomically.
    let toggled = patch_json(
        &app,
        format!("/api/v1/agent-skills/{review_id}"),
        token,
        json!({"enabled": false}),
    )
    .await;
    let (status, toggled_body) = memory_response_json(toggled).await;
    assert_eq!(status, StatusCode::OK, "{toggled_body}");
    assert_eq!(toggled_body["skill"]["enabled"], false);
    assert_eq!(toggled_body["skill"]["version"], 2);
    assert_eq!(toggled_body["skill"]["name"], "Code Review");
    // PATCH a SKILL.md replaces content and slug.
    let updated_md = patch_json(
        &app,
        format!("/api/v1/agent-skills/{imported_id}"),
        token,
        json!({"skill_md": "---\nname: PR Review v2\ndescription: 新描述\nslug: pr-review-v2\n---\n\nNew body\n"}),
    )
    .await;
    let (status, updated_body) = memory_response_json(updated_md).await;
    assert_eq!(status, StatusCode::OK, "{updated_body}");
    assert_eq!(updated_body["skill"]["slug"], "pr-review-v2");
    assert_eq!(updated_body["skill"]["name"], "PR Review v2");
    assert_eq!(updated_body["skill"]["instructions"], "New body");
    assert_eq!(updated_body["skill"]["version"], 2);
    // PATCH to a slug colliding with another skill in the same scope is 409.
    let collided = patch_json(
        &app,
        format!("/api/v1/agent-skills/{imported_id}"),
        token,
        json!({"slug": "code-review"}),
    )
    .await;
    let (status, collided_body) = memory_response_json(collided).await;
    assert_eq!(status, StatusCode::CONFLICT, "{collided_body}");
    assert_eq!(collided_body["error"]["code"], "skill_slug_conflict");
    // PATCH moving a user skill to project scope requires a registered project,
    // and switching user->project clears a stale project on user edits.
    // Moving the user-scoped `code-review` into project `alpha` collides with
    // the existing project-scoped `code-review` there and is a 409.
    let move_collision = patch_json(
        &app,
        format!("/api/v1/agent-skills/{review_id}"),
        token,
        json!({"scope": "project", "project_id": "alpha"}),
    )
    .await;
    let (status, move_collision_body) = memory_response_json(move_collision).await;
    assert_eq!(status, StatusCode::CONFLICT, "{move_collision_body}");
    assert_eq!(move_collision_body["error"]["code"], "skill_slug_conflict");
    // Changing the slug in the same PATCH lets it move cleanly.
    let moved = patch_json(
        &app,
        format!("/api/v1/agent-skills/{review_id}"),
        token,
        json!({"scope": "project", "project_id": "alpha", "slug": "code-review-alpha"}),
    )
    .await;
    let (status, moved_body) = memory_response_json(moved).await;
    assert_eq!(status, StatusCode::OK, "{moved_body}");
    assert_eq!(moved_body["skill"]["scope"], "project");
    assert_eq!(moved_body["skill"]["project_id"], "alpha");
    assert_eq!(moved_body["skill"]["slug"], "code-review-alpha");
    assert_eq!(moved_body["skill"]["version"], 3);

    // GET list filters by scope, project and enabled.
    let (status, user_list) = get_json(&app, "/api/v1/agent-skills?scope=user".into(), token).await;
    assert_eq!(status, StatusCode::OK, "{user_list}");
    let user_ids: Vec<&str> = user_list["skills"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|skill| skill["id"].as_str())
        .collect();
    assert!(user_ids.contains(&imported_id.as_str()));
    assert!(!user_ids.contains(&review_id.as_str()));
    assert!(!user_ids.contains(&project_skill_id.as_str()));
    let (status, alpha_list) = get_json(
        &app,
        "/api/v1/agent-skills?scope=project&project_id=alpha".into(),
        token,
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{alpha_list}");
    assert_eq!(alpha_list["skills"].as_array().unwrap().len(), 2);
    let (status, disabled_list) =
        get_json(&app, "/api/v1/agent-skills?enabled=false".into(), token).await;
    assert_eq!(status, StatusCode::OK, "{disabled_list}");
    assert!(disabled_list["skills"]
        .as_array()
        .unwrap()
        .iter()
        .all(|skill| skill["enabled"] == false));
    let (status, bad_query) = get_json(&app, "/api/v1/agent-skills?scope=team".into(), token).await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{bad_query}");

    // DELETE removes the skill and audits it.
    let deleted = delete_request(
        &app,
        format!("/api/v1/agent-skills/{project_skill_id}"),
        token,
    )
    .await;
    let (status, deleted_body) = memory_response_json(deleted).await;
    assert_eq!(status, StatusCode::OK, "{deleted_body}");
    assert_eq!(deleted_body["deleted"], true);
    assert_eq!(deleted_body["authority_changed"], false);
    let (status, _) = get_json(
        &app,
        format!("/api/v1/agent-skills/{project_skill_id}"),
        token,
    )
    .await;
    assert_eq!(status, StatusCode::NOT_FOUND);
    let (status, missing_delete) = memory_response_json(
        delete_request(&app, "/api/v1/agent-skills/no-such".into(), token).await,
    )
    .await;
    assert_eq!(status, StatusCode::NOT_FOUND, "{missing_delete}");

    // Audit events exist, are hash-chained and always declare no authority change.
    let store = state.lock().unwrap();
    assert!(store.verify_audit().unwrap());
    for action in [
        "agent_skill.created",
        "agent_skill.updated",
        "agent_skill.deleted",
    ] {
        let rows = store
            .query("SELECT evidence FROM audits WHERE action=?1", [action])
            .unwrap();
        assert!(!rows.is_empty(), "missing audit {action}");
        for row in rows {
            let evidence = row["evidence"].as_str().unwrap();
            assert!(
                evidence.contains("\"authority_changed\":false"),
                "{action}: {evidence}"
            );
            assert!(
                evidence.contains("\"grant_created\":false"),
                "{action}: {evidence}"
            );
        }
    }
    // Saving/editing/deleting Skills never creates Grants, Tickets or Bindings.
    let counts = store
        .query(
            "SELECT (SELECT COUNT(*) FROM grants) AS g,(SELECT COUNT(*) FROM tickets) AS t,(SELECT COUNT(*) FROM project_bindings) AS b",
            [],
        )
        .unwrap();
    assert_eq!(counts[0]["g"], 0);
    assert_eq!(counts[0]["t"], 0);
    assert_eq!(counts[0]["b"], 0);
}

const ADOPT_TOKEN: &str = "workspace-adopt-test-token-12345";

fn discovered_workspace_state(
    node_id: &str,
    installation_id: &str,
    workspaces: Value,
    workers: Value,
) -> Arc<State> {
    let directory = tempfile::tempdir().unwrap();
    let path = directory.keep();
    let store = crate::store::Store::open(&path).unwrap();
    store
        .set_setting("client_token_hash", &crate::store::hash(ADOPT_TOKEN))
        .unwrap();
    let at = crate::now();
    store
        .conn()
        .execute(
            "INSERT INTO nodes(id,installation_id,public_key,token_hash,status,capabilities,workers,inventory,registered_at,last_heartbeat) VALUES(?1,?2,'','','online',?3,?4,?5,?6,?6)",
            params![
                node_id,
                installation_id,
                json!([{"ticket_kind":"read_summary","permission":"read"}]).to_string(),
                workers.to_string(),
                json!({"discovered_workspaces": workspaces}).to_string(),
                at
            ],
        )
        .unwrap();
    Arc::new(State {
        store: Arc::new(Mutex::new(store)),
        bootstrap_token: ADOPT_TOKEN.into(),
        bootstrap_token_written: false,
        web_dir: None,
        work_changed: Arc::new(tokio::sync::Notify::new()),
    })
}

fn adopt_workspace_body(path: &str, name: &str, worker: &str) -> Value {
    let workspace_id = crate::inventory::compute_workspace_id("a".repeat(64).as_str(), "install-1", path);
    json!({
        "node_id": "a".repeat(64),
        "installation_id": "install-1",
        "workspace_id": workspace_id,
        "expected_canonical_path": path,
        "name": name,
        "mode": "read_only",
        "bind_worker_ids": if worker.is_empty() { json!([]) } else { json!([worker]) },
        "grant_operations": []
    })
}

fn discovery_entries() -> Value {
    json!([
        {"name": "service", "canonical_path": "/home/dev/service", "source": "dsh_workspace_registry", "status": "ok", "markers": [".git"], "git_detected": true, "host_workspace_key": "dsh-1"},
        {"name": "gone", "canonical_path": "/home/dev/gone", "source": "dsh_workspace_registry", "status": "missing_dir"},
        {"name": "other", "canonical_path": "/home/dev/other", "source": "directory_scan", "status": "ok", "git_detected": false}
    ])
}

fn node_workers_fixture() -> Value {
    json!([{"worker_id": "acp-dsh", "harness_kind": "acp:dsh", "profile_id": "p1", "status": "online", "capabilities": [{"ticket_kind": "read_summary", "permission": "read"}]}])
}

#[tokio::test]
async fn workspace_adopt_creates_project_binding_without_implicit_grant_and_is_idempotent() {
    let state = discovered_workspace_state(
        &"a".repeat(64),
        "install-1",
        discovery_entries(),
        node_workers_fixture(),
    );
    let app = router(state.clone());
    let body = adopt_workspace_body("/home/dev/service", "service", "acp-dsh");
    let (status, response) = response_json(
        post_json(&app, "/api/v1/workspaces/adopt".into(), ADOPT_TOKEN, body.clone()).await,
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{response}");
    assert_eq!(response["authority_summary"]["project_created"], true);
    assert_eq!(response["authority_summary"]["bindings_created"], 1);
    assert_eq!(response["authority_summary"]["grants_created"], 0);
    assert!(response["grants"].as_array().unwrap().is_empty());
    let project_id = response["project"]["id"].as_str().unwrap().to_owned();
    assert_eq!(response["project"]["root"], json!("/home/dev/service"));
    assert_eq!(response["project"]["mode"], json!("read_only"));
    assert_eq!(response["project"]["origin_node_id"], json!("a".repeat(64)));
    assert_eq!(response["project"]["origin_installation_id"], json!("install-1"));
    assert_eq!(response["project"]["origin_workspace_id"], json!(
        crate::inventory::compute_workspace_id(&"a".repeat(64), "install-1", "/home/dev/service")
    ));
    assert_eq!(response["project"]["inventory"]["location_kind"], json!("host_discovered_workspace"));
    assert_eq!(response["project"]["inventory"]["form"], json!("working_tree"));
    assert_eq!(response["bindings"][0]["worker_id"], json!("acp-dsh"));
    {
        let store = state.lock().unwrap();
        // Discovery is not permission: default adoption creates zero Grants.
        assert_eq!(
            store.query("SELECT id FROM grants", []).unwrap().len(),
            0
        );
        let audits = store
            .query(
                "SELECT action,evidence FROM audits WHERE action IN ('project.adopted_from_discovery','project.binding.approved','grant.created') ORDER BY sequence",
                [],
            )
            .unwrap();
        assert_eq!(audits.len(), 2);
        assert_eq!(audits[0]["action"], json!("project.adopted_from_discovery"));
        assert_eq!(audits[1]["action"], json!("project.binding.approved"));
        // Audit evidence never stores the raw host absolute path.
        for audit in &audits {
            assert!(!audit["evidence"].as_str().unwrap().contains("/home/dev/service"));
        }
        assert!(store.verify_audit().unwrap());
    }

    // Replaying the same adoption is idempotent: no duplicate project, binding or Grant.
    let (status, again) = response_json(
        post_json(&app, "/api/v1/workspaces/adopt".into(), ADOPT_TOKEN, body.clone()).await,
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{again}");
    assert_eq!(again["authority_summary"]["project_created"], false);
    assert_eq!(again["authority_summary"]["bindings_created"], 0);
    assert_eq!(again["authority_summary"]["grants_created"], 0);
    assert_eq!(again["project"]["id"], json!(project_id));
    assert_eq!(again["bindings"][0]["id"], response["bindings"][0]["id"]);
    {
        let store = state.lock().unwrap();
        assert_eq!(store.query("SELECT id FROM projects", []).unwrap().len(), 1);
        assert_eq!(store.query("SELECT id FROM project_bindings", []).unwrap().len(), 1);
        assert_eq!(store.query("SELECT id FROM grants", []).unwrap().len(), 0);
    }

    // GET /api/v1/nodes exposes the reviewed path and live managed state.
    let (status, nodes) = get_json(&app, "/api/v1/nodes".into(), ADOPT_TOKEN).await;
    assert_eq!(status, StatusCode::OK, "{nodes}");
    let node = &nodes["nodes"][0];
    let workspaces = node["inventory"]["discovered_workspaces"].as_array().unwrap();
    let adopted = workspaces
        .iter()
        .find(|workspace| workspace["canonical_path"] == json!("/home/dev/service"))
        .unwrap();
    assert_eq!(adopted["managed_project_id"], json!(project_id));
    assert_eq!(adopted["bound_worker_ids"], json!(["acp-dsh"]));
    assert_eq!(adopted["has_active_grant"], false);
    assert_eq!(adopted["permission_boundary"], json!("discovery_only_not_grant"));
    let missing = workspaces
        .iter()
        .find(|workspace| workspace["canonical_path"] == json!("/home/dev/gone"))
        .unwrap();
    assert_eq!(missing["status"], json!("missing_dir"));
    // A remote host path is not canonicalizable on the coordinator, so the
    // controller inspection is explicitly null rather than a fabricated path.
    assert_eq!(
        node["inventory"]["canonical_project_roots"][&project_id],
        Value::Null
    );
    // The declared root projection carries the reviewed host path.
    assert_eq!(
        node["inventory"]["project_roots"][&project_id],
        json!("/home/dev/service")
    );
}

#[tokio::test]
async fn workspace_adopt_rejects_toctou_missing_dir_unknown_worker_and_write_over_readonly() {
    let state = discovered_workspace_state(
        &"a".repeat(64),
        "install-1",
        discovery_entries(),
        node_workers_fixture(),
    );
    let app = router(state.clone());
    let post = |body: Value| {
        let app = app.clone();
        async move {
            response_json(post_json(&app, "/api/v1/workspaces/adopt".into(), ADOPT_TOKEN, body).await)
                .await
        }
    };

    // TOCTOU: the reviewed path differs from the current discovered mapping.
    let mut toctou = adopt_workspace_body("/home/dev/service", "service", "acp-dsh");
    toctou["expected_canonical_path"] = json!("/home/dev/other");
    let (status, body) = post(toctou).await;
    assert_eq!(status, StatusCode::CONFLICT, "{body}");
    assert_eq!(body["error"]["code"], json!("workspace_path_changed"));

    // missing_dir is never adoptable.
    let missing = adopt_workspace_body("/home/dev/gone", "gone", "acp-dsh");
    let (status, body) = post(missing).await;
    assert_eq!(status, StatusCode::CONFLICT, "{body}");
    assert_eq!(body["error"]["code"], json!("workspace_directory_missing"));

    // Unknown workspace id is a 404.
    let mut unknown = adopt_workspace_body("/home/dev/service", "service", "acp-dsh");
    unknown["workspace_id"] = json!("ws_000000000000000000000000");
    let (status, body) = post(unknown).await;
    assert_eq!(status, StatusCode::NOT_FOUND, "{body}");
    assert_eq!(body["error"]["code"], json!("workspace_not_found"));

    // A Worker not registered on this installation is rejected.
    let mut unregistered = adopt_workspace_body("/home/dev/service", "service", "acp-other");
    unregistered["bind_worker_ids"] = json!(["acp-other"]);
    let (status, body) = post(unregistered).await;
    assert_eq!(status, StatusCode::FORBIDDEN, "{body}");
    assert_eq!(body["error"]["code"], json!("worker_not_registered"));

    // A write Grant on a read-only project is refused.
    let mut write_on_readonly = adopt_workspace_body("/home/dev/service", "service", "acp-dsh");
    write_on_readonly["grant_operations"] = json!(["write"]);
    let (status, body) = post(write_on_readonly).await;
    assert_eq!(status, StatusCode::FORBIDDEN, "{body}");
    assert_eq!(body["error"]["code"], json!("project_scope"));

    // Explicit operations without any selected Worker are refused.
    let mut grant_without_worker = adopt_workspace_body("/home/dev/service", "service", "");
    grant_without_worker["grant_operations"] = json!(["read"]);
    let (status, body) = post(grant_without_worker).await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{body}");

    // Unknown fields are refused by the strict DTO.
    let mut extra = adopt_workspace_body("/home/dev/service", "service", "acp-dsh");
    extra["grant_id"] = json!("grant-forged");
    let (status, _) = post(extra).await;
    assert_eq!(status, StatusCode::BAD_REQUEST);

    // Nothing was written by any rejected request.
    let store = state.lock().unwrap();
    assert!(store.query("SELECT id FROM projects", []).unwrap().is_empty());
    assert!(store.query("SELECT id FROM project_bindings", []).unwrap().is_empty());
    assert!(store.query("SELECT id FROM grants", []).unwrap().is_empty());
}

#[tokio::test]
async fn workspace_adopt_creates_explicit_minimal_grant_only_when_requested() {
    let state = discovered_workspace_state(
        &"a".repeat(64),
        "install-1",
        discovery_entries(),
        node_workers_fixture(),
    );
    let app = router(state.clone());
    let mut body = adopt_workspace_body("/home/dev/service", "service", "acp-dsh");
    body["grant_operations"] = json!(["read"]);
    let (status, response) = response_json(
        post_json(&app, "/api/v1/workspaces/adopt".into(), ADOPT_TOKEN, body).await,
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{response}");
    assert_eq!(response["authority_summary"]["grants_created"], 1);
    let grant = &response["grants"][0];
    assert_eq!(grant["project_id"], response["project"]["id"]);
    assert_eq!(grant["node_id"], json!("a".repeat(64)));
    assert_eq!(grant["installation_id"], json!("install-1"));
    assert_eq!(grant["worker_id"], json!("acp-dsh"));
    assert_eq!(grant["operations"], json!(["read"]));
    assert_eq!(grant["project_binding_id"], response["bindings"][0]["id"]);

    // Re-adoption with the same explicit request never duplicates the Grant.
    let mut again = adopt_workspace_body("/home/dev/service", "service", "acp-dsh");
    again["grant_operations"] = json!(["read"]);
    let (status, second) = response_json(
        post_json(&app, "/api/v1/workspaces/adopt".into(), ADOPT_TOKEN, again).await,
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{second}");
    assert_eq!(second["authority_summary"]["grants_created"], 0);
    let store = state.lock().unwrap();
    assert_eq!(store.query("SELECT id FROM grants", []).unwrap().len(), 1);
    assert!(store
        .query("SELECT evidence FROM audits WHERE action='grant.created'", [])
        .unwrap()
        .iter()
        .any(|audit| audit["evidence"].as_str().unwrap().contains("\"source\":\"workspace_adoption\"")));
}

#[tokio::test]
async fn workspace_adopt_allows_same_path_on_two_hosts_but_not_twice_on_one_installation() {
    let host = "a".repeat(64);
    let state = discovered_workspace_state(
        &host,
        "install-1",
        discovery_entries(),
        node_workers_fixture(),
    );
    let app = router(state.clone());
    let body = adopt_workspace_body("/home/dev/service", "service", "acp-dsh");
    let (status, _) = response_json(
        post_json(&app, "/api/v1/workspaces/adopt".into(), ADOPT_TOKEN, body).await,
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    // The same installation cannot re-register the same root at the storage
    // layer (the API idempotently reuses it), and the unique-index conflict maps
    // to a structured 409 instead of a generic storage error.
    let store = state.lock().unwrap();
    let conflict = store.conn().execute(
        "INSERT INTO projects(id,name,root,mode,version,created_at,inventory,origin_node_id,origin_installation_id,origin_workspace_id) VALUES('project-dup','service','/home/dev/service','read_only',1,?1,'{}',?2,'install-1','ws_dup')",
        params![crate::now(), host],
    );
    assert!(conflict.is_err(), "host-scoped unique index must reject a duplicate root on the same installation");
    let api_error = ApiError::from(conflict.unwrap_err());
    assert_eq!(api_error.status, StatusCode::CONFLICT);
    assert_eq!(api_error.code, "project_already_registered");
    // Another installation of the same Node ID is a distinct host origin.
    store
        .conn()
        .execute(
            "INSERT INTO projects(id,name,root,mode,version,created_at,inventory,origin_node_id,origin_installation_id,origin_workspace_id) VALUES('project-other-install','service','/home/dev/service','read_only',1,?1,'{}',?2,'install-2','ws_dup')",
            params![crate::now(), host],
        )
        .unwrap();
    // A different host may adopt the same path.
    store
        .conn()
        .execute(
            "INSERT INTO projects(id,name,root,mode,version,created_at,inventory,origin_node_id,origin_installation_id,origin_workspace_id) VALUES('project-other-host','service','/home/dev/service','read_only',1,?1,'{}',?2,'install-1','ws_other')",
            params![crate::now(), "b".repeat(64)],
        )
        .unwrap();
    // Coordinator-local projects keep their own global root uniqueness; they
    // do not collide with host-scoped adoption rows for the same path.
    store
        .conn()
        .execute(
            "INSERT INTO projects(id,name,root,mode,version,created_at,inventory) VALUES('project-local','service','/home/dev/service','read_only',1,?1,'{}')",
            params![crate::now()],
        )
        .unwrap();
    let local_dup = store.conn().execute(
        "INSERT INTO projects(id,name,root,mode,version,created_at,inventory) VALUES('project-local-2','service','/home/dev/service','read_only',1,?1,'{}')",
        params![crate::now()],
    );
    assert!(local_dup.is_err(), "local projects remain globally unique by root");
}

#[tokio::test]
async fn workspace_adopt_conflicts_when_existing_project_mode_differs() {
    let state = discovered_workspace_state(
        &"a".repeat(64),
        "install-1",
        discovery_entries(),
        node_workers_fixture(),
    );
    let app = router(state.clone());
    let body = adopt_workspace_body("/home/dev/service", "service", "acp-dsh");
    let (status, _) = response_json(
        post_json(&app, "/api/v1/workspaces/adopt".into(), ADOPT_TOKEN, body).await,
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    let mut read_write = adopt_workspace_body("/home/dev/service", "service", "acp-dsh");
    read_write["mode"] = json!("read_write");
    let (status, body) = response_json(
        post_json(&app, "/api/v1/workspaces/adopt".into(), ADOPT_TOKEN, read_write).await,
    )
    .await;
    assert_eq!(status, StatusCode::CONFLICT, "{body}");
    assert_eq!(body["error"]["code"], json!("project_already_registered"));
}

#[tokio::test]
async fn remote_adopted_project_refuses_local_git_probe() {
    let state = discovered_workspace_state(
        &"a".repeat(64),
        "install-1",
        discovery_entries(),
        node_workers_fixture(),
    );
    let app = router(state.clone());
    let body = adopt_workspace_body("/home/dev/service", "service", "acp-dsh");
    let (status, response) = response_json(
        post_json(&app, "/api/v1/workspaces/adopt".into(), ADOPT_TOKEN, body).await,
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{response}");
    let project_id = response["project"]["id"].as_str().unwrap().to_owned();
    let (status, probe) = response_json(
        post_json(
            &app,
            format!("/api/v1/projects/{project_id}/probe"),
            ADOPT_TOKEN,
            json!({}),
        )
        .await,
    )
    .await;
    assert_eq!(status, StatusCode::CONFLICT, "{probe}");
    assert_eq!(probe["error"]["code"], json!("remote_host_probe_unsupported"));
    // A coordinator-local project keeps the existing local probe semantics.
    let local_root = tempfile::tempdir().unwrap();
    std::fs::create_dir(local_root.path().join(".git")).ok();
    state.lock().unwrap().conn().execute(
        "INSERT INTO projects(id,name,root,mode,version,created_at,inventory) VALUES('project-local','Local',?1,'read_only',1,?2,'{}')",
        params![local_root.path().to_string_lossy(), crate::now()],
    ).unwrap();
    let (status, _) = response_json(
        post_json(
            &app,
            "/api/v1/projects/project-local/probe".into(),
            ADOPT_TOKEN,
            json!({}),
        )
        .await,
    )
    .await;
    assert_eq!(status, StatusCode::OK);
}

#[tokio::test]
async fn discovered_workspace_paths_never_reach_model_brain_or_tools() {
    const SECRET: &str = "/secret/discovered/repo";
    let state = discovered_workspace_state(
        &"a".repeat(64),
        "install-1",
        json!([
            {"name": "repo", "canonical_path": SECRET, "source": "directory_scan", "status": "ok", "markers": [".git", "Cargo.toml"], "git_detected": true},
            {"name": "gone", "canonical_path": "/secret/discovered/gone", "source": "directory_scan", "status": "missing_dir"}
        ]),
        node_workers_fixture(),
    );
    let app = router(state.clone());
    let (status, _) = response_json(
        post_json(
            &app,
            "/api/v1/workspaces/adopt".into(),
            ADOPT_TOKEN,
            adopt_workspace_body(SECRET, "repo", "acp-dsh"),
        )
        .await,
    )
    .await;
    assert_eq!(status, StatusCode::OK);

    let store = state.lock().unwrap();
    let snapshot = crate::capability_router::snapshot(&store).unwrap();
    let node = &snapshot.nodes[0];
    assert_eq!(node.discovered_workspaces.len(), 2);
    let adopted = &node.discovered_workspaces[0];
    assert_eq!(adopted.display_name, "repo");
    assert_eq!(adopted.source, "directory_scan");
    assert_eq!(adopted.markers, vec![".git".to_owned(), "Cargo.toml".to_owned()]);
    assert!(adopted.managed_project_id.is_some());
    assert_eq!(adopted.managed_project_name.as_deref(), Some("repo"));
    assert!(adopted.has_active_grant == false);
    // Adoption completes worker.project_roots so the planner can see the project.
    let project_id = adopted.managed_project_id.clone().unwrap();
    assert_eq!(node.workers[0].project_roots.get(&project_id).map(String::as_str), Some(SECRET));

    // The snapshot has no path field at the type level. PublicDiscoveredWorkspace
    // has no canonical_path field, so the discovered-workspace projection is
    // path-free even though internal planner roots/binding scopes retain paths.
    let snapshot_json = serde_json::to_string(&snapshot).unwrap();
    let snapshot_value: Value = serde_json::from_str(&snapshot_json).unwrap();
    let node_value = &snapshot_value["nodes"][0];
    assert_eq!(
        node_value["discovered_workspaces"].as_array().unwrap().len(),
        2
    );
    let discovered_json = node_value["discovered_workspaces"].to_string();
    assert!(!discovered_json.contains(SECRET), "{discovered_json}");
    assert!(!discovered_json.contains("/secret/discovered/gone"));
    assert!(!discovered_json.contains("canonical_path"));

    // Deterministic capability report: names and managed state, zero paths.
    let report = crate::capability_router::capability_report(&snapshot);
    assert!(report.contains("repo"), "{report}");
    assert!(report.contains("已纳管为项目"), "{report}");
    assert!(report.contains("未纳管候选") == false);
    assert!(!report.contains("/secret/discovered"), "{report}");

    // Capability query keyword detection covers workspace questions.
    for query in [
        "哪些工作区可用",
        "这台机器有什么工作区",
        "有没有未纳管的目录",
        "候选项目有哪些",
        "show discovered workspaces",
        "what workspaces exist",
    ] {
        assert!(
            crate::capability_router::is_capability_query(query),
            "{query}"
        );
    }

    // Brain context prompt payload exposes sanitized summaries only.
    let conversation = json!({"title": "Chat", "default_project_id": null});
    let brain = crate::llm_brain::build_brain_context(
        &store,
        &conversation,
        "conversation-x",
        &snapshot,
        None,
    )
    .unwrap();
    let matrix = brain.capability_matrix.to_string();
    assert!(!matrix.contains(SECRET), "{matrix}");
    assert!(!matrix.contains("/secret/discovered/gone"), "{matrix}");
    let discovered = brain.capability_matrix["discovered_workspaces"].as_array().unwrap();
    assert_eq!(discovered.len(), 2);
    assert_eq!(discovered[0]["display_name"], json!("repo"));
    assert_eq!(discovered[0]["node_id"], json!("a".repeat(64)));
    assert_eq!(discovered[0]["installation_id"], json!("install-1"));
    assert_eq!(discovered[0]["worker_keys"], json!(["w1"]));
    assert_eq!(discovered[0]["managed_project_id"], json!(project_id));
    assert_eq!(discovered[0]["bound_worker_ids"], json!(["acp-dsh"]));
    assert_eq!(discovered[0]["has_active_grant"], false);
    assert!(discovered[0].get("canonical_path").is_none());
    assert!(discovered[1]["managed_project_id"].is_null());
    assert_eq!(discovered[1]["status"], json!("missing_dir"));

    // The capability tool result is equally path-free.
    let tool = crate::llm_brain::tool_inspect_capabilities(&snapshot, None);
    let tool_json = tool.to_string();
    assert!(!tool_json.contains(SECRET), "{tool_json}");
    assert!(!tool_json.contains("/secret/discovered/gone"), "{tool_json}");
    assert_eq!(tool["discovered_workspaces"].as_array().unwrap().len(), 2);
    assert!(tool["discovered_workspaces"][0].get("canonical_path").is_none());
    assert_eq!(tool["discovered_workspaces"][0]["worker_keys"], json!(["w1"]));

    // System prompt carries the explicit adoption guidance rule.
    assert!(crate::llm_brain::system_prompt().contains("managed_project_id = null"));
    assert!(crate::llm_brain::system_prompt().contains("一键纳管"));
}
