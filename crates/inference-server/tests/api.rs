use std::str::FromStr;
use std::sync::Arc;

use axum::body::{Body, to_bytes};
use axum::http::{Request, StatusCode, header};
use axum::response::{IntoResponse, Response};
use axum::routing::post;
use inference_server::app::build_api;
use inference_server::crypto::MasterKey;
use inference_server::store::postgres::PostgresStore;
use inference_server::tokens::TokenStore;
use serde_json::{Value, json};
use sqlx::PgPool;
use sqlx::Row;
use sqlx::postgres::{PgConnectOptions, PgPoolOptions};
use tower::ServiceExt;
use uuid::Uuid;

async fn test_pool() -> PgPool {
    let url = std::env::var("DATABASE_URL")
        .unwrap_or_else(|_| "postgres://inference:inference@localhost:55432/inference".to_string());
    let admin = PgPoolOptions::new()
        .max_connections(1)
        .connect(&url)
        .await
        .expect("connect test database");
    let schema = format!("test_{}", Uuid::now_v7().simple());
    sqlx::query(sqlx::AssertSqlSafe(format!("create schema {schema}")))
        .execute(&admin)
        .await
        .expect("create test schema");
    let options = PgConnectOptions::from_str(&url)
        .expect("parse database url")
        .options([("search_path", schema.as_str())]);
    let pool = PgPoolOptions::new()
        .max_connections(5)
        .connect_with(options)
        .await
        .expect("connect test schema");
    sqlx::migrate!("./migrations/postgres")
        .run(&pool)
        .await
        .expect("run migrations");
    pool
}

