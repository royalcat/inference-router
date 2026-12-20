use std::sync::Arc;

use axum::body::{Body, to_bytes};
use axum::http::{Request, StatusCode, header};
use axum::response::{IntoResponse, Response};
use axum::routing::post;
use inference_api::service::Limits;
use inference_router::client::media::MediaFetchOptions;
use inference_server::app::{build_api, build_api_with_live};
use inference_server::crypto::MasterKey;
use inference_server::live::LiveRequests;
use inference_server::store::turso::TursoStore;
use inference_server::store::{DeploymentRecord, ModelRecord, ProviderRecord, Store, UserRecord};
use inference_server::tokens::TokenStore;
use serde_json::{Value, json};
use tokio::sync::Notify;
use tower::ServiceExt;
use uuid::Uuid;

async fn upstream() -> String {
    async fn chat() -> Response {
        let chunk = json!({
            "id": "chatcmpl-upstream",
            "object": "chat.completion.chunk",
            "created": 1,
            "model": "upstream-model",
            "choices": [{"index": 0, "delta": {"role": "assistant", "content": "pong"}, "finish_reason": null}]
        });
        let usage = json!({
            "id": "chatcmpl-upstream",
            "object": "chat.completion.chunk",
            "created": 1,
            "model": "upstream-model",
            "choices": [],
            "usage": {"prompt_tokens": 5, "completion_tokens": 2, "total_tokens": 7}
        });
        let body = format!("data: {chunk}\n\ndata: {usage}\n\ndata: [DONE]\n\n");
        (
            StatusCode::OK,
            [(header::CONTENT_TYPE, "text/event-stream")],
            body,
        )
            .into_response()
    }
    async fn embeddings() -> Response {
        (
            StatusCode::OK,
            axum::Json(json!({
                "object": "list",
                "data": [{"object": "embedding", "index": 0, "embedding": [0.1, 0.2]}],
                "model": "upstream-model",
                "usage": {"prompt_tokens": 3, "total_tokens": 3}
            })),
        )
            .into_response()
    }
    let app = axum::Router::new()
        .route("/v1/chat/completions", post(chat))
        .route("/v1/embeddings", post(embeddings));
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    format!("http://{address}/v1")
}

/// An upstream that emits reasoning aliases, fragmented tool calls and usage.
async fn reasoning_upstream() -> String {
    async fn chat() -> Response {
        let chunks = [
            json!({
                "id": "chatcmpl-upstream",
                "object": "chat.completion.chunk",
                "created": 1,
                "model": "upstream-model",
                "choices": [{
                    "index": 0,
                    "delta": {"role": "assistant", "reasoning_content": "plan"},
                    "finish_reason": null
                }]
            }),
            json!({
                "id": "chatcmpl-upstream",
                "object": "chat.completion.chunk",
                "created": 1,
                "model": "upstream-model",
                "choices": [{
                    "index": 0,
                    "delta": {"reasoning_details": [{"type": "reasoning.text", "text": "plan"}]},
                    "finish_reason": null
                }]
            }),
            json!({
                "id": "chatcmpl-upstream",
                "object": "chat.completion.chunk",
                "created": 1,
                "model": "upstream-model",
                "choices": [{
                    "index": 0,
                    "delta": {"tool_calls": [{
                        "index": 0,
                        "id": "call_1",
                        "type": "function",
                        "function": {"name": "weather", "arguments": "{\"city\":"}
                    }]},
                    "finish_reason": null
                }]
            }),
            json!({
                "id": "chatcmpl-upstream",
                "object": "chat.completion.chunk",
                "created": 1,
                "model": "upstream-model",
                "choices": [{
                    "index": 0,
                    "delta": {"tool_calls": [{
                        "index": 0,
                        "function": {"arguments": "\"Paris\"}"}
                    }]},
                    "finish_reason": null
                }]
            }),
            json!({
                "id": "chatcmpl-upstream",
                "object": "chat.completion.chunk",
                "created": 1,
                "model": "upstream-model",
                "choices": [{
                    "index": 0,
                    "delta": {"content": "pong"},
                    "finish_reason": null
                }]
            }),
            json!({
                "id": "chatcmpl-upstream",
                "object": "chat.completion.chunk",
                "created": 1,
                "model": "upstream-model",
                "choices": [{
                    "index": 0,
                    "delta": {},
                    "finish_reason": "tool_calls"
                }]
            }),
            json!({
                "id": "chatcmpl-upstream",
                "object": "chat.completion.chunk",
                "created": 1,
                "model": "upstream-model",
                "choices": [],
                "usage": {"prompt_tokens": 5, "completion_tokens": 2, "total_tokens": 7}
            }),
        ];
        let mut body = String::new();
        for chunk in chunks {
            body.push_str(&format!("data: {chunk}\n\n"));
        }
        body.push_str("data: [DONE]\n\n");
        (
            StatusCode::OK,
            [(header::CONTENT_TYPE, "text/event-stream")],
            body,
        )
            .into_response()
    }
    let app = axum::Router::new().route("/v1/chat/completions", post(chat));
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    format!("http://{address}/v1")
}

