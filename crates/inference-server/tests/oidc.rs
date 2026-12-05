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
            audience: None,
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

// Test-only P-256 key. It signs local JWTs for the OIDC verification tests and
// must never be used outside this file.
const TEST_EC_PRIVATE_KEY: &str = r#"-----BEGIN PRIVATE KEY-----
MIGHAgEAMBMGByqGSM49AgEGCCqGSM49AwEHBG0wawIBAQQgJh0wMoUOIQ9YpvZP
VqjSdcIEOEdsKTBxaOmRdgpfRsShRANCAARDQoVtxfNBxjbgp5JPzVrcOnXbgb8D
S32RdYu2CCT4HzFUq7FIjRWUhH3rbjz9DchkDKiNm53dQefi/6ytSXix
-----END PRIVATE KEY-----
"#;

async fn idp() -> String {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    let base = format!("http://{address}");
    let discovery_base = base.clone();
    let discovery = move || {
        let base = discovery_base.clone();
        async move {
            Json(json!({
                "issuer": base,
                "authorization_endpoint": format!("{base}/authorize"),
                "token_endpoint": format!("{base}/token"),
                "jwks_uri": format!("{base}/jwks"),
                "userinfo_endpoint": format!("{base}/userinfo")
            }))
        }
    };
    async fn jwks() -> Json<Value> {
        Json(json!({
            "keys": [{
                "kty": "EC",
                "crv": "P-256",
                "kid": "test",
                "use": "sig",
                "alg": "ES256",
                "x": "Q0KFbcXzQcY24KeST81a3Dp124G_A0t9kXWLtggk-B8",
                "y": "MVSrsUiNFZSEfetuPP0NyGQMqI2bnd1B5-L_rK1JeLE"
            }]
        }))
    }
    let app = axum::Router::new()
        .route("/.well-known/openid-configuration", get(discovery))
        .route("/jwks", get(jwks));
    tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    base
}

fn access_token(issuer: &str, audience: &str, include_scope: bool) -> String {
    let key = jsonwebtoken::EncodingKey::from_ec_pem(TEST_EC_PRIVATE_KEY.as_bytes()).unwrap();
    let header = jsonwebtoken::Header {
        alg: jsonwebtoken::Algorithm::ES256,
        kid: Some("test".to_string()),
        ..Default::default()
    };
    let now = time::OffsetDateTime::now_utc().unix_timestamp();
    let mut claims = json!({
        "iss": issuer,
        "sub": "homeid-user",
        "aud": audience,
        "exp": now + 3600,
        "iat": now,
    });
    if include_scope {
        claims["client_id"] = json!("router");
        claims["scope"] = json!("openid email");
    }
    jsonwebtoken::encode(&header, &claims, &key).unwrap()
}

#[tokio::test]
async fn access_token_verification_and_provisioning() {
    let pool = pool().await;
    let issuer = idp().await;
    let client = OidcClient::new(
        OidcConfig {
            issuer: issuer.clone(),
            client_id: "router".to_string(),
            client_secret: "secret".to_string(),
            redirect_url: "https://router.example.com/auth/oidc/callback".to_string(),
            audience: None,
        },
        vec!["admin@example.com".to_string()],
    );
    let store: Arc<dyn inference_server::store::Store> = Arc::new(PostgresStore::new(pool.clone()));

    let identity = client
        .verify_access_token(&access_token(&issuer, "router", true))
        .await
        .unwrap();
    assert_eq!(identity.subject, "homeid-user");

    let identity = inference_server::oidc::OidcIdentity {
        subject: "homeid-user".to_string(),
        email: Some("admin@example.com".to_string()),
        name: Some("Admin".to_string()),
    };
    let user = client
        .provision_user(&store, &issuer, &identity)
        .await
        .unwrap();
    assert_eq!(user.email, "admin@example.com");
    assert_eq!(user.role, "admin");
    let linked = store
        .user_by_oidc_link(&issuer, "homeid-user")
        .await
        .unwrap()
        .unwrap();
    assert_eq!(linked.id, user.id);

    assert!(
        client
            .verify_access_token(&access_token(&issuer, "someone-else", true))
            .await
            .is_err()
    );
    assert!(
        client
            .verify_access_token(&access_token(&issuer, "router", false))
            .await
            .is_err()
    );
}