async fn upstream() -> String {
    async fn chat() -> Response {
        let chunk = json!({
            "id": "chatcmpl-upstream",
            "object": "chat.completion.chunk",
            "created": 1,
            "model": "upstream-model",
            "choices": [{
                "index": 0,
                "delta": {"role": "assistant", "content": "pong"},
                "finish_reason": null
            }]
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
    tokio::spawn(async move {
        axum::serve(listener, app).await.unwrap();
    });
    format!("http://{address}/v1")
}

/// An upstream that emits reasoning aliases and tool calls.
async fn reasoning_upstream() -> String {
    async fn chat() -> Response {
        let chunk = json!({
            "id": "chatcmpl-upstream",
            "object": "chat.completion.chunk",
            "created": 1,
            "model": "upstream-model",
            "choices": [{
                "index": 0,
                "delta": {
                    "role": "assistant",
                    "content": "pong",
                    "reasoning_content": "plan",
                    "reasoning_details": [{"type": "reasoning.text", "text": "plan"}],
                    "tool_calls": [{
                        "index": 0,
                        "id": "call_1",
                        "type": "function",
                        "function": {"name": "weather", "arguments": "{\"city\":\"Paris\"}"}
                    }]
                },
                "finish_reason": "tool_calls"
            }]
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
    let app = axum::Router::new().route("/v1/chat/completions", post(chat));
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    tokio::spawn(async move {
        axum::serve(listener, app).await.unwrap();
    });
    format!("http://{address}/v1")
}

struct Seed {
    pool: PgPool,
    token: String,
}

async fn seed() -> Seed {
    let pool = test_pool().await;
    let upstream = upstream().await;
    let user_id = Uuid::now_v7();
    let provider_id = Uuid::now_v7();
    let deployment_id = Uuid::now_v7();
    sqlx::query("insert into users (id, email, name, role) values ($1, 'test@example.com', 'Test', 'admin')")
        .bind(user_id)
        .execute(&pool)
        .await
        .unwrap();
    sqlx::query(
        "insert into providers (id, name, kind, base_url) values ($1, 'fake', 'openai', $2)",
    )
    .bind(provider_id)
    .bind(&upstream)
    .execute(&pool)
    .await
    .unwrap();
    sqlx::query(
        "insert into virtual_models (id, name, capabilities, policy) values ('test-model', 'Test', $1, '{}'::jsonb)",
    )
    .bind(json!({"chat": true, "streaming": true, "embeddings": true}))
    .execute(&pool)
    .await
    .unwrap();
    sqlx::query(
        "insert into deployments (id, model_id, provider_id, upstream_model, capabilities) values ($1, 'test-model', $2, 'upstream-model', $3)",
    )
    .bind(deployment_id)
    .bind(provider_id)
    .bind(json!({"chat": true, "streaming": true, "embeddings": true}))
    .execute(&pool)
    .await
    .unwrap();

    let created = TokenStore::new(Arc::new(PostgresStore::new(pool.clone())))
        .create(
            user_id,
            "test",
            vec!["*".to_string()],
            None,
            "metadata",
            1.0,
            None,
        )
        .await
        .unwrap();
    Seed {
        pool,
        token: created.plaintext,
    }
}

#[tokio::test]
async fn end_to_end_chat_authenticates_routes_and_logs_usage() {
    let Seed { pool, token } = seed().await;
    let master_key = MasterKey::new([7u8; 32]);
    let (app, _engine, _inference) =
        build_api(Arc::new(PostgresStore::new(pool.clone())), &master_key)
            .await
            .unwrap();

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
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/v1/chat/completions")
                .header(header::CONTENT_TYPE, "application/json")
                .header(header::AUTHORIZATION, format!("Bearer {token}"))
                .body(Body::from(
                    json!({
                        "model": "test-model",
                        "messages": [{"role": "user", "content": "ping"}]
                    })
                    .to_string(),
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::OK);
    let bytes = to_bytes(response.into_body(), usize::MAX).await.unwrap();
    let body: Value = serde_json::from_slice(&bytes).unwrap();
    assert_eq!(body["choices"][0]["message"]["content"], "pong");
    assert_eq!(body["usage"]["total_tokens"], 7);

    let logs: i64 = sqlx::query_scalar("select count(*) from request_logs")
        .fetch_one(&pool)
        .await
        .unwrap();
    assert_eq!(logs, 1);
    let buckets: i64 = sqlx::query_scalar("select count(*) from usage_buckets")
        .fetch_one(&pool)
        .await
        .unwrap();
    assert_eq!(buckets, 1);
    let tokens: i64 = sqlx::query_scalar(
        "select sum(prompt_tokens + completion_tokens)::bigint from usage_buckets",
    )
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!(tokens, 7);
}

#[tokio::test]
async fn embeddings_are_proxied_and_logged() {
    let Seed { pool, token } = seed().await;
    let master_key = MasterKey::new([7u8; 32]);
    let (app, _engine, _inference) =
        build_api(Arc::new(PostgresStore::new(pool.clone())), &master_key)
            .await
            .unwrap();

    let response = app
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/v1/embeddings")
                .header(header::CONTENT_TYPE, "application/json")
                .header(header::AUTHORIZATION, format!("Bearer {token}"))
                .body(Body::from(
                    json!({"model": "test-model", "input": "hello"}).to_string(),
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::OK);
    let bytes = to_bytes(response.into_body(), usize::MAX).await.unwrap();
    let body: Value = serde_json::from_slice(&bytes).unwrap();
    assert_eq!(body["data"][0]["embedding"][1], 0.2);
    let logs: i64 = sqlx::query_scalar("select count(*) from request_logs")
        .fetch_one(&pool)
        .await
        .unwrap();
    assert_eq!(logs, 1);
}

#[tokio::test]
async fn missing_token_is_401() {
    let Seed { pool, .. } = seed().await;
    let master_key = MasterKey::new([7u8; 32]);
    let (app, _engine, _inference) =
        build_api(Arc::new(PostgresStore::new(pool.clone())), &master_key)
            .await
            .unwrap();
    let response = app
        .oneshot(
            Request::builder()
                .uri("/v1/models")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::UNAUTHORIZED);
}

#[tokio::test]
async fn batch_job_runs_to_completion_and_writes_output() {
    let Seed { pool, token } = seed().await;
    let master_key = MasterKey::new([7u8; 32]);
    let (app, _engine, inference) =
        build_api(Arc::new(PostgresStore::new(pool.clone())), &master_key)
            .await
            .unwrap();
    inference_server::batch::spawn_worker(Arc::new(PostgresStore::new(pool.clone())), inference);

    let jsonl = concat!(
        "{\"custom_id\":\"one\",\"method\":\"POST\",\"url\":\"/v1/chat/completions\",\"body\":{\"model\":\"test-model\",\"messages\":[{\"role\":\"user\",\"content\":\"ping\"}]}}\n",
        "{\"custom_id\":\"two\",\"method\":\"POST\",\"url\":\"/v1/embeddings\",\"body\":{\"model\":\"test-model\",\"input\":\"hello\"}}\n",
    );
    let boundary = "inference-router-test-boundary";
    let multipart = format!(
        "--{boundary}\r\nContent-Disposition: form-data; name=\"purpose\"\r\n\r\nbatch\r\n\
         --{boundary}\r\nContent-Disposition: form-data; name=\"file\"; filename=\"batch.jsonl\"\r\nContent-Type: application/jsonl\r\n\r\n{jsonl}\r\n\
         --{boundary}--\r\n"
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
    let input_file_id = file["id"].as_str().unwrap();

    let batch = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/v1/batches")
                .header(header::CONTENT_TYPE, "application/json")
                .header(header::AUTHORIZATION, format!("Bearer {token}"))
                .body(Body::from(
                    json!({
                        "input_file_id": input_file_id,
                        "endpoint": "/v1/chat/completions",
                        "completion_window": "24h"
                    })
                    .to_string(),
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(batch.status(), StatusCode::OK);
    let batch: Value =
        serde_json::from_slice(&to_bytes(batch.into_body(), usize::MAX).await.unwrap()).unwrap();
    let batch_id = batch["id"].as_str().unwrap().to_string();

    let mut finished = None;
    for _ in 0..100 {
        let response = app
            .clone()
            .oneshot(
                Request::builder()
                    .uri(format!("/v1/batches/{batch_id}"))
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
            finished = Some(value);
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(100)).await;
    }
    let finished = finished.expect("batch completed");
    assert_eq!(finished["request_counts"]["completed"], 2);
    let output_file = finished["output_file_id"].as_str().unwrap();
    let output = app
        .oneshot(
            Request::builder()
                .uri(format!("/v1/files/{output_file}/content"))
                .header(header::AUTHORIZATION, format!("Bearer {token}"))
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(output.status(), StatusCode::OK);
    let text = String::from_utf8(
        to_bytes(output.into_body(), usize::MAX)
            .await
            .unwrap()
            .to_vec(),
    )
    .unwrap();
    assert!(text.contains("\"custom_id\":\"one\""), "{text}");
    assert!(text.contains("\"custom_id\":\"two\""), "{text}");
    assert!(text.contains("pong"), "{text}");
}

#[tokio::test]
async fn logging_mode_can_be_changed_for_an_existing_token() {
    let Seed { pool, token: _ } = seed().await;
    let store: Arc<dyn inference_server::store::Store> = Arc::new(PostgresStore::new(pool.clone()));
    let master_key = MasterKey::new([11u8; 32]);
    let (app, _engine, _inference) = build_api(store.clone(), &master_key).await.unwrap();
    let user_id: Uuid = sqlx::query_scalar("select id from users limit 1")
        .fetch_one(&pool)
        .await
        .unwrap();
    let tokens = TokenStore::new(store.clone());
    let created = tokens
        .create(
            user_id,
            "logging",
            vec!["*".to_string()],
            None,
            "metadata",
            1.0,
            None,
        )
        .await
        .unwrap();
    let token = created.plaintext;
    let token_id = created.record.id;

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
                        "model": "test-model",
                        "messages": [{"role": "user", "content": "ping"}]
                    })
                    .to_string(),
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::OK);

    let logs = store.request_logs(user_id, 10).await.unwrap();
    assert_eq!(logs.len(), 1);
    assert!(!logs[0].has_bodies);
    let detail = store.request_log(logs[0].id).await.unwrap().unwrap();
    assert_eq!(detail.record.token_id, Some(token_id));
    assert!(detail.record.request_body.is_none());

    let updated = tokens
        .set_log_mode(user_id, token_id, "bodies")
        .await
        .unwrap()
        .unwrap();
    assert_eq!(updated.log_mode, "bodies");

    let response = app
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/v1/chat/completions")
                .header(header::CONTENT_TYPE, "application/json")
                .header(header::AUTHORIZATION, format!("Bearer {token}"))
                .body(Body::from(
                    json!({
                        "model": "test-model",
                        "messages": [{"role": "user", "content": "ping again"}]
                    })
                    .to_string(),
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::OK);

    let logs = store.request_logs(user_id, 10).await.unwrap();
    assert_eq!(logs.len(), 2);
    assert!(logs[0].has_bodies);
    let detail = store.request_log(logs[0].id).await.unwrap().unwrap();
    assert_eq!(
        detail.record.request_body.as_ref().unwrap()["model"],
        "test-model"
    );
    assert_eq!(
        detail.record.response_body.as_ref().unwrap()["choices"][0]["message"]["content"],
        "pong"
    );
}

#[tokio::test]
async fn streaming_body_logging_stores_reasoning_and_tool_calls() {
    let Seed { pool, token: _ } = seed().await;
    let upstream = reasoning_upstream().await;
    sqlx::query("update providers set base_url = $1")
        .bind(&upstream)
        .execute(&pool)
        .await
        .unwrap();
    let store = Arc::new(PostgresStore::new(pool.clone()));
    let master_key = MasterKey::new([6u8; 32]);
    let (app, _engine, _inference) = build_api(store.clone(), &master_key).await.unwrap();
    let user_id: Uuid = sqlx::query_scalar("select id from users limit 1")
        .fetch_one(&pool)
        .await
        .unwrap();
    let token = TokenStore::new(store)
        .create(
            user_id,
            "stream-bodies",
            vec!["*".to_string()],
            None,
            "bodies",
            1.0,
            None,
        )
        .await
        .unwrap()
        .plaintext;

    let response = app
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/v1/chat/completions")
                .header(header::CONTENT_TYPE, "application/json")
                .header(header::AUTHORIZATION, format!("Bearer {token}"))
                .body(Body::from(
                    json!({
                        "model": "test-model",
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
    assert!(sse.contains("weather"), "{sse}");

    let mut body = None;
    for _ in 0..100 {
        if let Some(row) = sqlx::query(
            "select response_body from request_logs where response_body is not null order by created_at desc limit 1",
        )
        .fetch_optional(&pool)
        .await
        .unwrap()
        {
            body = row.try_get("response_body").ok();
            if body.is_some() {
                break;
            }
        }
        tokio::time::sleep(std::time::Duration::from_millis(20)).await;
    }
    let body: Value = body.expect("streaming response body");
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
}

#[tokio::test]
async fn body_logging_is_opt_in_per_token() {
    let Seed { pool, token: _ } = seed().await;
    let master_key = MasterKey::new([7u8; 32]);
    let (app, _engine, _inference) =
        build_api(Arc::new(PostgresStore::new(pool.clone())), &master_key)
            .await
            .unwrap();
    let user_id: Uuid = sqlx::query_scalar("select id from users limit 1")
        .fetch_one(&pool)
        .await
        .unwrap();
    let token = TokenStore::new(Arc::new(PostgresStore::new(pool.clone())))
        .create(
            user_id,
            "bodies",
            vec!["*".to_string()],
            None,
            "bodies",
            1.0,
            None,
        )
        .await
        .unwrap()
        .plaintext;

    let response = app
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/v1/chat/completions")
                .header(header::CONTENT_TYPE, "application/json")
                .header(header::AUTHORIZATION, format!("Bearer {token}"))
                .body(Body::from(
                    json!({
                        "model": "test-model",
                        "messages": [{"role": "user", "content": "ping"}]
                    })
                    .to_string(),
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::OK);

    let row = sqlx::query(
        "select request_body, response_body from request_logs where request_body is not null order by created_at desc limit 1",
    )
    .fetch_one(&pool)
    .await
    .unwrap();
    let request: Value = row.try_get("request_body").unwrap();
    let response: Value = row.try_get("response_body").unwrap();
    assert_eq!(request["model"], "test-model");
    assert_eq!(response["choices"][0]["message"]["content"], "pong");
}
