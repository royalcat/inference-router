use std::sync::Arc;

use axum::body::{Body, to_bytes};
use axum::http::{Request, StatusCode, header};
use inference_server::app::build_api;
use inference_server::config::Config;
use inference_server::crypto::MasterKey;
use inference_server::manage::api::{ManageState, router as manage_router};
use inference_server::manage::auth::ManageAuth;
use inference_server::manage::service::ControlPlane;
use inference_server::manage::tokens::{ManagementTokenStore, SCOPE_READ};
use inference_server::mcp::{McpState, router as mcp_router};
use inference_server::store::postgres::PostgresStore;
use inference_server::store::{ApiTokenRecord, Store, UserRecord};
use inference_server::tokens::TokenStore;
use serde_json::{Value, json};
use sqlx::PgPool;
use sqlx::postgres::{PgConnectOptions, PgPoolOptions};
use std::str::FromStr;
use time::OffsetDateTime;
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
    let schema = format!("manage_{}", Uuid::now_v7().simple());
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

fn config(database_url: &str) -> Arc<Config> {
    Arc::new(Config {
        database_url: database_url.to_string(),
        db_backend: Some("postgres".to_string()),
        bind: "127.0.0.1:18080".parse().unwrap(),
        master_key: [7u8; 32],
        admin_emails: vec!["admin@example.com".to_string()],
        public_url: Some("https://router.example.com".to_string()),
        oidc: None,
        manage_enabled: true,
        mcp_enabled: true,
        mcp_allowed_hosts: vec!["localhost".to_string()],
        mcp_allowed_origins: Vec::new(),
        request_timeout_secs: None,
        stream_idle_timeout_secs: None,
        max_body_bytes: None,
        files_max_body_bytes: None,
        media_fetch_allow_private: false,
    })
}

async fn seed_user(store: &Arc<dyn Store>, email: &str, role: &str) -> Uuid {
    let id = Uuid::now_v7();
    store
        .insert_user(&UserRecord {
            id,
            email: email.to_string(),
            name: email.to_string(),
            role: role.to_string(),
            disabled: false,
            created_at: OffsetDateTime::now_utc(),
            last_login_at: None,
        })
        .await
        .unwrap();
    id
}

struct Fixture {
    app: axum::Router,
    mcp: axum::Router,
    store: Arc<dyn Store>,
    admin_id: Uuid,
    admin_token: String,
}

async fn fixture() -> Fixture {
    let pool = test_pool().await;
    let store: Arc<dyn Store> = Arc::new(PostgresStore::new(pool));
    let admin_id = seed_user(&store, "admin@example.com", "admin").await;
    let cfg = config("postgres://inference:inference@localhost:55432/inference");
    let master = MasterKey::new([7u8; 32]);
    let (_api, engine, _service) = build_api(store.clone(), &master).await.unwrap();
    let control = ControlPlane::new(store.clone(), master.clone(), engine, cfg.clone());
    let auth = ManageAuth::new(store.clone(), None);
    let app = manage_router(ManageState {
        control: control.clone(),
        auth: auth.clone(),
    });
    let mcp = mcp_router(McpState {
        control,
        auth,
        config: cfg.clone(),
    });
    let token = ManagementTokenStore::new(store.clone())
        .create(
            admin_id,
            "test",
            vec!["manage:read".to_string(), "manage:write".to_string()],
            None,
        )
        .await
        .unwrap()
        .plaintext;
    Fixture {
        app,
        mcp,
        store,
        admin_id,
        admin_token: token,
    }
}

fn auth_request(method: &str, uri: &str, token: &str, body: Option<Value>) -> Request<Body> {
    let mut request = Request::builder()
        .method(method)
        .uri(uri)
        .header(header::AUTHORIZATION, format!("Bearer {token}"));
    if body.is_some() {
        request = request.header(header::CONTENT_TYPE, "application/json");
    }
    request
        .body(
            body.map(|value| Body::from(value.to_string()))
                .unwrap_or_default(),
        )
        .unwrap()
}

