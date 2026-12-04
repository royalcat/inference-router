use std::sync::Arc;

use base64::Engine as _;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use jsonwebtoken::jwk::JwkSet;
use jsonwebtoken::{DecodingKey, Validation, decode, decode_header};
use rand::Rng;
use serde::Deserialize;
use sha2::{Digest, Sha256};
use time::OffsetDateTime;
use tokio::sync::OnceCell;
use url::Url;
use uuid::Uuid;

use crate::config::OidcConfig;
use crate::store::{OidcStateRecord, Store, StoreError, UserRecord};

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
    Database(#[from] StoreError),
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

    pub async fn begin(
        &self,
        store: &Arc<dyn Store>,
        redirect_to: &str,
    ) -> Result<String, OidcError> {
        let discovery = self.discovery().await?;
        let state = random_token(32);
        let nonce = random_token(24);
        let verifier = random_token(32);
        let challenge = pkce_challenge(&verifier);
        store
            .insert_oidc_state(
                &state,
                &OidcStateRecord {
                    nonce: nonce.clone(),
                    pkce_verifier: verifier,
                    redirect_to: redirect_to.to_string(),
                },
            )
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
        store: &Arc<dyn Store>,
        code: &str,
        state: &str,
    ) -> Result<(Uuid, String), OidcError> {
        let Some(state_row) = store.take_oidc_state(state).await? else {
            return Err(OidcError::State);
        };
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
                ("code_verifier", &state_row.pkce_verifier),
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
        let claims = self
            .verify_id_token(&discovery, &id_token, &state_row.nonce)
            .await?;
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
            .upsert_user(store, &discovery.issuer, &claims, &email, &name)
            .await?;
        Ok((user_id, state_row.redirect_to))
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
        store: &Arc<dyn Store>,
        issuer: &str,
        claims: &IdClaims,
        email: &str,
        name: &str,
    ) -> Result<Uuid, OidcError> {
        let email = email.to_ascii_lowercase();
        let existing = store.user_by_email(&email).await?;
        let user_id = if let Some(user) = existing {
            if user.disabled {
                return Err(OidcError::DisabledUser);
            }
            store.update_user_login(user.id, name).await?;
            user.id
        } else {
            let count = store.user_count().await?;
            let role = if count == 0 || self.inner.admin_emails.iter().any(|admin| admin == &email)
            {
                "admin"
            } else {
                "user"
            };
            let id = Uuid::now_v7();
            store
                .insert_user(&UserRecord {
                    id,
                    email: email.clone(),
                    name: name.to_string(),
                    role: role.to_string(),
                    disabled: false,
                    created_at: OffsetDateTime::now_utc(),
                    last_login_at: Some(OffsetDateTime::now_utc()),
                })
                .await?;
            id
        };
        store
            .upsert_oidc_link(issuer, &claims.sub, user_id, &email)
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