/// An upstream whose chat handler reports when it was reached and waits for
/// the test to release the response.
async fn slow_upstream(started: Arc<Notify>, release: Arc<Notify>) -> String {
    let app = axum::Router::new().route(
        "/v1/chat/completions",
        post(move || {
            let started = started.clone();
            let release = release.clone();
            async move {
                started.notify_one();
                release.notified().await;
                let chunk = json!({
                    "id": "chatcmpl-upstream",
                    "object": "chat.completion.chunk",
                    "created": 1,
                    "model": "upstream-model",
                    "choices": [{"index": 0, "delta": {"role": "assistant", "content": "pong"}, "finish_reason": null}]
                });
                let usage = json!({
                    "id": "chatcmpl-upstream",
                    "object": "chat.completion.chunk",
                    "created": 1,
                    "model": "upstream-model",
                    "choices": [],
                    "usage": {"prompt_tokens": 5, "completion_tokens": 2, "total_tokens": 7}
                });
                let body = format!("data: {chunk}\n\ndata: {usage}\n\ndata: [DONE]\n\n");
                (
                    StatusCode::OK,
                    [(header::CONTENT_TYPE, "text/event-stream")],
                    body,
                )
                    .into_response()
            }
        }),
    );
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    format!("http://{address}/v1")
}

async fn seed(store: &Arc<dyn Store>) -> String {
    seed_at(store, upstream().await).await
}

async fn seed_at(store: &Arc<dyn Store>, upstream: String) -> String {
    let user_id = Uuid::now_v7();
    store
        .insert_user(&UserRecord {
            id: user_id,
            email: "turso@example.com".to_string(),
            name: "Turso".to_string(),
            role: "admin".to_string(),
            disabled: false,
            created_at: time::OffsetDateTime::now_utc(),
            last_login_at: None,
        })
        .await
        .unwrap();
    let provider_id = Uuid::now_v7();
    store
        .insert_provider(&ProviderRecord {
            id: provider_id,
            name: "fake".to_string(),
            kind: "openai".to_string(),
            base_url: upstream,
            api_key_ciphertext: None,
            headers: json!({}),
            timeout_ms: None,
            stream_idle_timeout_ms: None,
            enabled: true,
            inline_media: false,
            created_at: time::OffsetDateTime::now_utc(),
        })
        .await
        .unwrap();
    store
        .insert_model(&ModelRecord {
            id: "turso-model".to_string(),
            name: "Turso Model".to_string(),
            description: None,
            context_length: Some(8192),
            max_completion_tokens: None,
            pricing: None,
            capabilities: json!({"chat": true, "streaming": true, "embeddings": true}),
            supported_parameters: vec![],
            policy: json!({}),
            enabled: true,
            created_at: time::OffsetDateTime::now_utc(),
        })
        .await
        .unwrap();
    store
        .insert_deployment(&DeploymentRecord {
            id: Uuid::now_v7(),
            model_id: "turso-model".to_string(),
            provider_id,
            upstream_model: "upstream-model".to_string(),
            weight: 1,
            priority: 0,
            capabilities: json!({"chat": true, "streaming": true, "embeddings": true}),
            pricing: None,
            timeout_ms: None,
            enabled: true,
            created_at: time::OffsetDateTime::now_utc(),
        })
        .await
        .unwrap();
    TokenStore::new(store.clone())
        .create(
            user_id,
            "turso",
            vec!["*".to_string()],
            None,
            "bodies",
            1.0,
            None,
        )
        .await
        .unwrap()
        .plaintext
}