async fn body_json(response: axum::response::Response) -> Value {
    let bytes = to_bytes(response.into_body(), 10 * 1024 * 1024)
        .await
        .unwrap();
    serde_json::from_slice(&bytes).unwrap_or(Value::Null)
}

#[tokio::test]
async fn management_token_auth_and_crud() {
    let f = fixture().await;

    let response = f
        .app
        .clone()
        .oneshot(auth_request(
            "GET",
            "/manage/v1/status",
            &f.admin_token,
            None,
        ))
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::OK);
    let body = body_json(response).await;
    assert_eq!(body["data"]["database"], "postgres");
    assert_eq!(body["data"]["counts"]["users"], 1);

    let response = f
        .app
        .clone()
        .oneshot(
            Request::builder()
                .method("GET")
                .uri("/manage/v1/status")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::UNAUTHORIZED);

    let response = f
        .app
        .clone()
        .oneshot(auth_request(
            "POST",
            "/manage/v1/providers",
            &f.admin_token,
            Some(json!({
                "name": "fake",
                "kind": "openai",
                "base_url": "http://127.0.0.1:9/v1",
                "stream_idle_timeout_ms": 120000
            })),
        ))
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::OK, "{:?}", response);
    let body = body_json(response).await;
    let provider_id = body["data"]["id"].as_str().unwrap().to_string();
    assert_eq!(body["data"]["name"], "fake");
    assert_eq!(body["data"]["inline_media"], false);
    assert_eq!(body["data"]["stream_idle_timeout_ms"], 120000);
    assert!(body["data"].get("api_key_ciphertext").is_none());

    let response = f
        .app
        .clone()
        .oneshot(auth_request(
            "PATCH",
            &format!("/manage/v1/providers/{provider_id}"),
            &f.admin_token,
            Some(json!({"inline_media": true, "stream_idle_timeout_ms": 0})),
        ))
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::OK);
    let body = body_json(response).await;
    assert_eq!(body["data"]["inline_media"], true);
    assert_eq!(body["data"]["stream_idle_timeout_ms"], 0);

    let response = f
        .app
        .clone()
        .oneshot(auth_request(
            "PATCH",
            &format!("/manage/v1/providers/{provider_id}"),
            &f.admin_token,
            Some(json!({"clear_stream_idle_timeout": true})),
        ))
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::OK);
    let body = body_json(response).await;
    assert!(body["data"]["stream_idle_timeout_ms"].is_null());

    let response = f
        .app
        .clone()
        .oneshot(auth_request(
            "POST",
            "/manage/v1/models",
            &f.admin_token,
            Some(json!({
                "id": "rocket/gemma",
                "name": "Gemma",
                "capabilities": {"chat": true, "streaming": true}
            })),
        ))
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::OK);
    let body = body_json(response).await;
    assert_eq!(body["data"]["id"], "rocket/gemma");
    assert_eq!(body["data"]["capabilities"]["chat"], true);

    let response = f
        .app
        .clone()
        .oneshot(auth_request(
            "POST",
            "/manage/v1/deployments",
            &f.admin_token,
            Some(json!({
                "model_id": "rocket/gemma",
                "provider_id": provider_id,
                "upstream_model": "gemma-2"
            })),
        ))
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::OK);
    let body = body_json(response).await;
    assert_eq!(body["data"]["model_id"], "rocket/gemma");
    assert_eq!(body["data"]["provider"], "fake");

    let response = f
        .app
        .clone()
        .oneshot(auth_request(
            "GET",
            "/manage/v1/models/rocket%2Fgemma",
            &f.admin_token,
            None,
        ))
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::OK);
    let body = body_json(response).await;
    assert_eq!(body["data"]["deployments"], 1);

    let response = f
        .app
        .clone()
        .oneshot(auth_request(
            "POST",
            "/manage/v1/tokens",
            &f.admin_token,
            Some(json!({"name": "inference", "log_mode": "metadata"})),
        ))
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::OK);
    let body = body_json(response).await;
    let inference_token = body["token"].as_str().unwrap().to_string();
    let inference_id = body["data"]["id"].as_str().unwrap().to_string();
    assert!(inference_token.starts_with("sk-ir-"));
    assert_eq!(body["data"]["name"], "inference");

    let response = f
        .app
        .clone()
        .oneshot(auth_request(
            "PATCH",
            &format!("/manage/v1/tokens/{inference_id}"),
            &f.admin_token,
            Some(json!({"log_mode": "bodies"})),
        ))
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::OK);
    let body = body_json(response).await;
    assert_eq!(body["data"]["log_mode"], "bodies");

    let response = f
        .app
        .clone()
        .oneshot(auth_request(
            "PATCH",
            &format!("/manage/v1/tokens/{inference_id}"),
            &f.admin_token,
            Some(json!({"log_mode": "invalid"})),
        ))
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::BAD_REQUEST);

    let response = f
        .app
        .clone()
        .oneshot(auth_request(
            "POST",
            &format!("/manage/v1/tokens/{inference_id}/revoke"),
            &f.admin_token,
            None,
        ))
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::NO_CONTENT);

    let response = f
        .app
        .clone()
        .oneshot(auth_request(
            "POST",
            "/manage/v1/management-tokens",
            &f.admin_token,
            Some(json!({"name": "api-created", "expires_days": 1})),
        ))
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::OK);
    let body = body_json(response).await;
    let management_token = body["token"].as_str().unwrap().to_string();
    let management_id = body["data"]["id"].as_str().unwrap().to_string();
    assert!(management_token.starts_with("sk-mg-"));
    let response = f
        .app
        .clone()
        .oneshot(auth_request(
            "POST",
            &format!("/manage/v1/management-tokens/{management_id}/revoke"),
            &f.admin_token,
            None,
        ))
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::NO_CONTENT);

    let response = f
        .app
        .clone()
        .oneshot(auth_request(
            "DELETE",
            &format!("/manage/v1/providers/{provider_id}"),
            &f.admin_token,
            None,
        ))
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::CONFLICT);

    let audit = f.store.recent_audit(20, 0).await.unwrap();
    assert!(audit.iter().any(|row| row.action == "provider.created"));
    assert!(audit.iter().any(|row| row.action == "model.created"));
    assert!(audit.iter().any(|row| row.action == "deployment.created"));

    for path in [
        "/manage/v1/requests?limit=5",
        "/manage/v1/usage?since=24h&group_by=model",
        "/manage/v1/audit?limit=5",
        "/manage/v1/users",
        "/manage/v1/batches",
        "/manage/v1/management-tokens",
    ] {
        let response = f
            .app
            .clone()
            .oneshot(auth_request("GET", path, &f.admin_token, None))
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::OK, "{path}");
    }
}

