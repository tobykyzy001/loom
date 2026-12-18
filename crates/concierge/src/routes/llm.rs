use crate::api::*;
use axum::{extract::State as AppState, Json};
use serde_json::Value;

fn strict_body<T: serde::de::DeserializeOwned>(body: &[u8], domain: &'static str) -> ApiResult<T> {
    if body.iter().all(u8::is_ascii_whitespace) {
        return Err(ApiError::bad(format!(
            "{domain} requires a JSON object body"
        )));
    }
    serde_json::from_slice(body).map_err(|error| {
        ApiError::bad(format!(
            "{domain} schema, unknown fields or value types are invalid: {error}"
        ))
    })
}

pub(crate) async fn get_concierge_llm(
    AppState(state): AppState<Arc<State>>,
) -> ApiResult<Json<Value>> {
    let store = state.lock()?;
    Ok(Json(serde_json::to_value(
        crate::llm_brain::public_config_response(&store)?,
    )?))
}

pub(crate) async fn update_concierge_llm(
    AppState(state): AppState<Arc<State>>,
    body: axum::body::Bytes,
) -> ApiResult<Json<Value>> {
    let input: crate::llm_brain::UpdateLlmConfigInput = strict_body(&body, "Concierge LLM")?;
    let public = crate::llm_brain::update_config(&mut *state.lock()?, input)?;
    Ok(Json(serde_json::to_value(public)?))
}

pub(crate) async fn test_concierge_llm(
    AppState(state): AppState<Arc<State>>,
    body: axum::body::Bytes,
) -> ApiResult<Json<Value>> {
    // Resolve the effective (possibly unsaved) configuration while holding the
    // Store lock, then release the lock BEFORE any outbound HTTP request.
    let config = {
        let store = state.lock()?;
        let input: crate::llm_brain::TestLlmInput = if body.iter().all(u8::is_ascii_whitespace) {
            Default::default()
        } else {
            strict_body(&body, "Concierge LLM test")?
        };
        crate::llm_brain::resolve_test_config(&store, &input)?
    };
    // Success/failure is reported in the JSON body with HTTP 200 so the UI can
    // display latency and the exact sanitized error inline; malformed input or
    // a missing key still fails with the normal ApiError envelope.
    Ok(Json(crate::llm_brain::test_connection(&config).await))
}

#[cfg(test)]
mod tests {
    use crate::api::{router, State};
    use axum::routing::Router;
    use axum::{
        body::{to_bytes, Body},
        http::{header, Method, Request, StatusCode},
        routing::post,
    };
    use serde_json::{json, Value};
    use std::sync::{Arc, Mutex};
    use tower::ServiceExt;

    const CLIENT: &str = "llm-config-test-token-0123456789";

    fn state(directory: &tempfile::TempDir) -> Arc<State> {
        let store = crate::store::Store::open(directory.path().join("store")).unwrap();
        store
            .set_setting("client_token_hash", &crate::store::hash(CLIENT))
            .unwrap();
        Arc::new(State {
            store: Arc::new(Mutex::new(store)),
            bootstrap_token: CLIENT.into(),
            bootstrap_token_written: false,
            web_dir: None,
            work_changed: Arc::new(tokio::sync::Notify::new()),
        })
    }

    async fn call(
        app: &Router,
        method: Method,
        path: &str,
        body: Option<Value>,
    ) -> (StatusCode, Value) {
        let mut request = Request::builder()
            .method(method)
            .uri(path)
            .header(header::AUTHORIZATION, format!("Bearer {CLIENT}"));
        let response = if let Some(body) = body {
            request = request.header(header::CONTENT_TYPE, "application/json");
            app.clone()
                .oneshot(request.body(Body::from(body.to_string())).unwrap())
                .await
                .unwrap()
        } else {
            app.clone()
                .oneshot(request.body(Body::empty()).unwrap())
                .await
                .unwrap()
        };
        let status = response.status();
        let bytes = to_bytes(response.into_body(), 1024 * 1024).await.unwrap();
        let value = if bytes.is_empty() {
            Value::Null
        } else {
            serde_json::from_slice(&bytes).unwrap()
        };
        (status, value)
    }

