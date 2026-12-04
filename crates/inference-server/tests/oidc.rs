use std::str::FromStr;
use std::sync::Arc;

use axum::Json;
use axum::routing::get;
use inference_server::config::OidcConfig;
use inference_server::oidc::OidcClient;
use inference_server::store::postgres::PostgresStore;
use serde_json::{Value, json};
use sqlx::Row;
use sqlx::postgres::{PgConnectOptions, PgPoolOptions};
use uuid::Uuid;

async fn pool() -> sqlx::PgPool {
    let url = std::env::var("DATABASE_URL")
        .unwrap_or_else(|_| "postgres://inference:inference@localhost:55432/inference".to_string());
    let admin = PgPoolOptions::new()
        .max_connections(1)
        .connect(&url)
        .await
        .unwrap();
    let schema = format!("oidc_{}", Uuid::now_v7().simple());
    sqlx::query(sqlx::AssertSqlSafe(format!("create schema {schema}")))
        .execute(&admin)
        .await
        .unwrap();
    let options = PgConnectOptions::from_str(&url)
        .unwrap()
        .options([("search_path", schema.as_str())]);
    let pool = PgPoolOptions::new()
        .max_connections(2)
        .connect_with(options)
        .await
        .unwrap();
    sqlx::migrate!("./migrations/postgres")
        .run(&pool)
        .await
        .unwrap();
    pool
}

async fn discovery() -> String {
    async fn document() -> Json<Value> {
        Json(json!({
            "issuer": "https://id.example.com",
            "authorization_endpoint": "https://id.example.com/authorize",
            "token_endpoint": "https://id.example.com/token",
            "jwks_uri": "https://id.example.com/jwks"
        }))
    }
    let app = axum::Router::new().route("/.well-known/openid-configuration", get(document));
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    format!("http://{address}")
}

#[tokio::test]
async fn begin_stores_state_and_builds_pkce_url() {
    let pool = pool().await;
    let issuer = discovery().await;
    let client = OidcClient::new(
        OidcConfig {
            issuer,
            client_id: "router".to_string(),
            client_secret: "secret".to_string(),
            redirect_url: "https://router.example.com/auth/oidc/callback".to_string(),
        },
        vec![],
    );
    let store: Arc<dyn inference_server::store::Store> = Arc::new(PostgresStore::new(pool.clone()));
    let url = client.begin(&store, "/").await.unwrap();
    assert!(url.starts_with("https://id.example.com/authorize?"));
    assert!(url.contains("client_id=router"));
    assert!(url.contains("code_challenge_method=S256"));
    assert!(url.contains("state="));
    let row = sqlx::query("select state, nonce, pkce_verifier, redirect_to from oidc_states")
        .fetch_one(&pool)
        .await
        .unwrap();
    let state: String = row.try_get("state").unwrap();
    assert!(url.contains(&format!("state={state}")));
    assert_eq!(row.try_get::<String, _>("redirect_to").unwrap(), "/");
}