#[tokio::test]
async fn last_admin_cannot_be_demoted() {
    let f = fixture().await;
    let response = f
        .app
        .clone()
        .oneshot(auth_request(
            "PATCH",
            &format!("/manage/v1/users/{}", f.admin_id),
            &f.admin_token,
            Some(json!({"role": "user"})),
        ))
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::CONFLICT);
}

#[tokio::test]
async fn read_only_and_non_admin_tokens_are_rejected() {
    let f = fixture().await;
    let read_only = ManagementTokenStore::new(f.store.clone())
        .create(f.admin_id, "read", vec![SCOPE_READ.to_string()], None)
        .await
        .unwrap()
        .plaintext;

    let response = f
        .app
        .clone()
        .oneshot(auth_request(
            "GET",
            "/manage/v1/providers",
            &read_only,
            None,
        ))
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::OK);

    let response = f
        .app
        .clone()
        .oneshot(auth_request(
            "POST",
            "/manage/v1/providers",
            &read_only,
            Some(json!({
                "name": "nope",
                "kind": "openai",
                "base_url": "http://127.0.0.1:9/v1"
            })),
        ))
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::FORBIDDEN);

    let user_id = seed_user(&f.store, "user@example.com", "user").await;
    let user_token = ManagementTokenStore::new(f.store.clone())
        .create(user_id, "user", vec![SCOPE_READ.to_string()], None)
        .await
        .unwrap()
        .plaintext;
    let response = f
        .app
        .clone()
        .oneshot(auth_request("GET", "/manage/v1/status", &user_token, None))
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::FORBIDDEN);
}