    #[tokio::test]
    async fn llm_config_routes_round_trip_and_never_echo_the_secret() {
        let directory = tempfile::tempdir().unwrap();
        let state = state(&directory);
        let app = router(state.clone());
        let (status, initial) = call(&app, Method::GET, "/api/v1/concierge/llm", None).await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(initial["configured"], false);
        assert_eq!(initial["has_api_key"], false);
        assert_eq!(initial["api_key_hint"], Value::Null);

        let secret = "sk-roundtrip-0123456789abcd";
        let (status, updated) = call(
            &app,
            Method::PUT,
            "/api/v1/concierge/llm",
            Some(json!({
                "provider": "openai_compatible",
                "base_url": "https://api.deepseek.com/v1/",
                "model": "DeepSeek-V4.1",
                "api_key": secret,
                "auto_dispatch_authorized_readonly": true,
            })),
        )
        .await;
        assert_eq!(status, StatusCode::OK, "{updated}");
        assert_eq!(updated["configured"], true);
        assert_eq!(updated["provider"], "openai_compatible");
        assert_eq!(updated["base_url"], "https://api.deepseek.com/v1");
        assert_eq!(updated["model"], "DeepSeek-V4.1");
        assert_eq!(updated["has_api_key"], true);
        assert_eq!(updated["api_key_hint"], "sk-...abcd");
        assert_eq!(updated["auto_dispatch_authorized_readonly"], true);
        assert!(!updated.to_string().contains(secret));

        let (status, fetched) = call(&app, Method::GET, "/api/v1/concierge/llm", None).await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(fetched["configured"], true);
        assert_eq!(fetched["api_key_hint"], "sk-...abcd");
        assert!(!fetched.to_string().contains(secret));

        // Secret file hygiene: trimmed content and 0600 mode.
        let secret_file = crate::llm_brain::secret_path(&directory.path().join("store"));
        assert_eq!(std::fs::read_to_string(&secret_file).unwrap(), secret);
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            assert_eq!(
                std::fs::metadata(&secret_file)
                    .unwrap()
                    .permissions()
                    .mode()
                    & 0o777,
                0o600
            );
        }
        // Neither SQLite settings nor audit evidence may contain the key.
        {
            let store = state.lock().unwrap();
            let settings = store
                .setting(crate::llm_brain::LLM_CONFIG_SETTING_KEY)
                .unwrap();
            assert!(!settings.contains(secret));
            let audits = store.audits(None).unwrap();
            let configured = audits
                .iter()
                .find(|row| row["action"] == "concierge_llm.configured")
                .expect("config audit event");
            let evidence = configured["evidence"].as_str().unwrap();
            assert!(!evidence.contains(secret));
            assert!(evidence.contains("\"has_api_key\":true"));
            assert!(store.verify_audit().unwrap());
        }
        // Omitted api_key keeps the stored secret; clearing removes it.
        let (status, kept) = call(
            &app,
            Method::PUT,
            "/api/v1/concierge/llm",
            Some(json!({"auto_dispatch_authorized_readonly": false})),
        )
        .await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(kept["has_api_key"], true);
        assert_eq!(kept["auto_dispatch_authorized_readonly"], false);
        assert!(secret_file.exists());
        let (status, cleared) = call(
            &app,
            Method::PUT,
            "/api/v1/concierge/llm",
            Some(json!({"clear_api_key": true})),
        )
        .await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(cleared["has_api_key"], false);
        assert_eq!(cleared["configured"], false);
        assert!(!secret_file.exists());

