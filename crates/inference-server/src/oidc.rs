use std::sync::Arc;

use base64::Engine as _;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use jsonwebtoken::jwk::JwkSet;
use jsonwebtoken::{DecodingKey, Validation, decode, decode_header};
use rand::Rng;
use serde::Deserialize;
use sha2::{Digest, Sha256};
use sqlx::PgPool;
use sqlx::Row;
use tokio::sync::OnceCell;
use url::Url;
use uuid::Uuid;

use crate::config::OidcConfig;

#[derive(Debug, thiserror::Error)]
pub enum OidcError {
    #[error("OIDC is not configured")]
    Disabled,
    #[error("OIDC discovery failed: {0}")]
    Discovery(String),
    #[error("OIDC state is missing or expired")]
    State,
    #[error("OIDC token exchange failed: {0}")]
    Token(String),
    #[error("OIDC provider did not return an ID token")]
    MissingIdToken,
    #[error("OIDC ID token is invalid: {0}")]
    IdToken(String),
    #[error("OIDC provider did not return an email")]
    MissingEmail,
    #[error("user is disabled")]
    DisabledUser,
    #[error("database error: {0}")]
    Database(#[from] sqlx::Error),
    #[error("row error: {0}")]
    Row(String),
    #[error("HTTP error: {0}")]
    Http(#[from] reqwest::Error),
    #[error("URL error: {0}")]
    Url(#[from] url::ParseError),
    #[error("JSON error: {0}")]
    Json(#[from] serde_json::Error),
}

#[derive(Clone)]
pub struct OidcClient {
    inner: Arc<Inner>,
}

struct Inner {
    settings: OidcConfig,
    admin_emails: Vec<String>,
    http: reqwest::Client,
    discovery: OnceCell<Discovery>,
}

#[derive(Debug, Clone, Deserialize)]
struct Discovery {
    issuer: String,
    authorization_endpoint: String,
    token_endpoint: String,
    jwks_uri: String,
}

#[derive(Debug, Deserialize)]
struct TokenResponse {
    #[serde(default)]
    id_token: Option<String>,
}

#[derive(Debug, Deserialize)]
struct IdClaims {
    sub: String,
    #[serde(default)]
    email: Option<String>,
    #[serde(default)]
    name: Option<String>,
    #[serde(default)]
    preferred_username: Option<String>,
    #[serde(default)]
    nonce: Option<String>,
}

impl OidcClient {
    pub fn new(settings: OidcConfig, admin_emails: Vec<String>) -> Self {
        Self {
            inner: Arc::new(Inner {
                settings,
                admin_emails,
                http: reqwest::Client::builder()
                    .timeout(std::time::Duration::from_secs(20))
                    .build()
                    .expect("OIDC HTTP client"),
                discovery: OnceCell::new(),
            }),
        }
    }

    pub async fn begin(&self, pool: &PgPool, redirect_to: &str) -> Result<String, OidcError> {
        let discovery = self.discovery().await?;
        let state = random_token(32);
        let nonce = random_token(24);
        let verifier = random_token(32);
        let challenge = pkce_challenge(&verifier);
        sqlx::query(
            "insert into oidc_states (state, nonce, pkce_verifier, redirect_to, expires_at) values ($1, $2, $3, $4, now() + interval '10 minutes')",
        )
        .bind(&state)
        .bind(&nonce)
        .bind(&verifier)
        .bind(redirect_to)
        .execute(pool)
        .await?;

        let mut url = Url::parse(&discovery.authorization_endpoint)?;
        url.query_pairs_mut()
            .append_pair("response_type", "code")
            .append_pair("client_id", &self.inner.settings.client_id)
            .append_pair("redirect_uri", &self.inner.settings.redirect_url)
            .append_pair("scope", "openid profile email")
            .append_pair("state", &state)
            .append_pair("nonce", &nonce)
            .append_pair("code_challenge", &challenge)
            .append_pair("code_challenge_method", "S256");
        Ok(url.to_string())
    }

    pub async fn finish(
        &self,
        pool: &PgPool,
        code: &str,
        state: &str,
    ) -> Result<(Uuid, String), OidcError> {
        let state_row = sqlx::query(
            "delete from oidc_states where state = $1 and expires_at > now() returning nonce, pkce_verifier, redirect_to",
        )
        .bind(state)
        .fetch_optional(pool)
        .await?;
        let Some(state_row) = state_row else {
            return Err(OidcError::State);
        };
        let nonce: String = state_row
            .try_get("nonce")
            .map_err(|error| OidcError::Row(error.to_string()))?;
        let verifier: String = state_row
            .try_get("pkce_verifier")
            .map_err(|error| OidcError::Row(error.to_string()))?;
        let redirect_to: String = state_row
            .try_get("redirect_to")
            .map_err(|error| OidcError::Row(error.to_string()))?;

        let discovery = self.discovery().await?;
        let response = self
            .inner
            .http
            .post(&discovery.token_endpoint)
            .form(&[
                ("grant_type", "authorization_code"),
                ("code", code),
                ("redirect_uri", &self.inner.settings.redirect_url),
                ("client_id", &self.inner.settings.client_id),
                ("client_secret", &self.inner.settings.client_secret),
                ("code_verifier", &verifier),
            ])
            .send()
            .await?;
        if !response.status().is_success() {
            let status = response.status();
            let body = response.text().await.unwrap_or_default();
            return Err(OidcError::Token(format!(
                "{status}: {}",
                body.chars().take(500).collect::<String>()
            )));
        }
        let token: TokenResponse = response.json().await?;
        let id_token = token.id_token.ok_or(OidcError::MissingIdToken)?;
        let claims = self.verify_id_token(&discovery, &id_token, &nonce).await?;
        let email = claims
            .email
            .clone()
            .filter(|value| !value.trim().is_empty())
            .ok_or(OidcError::MissingEmail)?;
        let name = claims
            .name
            .clone()
            .or_else(|| claims.preferred_username.clone())
            .unwrap_or_else(|| email.clone());
        let user_id = self
            .upsert_user(pool, &discovery.issuer, &claims, &email, &name)
            .await?;
        Ok((user_id, redirect_to))
    }

    async fn verify_id_token(
        &self,
        discovery: &Discovery,
        id_token: &str,
        nonce: &str,
    ) -> Result<IdClaims, OidcError> {
        let header = decode_header(id_token)
            .map_err(|error| OidcError::IdToken(format!("header: {error}")))?;
        let kid = header
            .kid
            .ok_or_else(|| OidcError::IdToken("missing key id".to_string()))?;
        let jwks: JwkSet = self
            .inner
            .http
            .get(&discovery.jwks_uri)
            .send()
            .await?
            .json()
            .await?;
        let jwk = jwks
            .find(&kid)
            .ok_or_else(|| OidcError::IdToken(format!("unknown key {kid}")))?;
        let key = DecodingKey::from_jwk(jwk)
            .map_err(|error| OidcError::IdToken(format!("key: {error}")))?;
        let mut validation = Validation::new(header.alg);
        validation.set_audience(&[self.inner.settings.client_id.as_str()]);
        validation.set_issuer(&[discovery.issuer.as_str()]);
        let data = decode::<IdClaims>(id_token, &key, &validation)
            .map_err(|error| OidcError::IdToken(error.to_string()))?;
        if data.claims.nonce.as_deref() != Some(nonce) {
            return Err(OidcError::IdToken("nonce mismatch".to_string()));
        }
        Ok(data.claims)
    }

    async fn upsert_user(
        &self,
        pool: &PgPool,
        issuer: &str,
        claims: &IdClaims,
        email: &str,
        name: &str,
    ) -> Result<Uuid, OidcError> {
        let email = email.to_ascii_lowercase();
        let existing = sqlx::query("select id, disabled from users where email = $1")
            .bind(&email)
            .fetch_optional(pool)
            .await?;
        let user_id = if let Some(row) = existing {
            let disabled: bool = row
                .try_get("disabled")
                .map_err(|error| OidcError::Row(error.to_string()))?;
            if disabled {
                return Err(OidcError::DisabledUser);
            }
            let id: Uuid = row
                .try_get("id")
                .map_err(|error| OidcError::Row(error.to_string()))?;
            sqlx::query("update users set name = $2, last_login_at = now() where id = $1")
                .bind(id)
                .bind(name)
                .execute(pool)
                .await?;
            id
        } else {
            let count: i64 = sqlx::query_scalar("select count(*) from users")
                .fetch_one(pool)
                .await?;
            let role = if count == 0 || self.inner.admin_emails.iter().any(|admin| admin == &email)
            {
                "admin"
            } else {
                "user"
            };
            let id = Uuid::now_v7();
            sqlx::query(
                "insert into users (id, email, name, role, last_login_at) values ($1, $2, $3, $4, now())",
            )
            .bind(id)
            .bind(&email)
            .bind(name)
            .bind(role)
            .execute(pool)
            .await?;
            id
        };
        sqlx::query(
            r#"
            insert into oidc_links (issuer, subject, user_id, email)
            values ($1, $2, $3, $4)
            on conflict (issuer, subject) do update set user_id = excluded.user_id, email = excluded.email
            "#,
        )
        .bind(issuer)
        .bind(&claims.sub)
        .bind(user_id)
        .bind(&email)
        .execute(pool)
        .await?;
        Ok(user_id)
    }

    async fn discovery(&self) -> Result<Discovery, OidcError> {
        self.inner
            .discovery
            .get_or_try_init(|| async {
                let url = format!(
                    "{}/.well-known/openid-configuration",
                    self.inner.settings.issuer.trim_end_matches('/')
                );
                let discovery: Discovery = self.inner.http.get(url).send().await?.json().await?;
                Ok(discovery)
            })
            .await
            .cloned()
    }
}

fn random_token(bytes: usize) -> String {
    let mut value = vec![0u8; bytes];
    rand::rng().fill_bytes(&mut value[..]);
    URL_SAFE_NO_PAD.encode(value)
}

fn pkce_challenge(verifier: &str) -> String {
    let digest = Sha256::digest(verifier.as_bytes());
    URL_SAFE_NO_PAD.encode(digest)
}