#[tokio::test]
async fn revoked_token_is_rejected() {
    let f = fixture().await;
    let tokens = ManagementTokenStore::new(f.store.clone());
    let created = tokens
        .create(f.admin_id, "short", vec![SCOPE_READ.to_string()], None)
        .await
        .unwrap();
    tokens.revoke(created.record.id).await.unwrap();
    let response = f
        .app
        .clone()
        .oneshot(auth_request(
            "GET",
            "/manage/v1/status",
            &created.plaintext,
            None,
        ))
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::UNAUTHORIZED);
}

#[tokio::test]
async fn token_lists_hide_old_revocations() {
    let f = fixture().await;
    let tokens = TokenStore::new(f.store.clone());
    let recent = tokens
        .create(
            f.admin_id,
            "recent-revoked",
            vec!["*".to_string()],
            None,
            "metadata",
            1.0,
            None,
        )
        .await
        .unwrap();
    tokens.revoke(f.admin_id, recent.record.id).await.unwrap();

    let now = OffsetDateTime::now_utc();
    let old = ApiTokenRecord {
        id: Uuid::now_v7(),
        user_id: f.admin_id,
        name: "old-revoked".to_string(),
        prefix: "sk-ir-oldrevok".to_string(),
        scopes: vec!["*".to_string()],
        allowed_models: None,
        log_mode: "metadata".to_string(),
        sample_rate: 1.0,
        expires_at: None,
        last_used_at: None,
        created_at: now - time::Duration::hours(30),
        revoked_at: Some(now - time::Duration::hours(13)),
    };
    f.store
        .insert_token(&old, b"old-revoked-hash")
        .await
        .unwrap();

    let response = f
        .app
        .clone()
        .oneshot(auth_request(
            "GET",
            "/manage/v1/tokens",
            &f.admin_token,
            None,
        ))
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::OK);
    let body = body_json(response).await;
    let names: Vec<&str> = body["data"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|token| token["name"].as_str())
        .collect();
    assert!(names.contains(&"recent-revoked"), "{names:?}");
    assert!(!names.contains(&"old-revoked"), "{names:?}");

    let call = json!({
        "jsonrpc": "2.0",
        "id": 41,
        "method": "tools/call",
        "params": {
            "name": "list_api_tokens",
            "arguments": {},
            "_meta": {
                "io.modelcontextprotocol/protocolVersion": "2026-07-28",
                "io.modelcontextprotocol/clientInfo": {"name": "test", "version": "1"},
                "io.modelcontextprotocol/clientCapabilities": {}
            }
        }
    });
    let response = f
        .mcp
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/mcp")
                .header(header::ACCEPT, "application/json, text/event-stream")
                .header(header::CONTENT_TYPE, "application/json")
                .header("host", "localhost")
                .header("mcp-protocol-version", "2026-07-28")
                .header("mcp-method", "tools/call")
                .header("mcp-name", "list_api_tokens")
                .header(header::AUTHORIZATION, format!("Bearer {}", f.admin_token))
                .body(Body::from(call.to_string()))
                .unwrap(),
        )
        .await
        .unwrap();
    let status = response.status();
    let text = String::from_utf8(
        to_bytes(response.into_body(), 10 * 1024 * 1024)
            .await
            .unwrap()
            .to_vec(),
    )
    .unwrap();
    assert_eq!(status, StatusCode::OK, "{text}");
    assert!(text.contains("recent-revoked"), "{text}");
    assert!(!text.contains("old-revoked"), "{text}");
}