        // Validation rejects malformed provider/base_url/model and unknown fields.
        for bad in [
            json!({"provider": "other", "base_url": "https://x.test", "model": "m"}),
            json!({"provider": "openai_compatible", "base_url": "ftp://x.test", "model": "m"}),
            json!({"provider": "openai_compatible", "base_url": "https://x.test", "model": "a b"}),
            json!({"provider": "openai_compatible", "base_url": "https://x.test", "model": "m", "unexpected": 1}),
        ] {
            let (status, body) = call(
                &app,
                Method::PUT,
                "/api/v1/concierge/llm",
                Some(bad.clone()),
            )
            .await;
            assert_eq!(status, StatusCode::BAD_REQUEST, "{bad}: {body}");
        }
        // Remote base_url cannot be configured without a key.
        let (status, body) = call(
            &app,
            Method::PUT,
            "/api/v1/concierge/llm",
            Some(json!({
                "provider": "openai_compatible",
                "base_url": "https://api.example.com/v1",
                "model": "m",
            })),
        )
        .await;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{body}");
        // Loopback without a key is allowed (local servers / mocks).
        let (status, local) = call(
            &app,
            Method::PUT,
            "/api/v1/concierge/llm",
            Some(json!({
                "provider": "openai_compatible",
                "base_url": "http://127.0.0.1:9/v1",
                "model": "local-model",
            })),
        )
        .await;
        assert_eq!(status, StatusCode::OK, "{local}");
        assert_eq!(local["configured"], true);
        assert_eq!(local["has_api_key"], false);
        // Bootstrap reports live_llm=true once configured.
        let (status, bootstrap) = call(&app, Method::GET, "/api/v1/bootstrap", None).await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(bootstrap["capabilities"]["live_llm"], true);
    }

    #[tokio::test]
    async fn connection_test_endpoint_reports_latency_reply_and_sanitized_errors() {
        async fn mock_llm(axum::Json(body): axum::Json<Value>) -> axum::Json<Value> {
            let authorized = body.to_string().contains("Reply with OK");
            axum::Json(json!({
                "choices": [{"message": {"role": "assistant", "content": if authorized { "OK" } else { "unexpected" }}}],
            }))
        }
        async fn reject_llm() -> (StatusCode, axum::Json<Value>) {
            (
                StatusCode::UNAUTHORIZED,
                axum::Json(
                    json!({"error": {"message": "invalid key sk-leak-9876543210abcdef and sk-configured-key-123"}}),
                ),
            )
        }
        let failing = axum::Router::new().route("/v1/chat/completions", post(reject_llm));
        let failing_listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let failing_address = failing_listener.local_addr().unwrap();
        tokio::spawn(async move {
            axum::serve(failing_listener, failing).await.unwrap();
        });

        let directory = tempfile::tempdir().unwrap();
        let state = state(&directory);
        let app = router(state.clone());
        // Save a remote-looking config pointing at the failing loopback server.
        let secret = "sk-configured-key-123";
        let (status, _) = call(
            &app,
            Method::PUT,
            "/api/v1/concierge/llm",
            Some(json!({
                "provider": "openai_compatible",
                "base_url": format!("http://{failing_address}/v1"),
                "model": "failing-model",
                "api_key": secret,
            })),
        )
        .await;
        assert_eq!(status, StatusCode::OK);

        // Test using saved config falls back to the saved secret and redacts it.
        let (status, failed) = call(
            &app,
            Method::POST,
            "/api/v1/concierge/llm/test",
            Some(json!({})),
        )
        .await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(failed["ok"], false);
        assert_eq!(failed["provider"], "openai_compatible");
        assert_eq!(failed["model"], "failing-model");
        assert!(failed["latency_ms"].is_u64());
        assert!(!failed.to_string().contains(secret));
        assert!(!failed.to_string().contains("sk-leak-9876543210abcdef"));
        assert!(
            failed["error"].as_str().unwrap().contains("401"),
            "{failed}"
        );

        // Test an unsaved loopback config before saving.
        let mock = axum::Router::new().route("/v1/chat/completions", post(mock_llm));
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        tokio::spawn(async move {
            axum::serve(listener, mock).await.unwrap();
        });
        let (status, ok) = call(
            &app,
            Method::POST,
            "/api/v1/concierge/llm/test",
            Some(json!({
                "provider": "openai_compatible",
                "base_url": format!("http://{address}/v1"),
                "model": "mock-model",
                "api_key": "sk-unsaved-0123456789abcd",
            })),
        )
        .await;
        assert_eq!(status, StatusCode::OK, "{ok}");
        assert_eq!(ok["ok"], true);
        assert_eq!(ok["provider"], "openai_compatible");
        assert_eq!(ok["model"], "mock-model");
        assert!(ok["latency_ms"].is_u64());
        assert_eq!(ok["reply_preview"], "OK");
        assert!(!ok.to_string().contains("sk-unsaved-0123456789abcd"));
        // The unsaved config was not persisted.
        let (_, still) = call(&app, Method::GET, "/api/v1/concierge/llm", None).await;
        assert_eq!(still["model"], "failing-model");

        // Test request validation rejects malformed fields.
        let (status, _) = call(
            &app,
            Method::POST,
            "/api/v1/concierge/llm/test",
            Some(json!({"provider": "openai_compatible", "base_url": "ftp://x", "model": "m"})),
        )
        .await;
        assert_eq!(status, StatusCode::BAD_REQUEST);
    }
}