#[tokio::test]
async fn turso_backend_serves_and_logs_requests() {
    let path = format!("/tmp/opencode/turso-{}.db", Uuid::now_v7().simple());
    let _ = std::fs::remove_file(&path);
    let store: Arc<dyn Store> = Arc::new(TursoStore::open(&path).await.unwrap());
    store.migrate().await.unwrap();
    // Migrations must be safe to replay on an existing database.
    store.migrate().await.unwrap();
    let token = seed(&store).await;
    let master_key = MasterKey::new([9u8; 32]);
    let (app, _engine, _inference) = build_api(store.clone(), &master_key).await.unwrap();

    let models = app
        .clone()
        .oneshot(
            Request::builder()
                .uri("/v1/models")
                .header(header::AUTHORIZATION, format!("Bearer {token}"))
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(models.status(), StatusCode::OK);

    let response = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/v1/chat/completions")
                .header(header::CONTENT_TYPE, "application/json")
                .header(header::AUTHORIZATION, format!("Bearer {token}"))
                .body(Body::from(
                    json!({
                        "model": "turso-model",
                        "messages": [{"role": "user", "content": "ping"}]
                    })
                    .to_string(),
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::OK);
    let body: Value =
        serde_json::from_slice(&to_bytes(response.into_body(), usize::MAX).await.unwrap()).unwrap();
    assert_eq!(body["choices"][0]["message"]["content"], "pong");
    assert_eq!(body["usage"]["total_tokens"], 7);

    let user_id = store.list_users().await.unwrap()[0].id;
    let stats = store.dashboard_stats(Some(user_id)).await.unwrap();
    assert_eq!(stats.requests, 1);
    assert_eq!(stats.tokens, 7);
    let other = store.dashboard_stats(Some(Uuid::now_v7())).await.unwrap();
    assert_eq!(other.requests, 0);
    assert_eq!(other.tokens, 0);
    assert!(
        store
            .recent_requests(Some(Uuid::now_v7()), 10)
            .await
            .unwrap()
            .is_empty()
    );
    let global = store.dashboard_stats(None).await.unwrap();
    assert_eq!(global.requests, 1);
    let since = time::OffsetDateTime::now_utc() - time::Duration::days(1);
    let usage = store
        .usage_summary(
            since,
            inference_server::store::UsageGroup::Model,
            10,
            Some(user_id),
        )
        .await
        .unwrap();
    assert!(usage.iter().any(|row| row.key == "turso-model"));
    let other_usage = store
        .usage_summary(
            since,
            inference_server::store::UsageGroup::Model,
            10,
            Some(Uuid::now_v7()),
        )
        .await
        .unwrap();
    assert!(other_usage.is_empty());
    let logs = store.request_logs(user_id, 10).await.unwrap();
    assert_eq!(logs.len(), 1);
    assert_eq!(logs[0].model, "turso-model");
    let _ = std::fs::remove_file(&path);
}

#[tokio::test]
async fn live_requests_track_running_and_finished_calls() {
    let path = format!("/tmp/opencode/turso-live-{}.db", Uuid::now_v7().simple());
    let _ = std::fs::remove_file(&path);
    let store: Arc<dyn Store> = Arc::new(TursoStore::open(&path).await.unwrap());
    store.migrate().await.unwrap();

    let started = Arc::new(Notify::new());
    let release = Arc::new(Notify::new());
    let upstream = slow_upstream(started.clone(), release.clone()).await;
    let token = seed_at(&store, upstream).await;
    let live = Arc::new(LiveRequests::new());
    let (app, _engine, _inference) = build_api_with_live(
        store.clone(),
        &MasterKey::new([9u8; 32]),
        Limits::default(),
        MediaFetchOptions::default(),
        live.clone(),
    )
    .await
    .unwrap();
    let user_id = store.list_users().await.unwrap()[0].id;

    let request = tokio::spawn(async move {
        app.oneshot(
            Request::builder()
                .method("POST")
                .uri("/v1/chat/completions")
                .header(header::CONTENT_TYPE, "application/json")
                .header(header::AUTHORIZATION, format!("Bearer {token}"))
                .body(Body::from(
                    json!({
                        "model": "turso-model",
                        "messages": [{"role": "user", "content": "ping"}]
                    })
                    .to_string(),
                ))
                .unwrap(),
        )
        .await
        .unwrap()
    });

    started.notified().await;
    let running = live.snapshot(user_id);
    assert_eq!(running.len(), 1);
    assert_eq!(running[0].model, "turso-model");
    assert_eq!(running[0].operation, "chat");
    assert!(live.snapshot(Uuid::now_v7()).is_empty());

    release.notify_one();
    let response = request.await.unwrap();
    assert_eq!(response.status(), StatusCode::OK);
    let _ = to_bytes(response.into_body(), usize::MAX).await.unwrap();
    assert!(live.snapshot(user_id).is_empty());
    let logs = store.request_logs(user_id, 10).await.unwrap();
    assert_eq!(logs.len(), 1);
    assert_eq!(logs[0].model, "turso-model");
    let _ = std::fs::remove_file(&path);
}

#[tokio::test]
async fn turso_streaming_logs_reasoning_and_tool_calls() {
    let path = format!(
        "/tmp/opencode/turso-stream-body-{}.db",
        Uuid::now_v7().simple()
    );
    let _ = std::fs::remove_file(&path);
    let store: Arc<dyn Store> = Arc::new(TursoStore::open(&path).await.unwrap());
    store.migrate().await.unwrap();
    let token = seed_at(&store, reasoning_upstream().await).await;
    let master_key = MasterKey::new([12u8; 32]);
    let (app, _engine, _inference) = build_api(store.clone(), &master_key).await.unwrap();

    let response = app
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/v1/chat/completions")
                .header(header::CONTENT_TYPE, "application/json")
                .header(header::AUTHORIZATION, format!("Bearer {token}"))
                .body(Body::from(
                    json!({
                        "model": "turso-model",
                        "stream": true,
                        "messages": [{"role": "user", "content": "ping"}]
                    })
                    .to_string(),
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::OK);
    let sse = String::from_utf8(
        to_bytes(response.into_body(), usize::MAX)
            .await
            .unwrap()
            .to_vec(),
    )
    .unwrap();
    assert!(sse.contains("\"reasoning\":\"plan\""), "{sse}");
    assert!(sse.contains("\"reasoning_details\""), "{sse}");
    assert!(sse.contains("weather"), "{sse}");

    let user_id = store.list_users().await.unwrap()[0].id;
    let mut detail = None;
    for _ in 0..100 {
        if let Some(row) = store.request_logs(user_id, 10).await.unwrap().first()
            && let Some(candidate) = store.request_log(row.id).await.unwrap()
            && candidate.record.response_body.is_some()
        {
            detail = Some(candidate);
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(20)).await;
    }
    let body = detail
        .expect("streaming request log")
        .record
        .response_body
        .expect("streaming response body");
    assert_eq!(body["choices"][0]["message"]["content"], "pong");
    assert_eq!(body["choices"][0]["message"]["reasoning"], "plan");
    assert_eq!(
        body["choices"][0]["message"]["reasoning_details"][0]["type"],
        "reasoning.text"
    );
    assert_eq!(
        body["choices"][0]["message"]["tool_calls"][0]["function"]["name"],
        "weather"
    );
    assert_eq!(
        body["choices"][0]["message"]["tool_calls"][0]["function"]["arguments"],
        "{\"city\":\"Paris\"}"
    );
    assert_eq!(body["choices"][0]["finish_reason"], "tool_calls");
    assert_eq!(body["usage"]["total_tokens"], 7);
    let _ = std::fs::remove_file(&path);
}

#[tokio::test]
async fn turso_backend_changes_token_logging_mode() {
    let path = format!("/tmp/opencode/turso-logging-{}.db", Uuid::now_v7().simple());
    let _ = std::fs::remove_file(&path);
    let store: Arc<dyn Store> = Arc::new(TursoStore::open(&path).await.unwrap());
    store.migrate().await.unwrap();
    // Migrations must be safe to replay on an existing database.
    store.migrate().await.unwrap();
    let token = seed(&store).await;
    let user_id = store.list_users().await.unwrap()[0].id;
    let token_id = store.list_tokens(user_id).await.unwrap()[0].id;
    let master_key = MasterKey::new([10u8; 32]);
    let (app, _engine, _inference) = build_api(store.clone(), &master_key).await.unwrap();

    let chat = |app: axum::Router| {
        let token = token.clone();
        async move {
            app.oneshot(
                Request::builder()
                    .method("POST")
                    .uri("/v1/chat/completions")
                    .header(header::CONTENT_TYPE, "application/json")
                    .header(header::AUTHORIZATION, format!("Bearer {token}"))
                    .body(Body::from(
                        json!({
                            "model": "turso-model",
                            "messages": [{"role": "user", "content": "ping"}]
                        })
                        .to_string(),
                    ))
                    .unwrap(),
            )
            .await
            .unwrap()
        }
    };

    assert_eq!(chat(app.clone()).await.status(), StatusCode::OK);
    let logs = store.request_logs(user_id, 10).await.unwrap();
    assert_eq!(logs.len(), 1);
    assert!(logs[0].has_bodies);
    let detail = store.request_log(logs[0].id).await.unwrap().unwrap();
    assert_eq!(detail.record.token_id, Some(token_id));
    assert!(detail.record.request_body.is_some());

    store
        .set_token_log_mode(user_id, token_id, "off")
        .await
        .unwrap();
    assert_eq!(chat(app.clone()).await.status(), StatusCode::OK);
    assert_eq!(store.request_logs(user_id, 10).await.unwrap().len(), 1);

    store
        .set_token_log_mode(user_id, token_id, "metadata")
        .await
        .unwrap();
    assert_eq!(chat(app).await.status(), StatusCode::OK);
    let logs = store.request_logs(user_id, 10).await.unwrap();
    assert_eq!(logs.len(), 2);
    assert!(!logs[0].has_bodies);
    let detail = store.request_log(logs[0].id).await.unwrap().unwrap();
    assert!(detail.record.request_body.is_none());

    let _ = std::fs::remove_file(&path);
}

#[tokio::test]
async fn turso_backend_runs_batch_jobs() {
    let path = format!("/tmp/opencode/turso-batch-{}.db", Uuid::now_v7().simple());
    let _ = std::fs::remove_file(&path);
    let store: Arc<dyn Store> = Arc::new(TursoStore::open(&path).await.unwrap());
    store.migrate().await.unwrap();
    // Migrations must be safe to replay on an existing database.
    store.migrate().await.unwrap();
    let token = seed(&store).await;
    let master_key = MasterKey::new([9u8; 32]);
    let (app, _engine, inference) = build_api(store.clone(), &master_key).await.unwrap();
    inference_server::batch::spawn_worker(store.clone(), inference);

    let jsonl = "{\"custom_id\":\"one\",\"method\":\"POST\",\"url\":\"/v1/chat/completions\",\"body\":{\"model\":\"turso-model\",\"messages\":[{\"role\":\"user\",\"content\":\"ping\"}]}}\n";
    let boundary = "turso-boundary";
    let multipart = format!(
        "--{boundary}\r\nContent-Disposition: form-data; name=\"purpose\"\r\n\r\nbatch\r\n--{boundary}\r\nContent-Disposition: form-data; name=\"file\"; filename=\"batch.jsonl\"\r\nContent-Type: application/jsonl\r\n\r\n{jsonl}\r\n--{boundary}--\r\n"
    );
    let file = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/v1/files")
                .header(header::AUTHORIZATION, format!("Bearer {token}"))
                .header(
                    header::CONTENT_TYPE,
                    format!("multipart/form-data; boundary={boundary}"),
                )
                .body(Body::from(multipart))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(file.status(), StatusCode::OK);
    let file: Value =
        serde_json::from_slice(&to_bytes(file.into_body(), usize::MAX).await.unwrap()).unwrap();
    let input = file["id"].as_str().unwrap();

    let batch = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/v1/batches")
                .header(header::CONTENT_TYPE, "application/json")
                .header(header::AUTHORIZATION, format!("Bearer {token}"))
                .body(Body::from(json!({"input_file_id": input, "endpoint": "/v1/chat/completions", "completion_window": "24h"}).to_string()))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(batch.status(), StatusCode::OK);
    let batch: Value =
        serde_json::from_slice(&to_bytes(batch.into_body(), usize::MAX).await.unwrap()).unwrap();
    let id = batch["id"].as_str().unwrap().to_string();

    let mut completed = None;
    for _ in 0..100 {
        let response = app
            .clone()
            .oneshot(
                Request::builder()
                    .uri(format!("/v1/batches/{id}"))
                    .header(header::AUTHORIZATION, format!("Bearer {token}"))
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        let value: Value =
            serde_json::from_slice(&to_bytes(response.into_body(), usize::MAX).await.unwrap())
                .unwrap();
        if value["status"] == "completed" {
            completed = Some(value);
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(100)).await;
    }
    assert!(completed.is_some(), "batch did not complete");
    let _ = std::fs::remove_file(&path);
}

#[tokio::test]
async fn turso_management_token_and_catalog_crud() {
    use inference_server::manage::tokens::{ManagementTokenStore, SCOPE_READ, SCOPE_WRITE};

    let path = format!("/tmp/opencode/turso-manage-{}.db", Uuid::now_v7().simple());
    let _ = std::fs::remove_file(&path);
    let store: Arc<dyn Store> = Arc::new(TursoStore::open(&path).await.unwrap());
    store.migrate().await.unwrap();

    let user_id = Uuid::now_v7();
    store
        .insert_user(&UserRecord {
            id: user_id,
            email: "manage@example.com".to_string(),
            name: "Manage".to_string(),
            role: "admin".to_string(),
            disabled: false,
            created_at: time::OffsetDateTime::now_utc(),
            last_login_at: None,
        })
        .await
        .unwrap();

    let tokens = ManagementTokenStore::new(store.clone());
    let created = tokens
        .create(
            user_id,
            "test",
            vec![SCOPE_READ.to_string(), SCOPE_WRITE.to_string()],
            None,
        )
        .await
        .unwrap();
    assert_eq!(tokens.list(None).await.unwrap().len(), 1);
    let auth = tokens
        .authenticate(&created.plaintext)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(auth.user_id, user_id);
    assert_eq!(auth.role, "admin");
    assert!(tokens.authenticate("sk-mg-wrong").await.unwrap().is_none());
    tokens.revoke(created.record.id).await.unwrap();
    assert!(
        tokens
            .authenticate(&created.plaintext)
            .await
            .unwrap()
            .is_none()
    );

    let provider = ProviderRecord {
        id: Uuid::now_v7(),
        name: "p".to_string(),
        kind: "openai".to_string(),
        base_url: "http://127.0.0.1:9/v1".to_string(),
        api_key_ciphertext: None,
        headers: json!({}),
        timeout_ms: None,
        stream_idle_timeout_ms: Some(120_000),
        enabled: true,
        inline_media: false,
        created_at: time::OffsetDateTime::now_utc(),
    };
    store.insert_provider(&provider).await.unwrap();
    let mut fetched = store.get_provider(provider.id).await.unwrap().unwrap();
    assert_eq!(fetched.stream_idle_timeout_ms, Some(120_000));
    fetched.name = "renamed".to_string();
    fetched.inline_media = true;
    fetched.stream_idle_timeout_ms = Some(0);
    store.update_provider(&fetched).await.unwrap();
    let fetched = store.get_provider(provider.id).await.unwrap().unwrap();
    assert_eq!(fetched.name, "renamed");
    assert!(fetched.inline_media);
    assert_eq!(fetched.stream_idle_timeout_ms, Some(0));
    store.delete_provider(provider.id).await.unwrap();

    let model = ModelRecord {
        id: "m".to_string(),
        name: "M".to_string(),
        description: None,
        context_length: None,
        max_completion_tokens: None,
        pricing: None,
        capabilities: json!({"chat": true}),
        supported_parameters: vec![],
        policy: json!({}),
        enabled: true,
        created_at: time::OffsetDateTime::now_utc(),
    };
    store.insert_model(&model).await.unwrap();
    let mut fetched = store.get_model("m").await.unwrap().unwrap();
    fetched.name = "M2".to_string();
    store.update_model(&fetched).await.unwrap();
    assert_eq!(store.get_model("m").await.unwrap().unwrap().name, "M2");
    store.delete_model("m").await.unwrap();

    store
        .audit(
            Some(user_id),
            "test.action",
            Some("target"),
            Some(&json!({"ok": true})),
        )
        .await
        .unwrap();
    let audit = store.recent_audit(10, 0).await.unwrap();
    assert!(audit.iter().any(|row| row.action == "test.action"));
    assert!(
        store
            .list_users()
            .await
            .unwrap()
            .iter()
            .any(|u| u.id == user_id)
    );

    let requests = store
        .request_logs_filtered(&inference_server::store::RequestLogFilter {
            limit: 10,
            offset: 0,
            model: Some("m".to_string()),
            ..Default::default()
        })
        .await
        .unwrap();
    assert!(requests.is_empty());
    let usage = store
        .usage_summary(
            time::OffsetDateTime::now_utc() - time::Duration::days(1),
            inference_server::store::UsageGroup::Model,
            10,
            None,
        )
        .await
        .unwrap();
    assert!(usage.is_empty());

    let _ = std::fs::remove_file(&path);
}