#[tokio::test]
async fn mcp_requires_auth_and_lists_tools() {
    let f = fixture().await;
    let init = json!({
        "jsonrpc": "2.0",
        "id": 1,
        "method": "initialize",
        "params": {
            "protocolVersion": "2026-07-28",
            "capabilities": {},
            "clientInfo": {"name": "test", "version": "1"}
        }
    });

    let response = f
        .mcp
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/mcp")
                .header(header::ACCEPT, "application/json, text/event-stream")
                .header(header::CONTENT_TYPE, "application/json")
                .header("mcp-protocol-version", "2026-07-28")
                .body(Body::from(init.to_string()))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::UNAUTHORIZED);
    assert!(
        response
            .headers()
            .get(header::WWW_AUTHENTICATE)
            .unwrap()
            .to_str()
            .unwrap()
            .contains("resource_metadata")
    );

    let response = f
        .mcp
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/mcp")
                .header(header::ACCEPT, "application/json, text/event-stream")
                .header(header::CONTENT_TYPE, "application/json")
                .header("host", "localhost")
                .header("mcp-protocol-version", "2026-07-28")
                .header(header::AUTHORIZATION, format!("Bearer {}", f.admin_token))
                .body(Body::from(init.to_string()))
                .unwrap(),
        )
        .await
        .unwrap();
    let status = response.status();
    let text = String::from_utf8(
        to_bytes(response.into_body(), 10 * 1024 * 1024)
            .await
            .unwrap()
            .to_vec(),
    )
    .unwrap();
    assert_eq!(status, StatusCode::OK, "{text}");
    assert!(text.contains("protocolVersion"), "{text}");

    let list = json!({
        "jsonrpc": "2.0",
        "id": 2,
        "method": "tools/list",
        "params": {
            "_meta": {
                "io.modelcontextprotocol/protocolVersion": "2026-07-28",
                "io.modelcontextprotocol/clientInfo": {"name": "test", "version": "1"},
                "io.modelcontextprotocol/clientCapabilities": {}
            }
        }
    });
    let response = f
        .mcp
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/mcp")
                .header(header::ACCEPT, "application/json, text/event-stream")
                .header(header::CONTENT_TYPE, "application/json")
                .header("host", "localhost")
                .header("mcp-protocol-version", "2026-07-28")
                .header("mcp-method", "tools/list")
                .header(header::AUTHORIZATION, format!("Bearer {}", f.admin_token))
                .body(Body::from(list.to_string()))
                .unwrap(),
        )
        .await
        .unwrap();
    let status = response.status();
    let text = String::from_utf8(
        to_bytes(response.into_body(), 10 * 1024 * 1024)
            .await
            .unwrap()
            .to_vec(),
    )
    .unwrap();
    assert_eq!(status, StatusCode::OK, "{text}");
    assert!(text.contains("list_providers"), "{text}");
    assert!(text.contains("create_provider"), "{text}");
    assert!(text.contains("set_api_token_logging"), "{text}");
    assert!(!text.contains("create_management_token"), "{text}");
    assert!(!text.contains("revoke_management_token"), "{text}");

    let call = json!({
        "jsonrpc": "2.0",
        "id": 3,
        "method": "tools/call",
        "params": {
            "name": "get_status",
            "arguments": {},
            "_meta": {
                "io.modelcontextprotocol/protocolVersion": "2026-07-28",
                "io.modelcontextprotocol/clientInfo": {"name": "test", "version": "1"},
                "io.modelcontextprotocol/clientCapabilities": {}
            }
        }
    });
    let response = f
        .mcp
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/mcp")
                .header(header::ACCEPT, "application/json, text/event-stream")
                .header(header::CONTENT_TYPE, "application/json")
                .header("host", "localhost")
                .header("mcp-protocol-version", "2026-07-28")
                .header("mcp-method", "tools/call")
                .header("mcp-name", "get_status")
                .header(header::AUTHORIZATION, format!("Bearer {}", f.admin_token))
                .body(Body::from(call.to_string()))
                .unwrap(),
        )
        .await
        .unwrap();
    let status = response.status();
    let text = String::from_utf8(
        to_bytes(response.into_body(), 10 * 1024 * 1024)
            .await
            .unwrap()
            .to_vec(),
    )
    .unwrap();
    assert_eq!(status, StatusCode::OK, "{text}");
    assert!(text.contains("postgres"), "{text}");

    let inference = TokenStore::new(f.store.clone())
        .create(
            f.admin_id,
            "mcp-logging",
            vec!["*".to_string()],
            None,
            "metadata",
            1.0,
            None,
        )
        .await
        .unwrap();
    let call = json!({
        "jsonrpc": "2.0",
        "id": 5,
        "method": "tools/call",
        "params": {
            "name": "set_api_token_logging",
            "arguments": {
                "id": inference.record.id,
                "log_mode": "bodies"
            },
            "_meta": {
                "io.modelcontextprotocol/protocolVersion": "2026-07-28",
                "io.modelcontextprotocol/clientInfo": {"name": "test", "version": "1"},
                "io.modelcontextprotocol/clientCapabilities": {}
            }
        }
    });
    let response = f
        .mcp
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/mcp")
                .header(header::ACCEPT, "application/json, text/event-stream")
                .header(header::CONTENT_TYPE, "application/json")
                .header("host", "localhost")
                .header("mcp-protocol-version", "2026-07-28")
                .header("mcp-method", "tools/call")
                .header("mcp-name", "set_api_token_logging")
                .header(header::AUTHORIZATION, format!("Bearer {}", f.admin_token))
                .body(Body::from(call.to_string()))
                .unwrap(),
        )
        .await
        .unwrap();
    let status = response.status();
    let text = String::from_utf8(
        to_bytes(response.into_body(), 10 * 1024 * 1024)
            .await
            .unwrap()
            .to_vec(),
    )
    .unwrap();
    assert_eq!(status, StatusCode::OK, "{text}");
    assert!(text.contains("bodies"), "{text}");

    let call = json!({
        "jsonrpc": "2.0",
        "id": 4,
        "method": "tools/call",
        "params": {
            "name": "create_provider",
            "arguments": {
                "name": "via-mcp",
                "kind": "openai",
                "base_url": "http://127.0.0.1:9/v1"
            },
            "_meta": {
                "io.modelcontextprotocol/protocolVersion": "2026-07-28",
                "io.modelcontextprotocol/clientInfo": {"name": "test", "version": "1"},
                "io.modelcontextprotocol/clientCapabilities": {}
            }
        }
    });
    let response = f
        .mcp
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/mcp")
                .header(header::ACCEPT, "application/json, text/event-stream")
                .header(header::CONTENT_TYPE, "application/json")
                .header("host", "localhost")
                .header("mcp-protocol-version", "2026-07-28")
                .header("mcp-method", "tools/call")
                .header("mcp-name", "create_provider")
                .header(header::AUTHORIZATION, format!("Bearer {}", f.admin_token))
                .body(Body::from(call.to_string()))
                .unwrap(),
        )
        .await
        .unwrap();
    let status = response.status();
    let text = String::from_utf8(
        to_bytes(response.into_body(), 10 * 1024 * 1024)
            .await
            .unwrap()
            .to_vec(),
    )
    .unwrap();
    assert_eq!(status, StatusCode::OK, "{text}");
    assert!(text.contains("via-mcp"), "{text}");

    let response = f
        .app
        .clone()
        .oneshot(auth_request(
            "GET",
            "/manage/v1/providers",
            &f.admin_token,
            None,
        ))
        .await
        .unwrap();
    let providers = body_json(response).await;
    assert!(
        providers["data"]
            .as_array()
            .unwrap()
            .iter()
            .any(|provider| provider["name"] == "via-mcp")
    );
}

#[tokio::test]
async fn protected_resource_metadata_is_public() {
    let f = fixture().await;
    let response = f
        .mcp
        .clone()
        .oneshot(
            Request::builder()
                .method("GET")
                .uri("/.well-known/oauth-protected-resource/mcp")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::OK);
    let body = body_json(response).await;
    assert_eq!(body["resource"], "https://router.example.com/mcp");
    assert_eq!(body["bearer_methods_supported"][0], "header");
}
