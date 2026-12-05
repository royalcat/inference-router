use std::sync::Arc;
use std::time::{Duration, Instant};

use base64::Engine as _;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use jsonwebtoken::jwk::JwkSet;
use jsonwebtoken::{DecodingKey, Validation, decode, decode_header};
use rand::Rng;
use serde::Deserialize;
use serde::de::DeserializeOwned;
use sha2::{Digest, Sha256};
use time::OffsetDateTime;
use tokio::sync::{OnceCell, RwLock};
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
    #[error("OIDC access token is invalid: {0}")]
    AccessToken(String),
    #[error("OIDC userinfo failed: {0}")]
    UserInfo(String),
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
    jwks: RwLock<Option<CachedJwks>>,
}

#[derive(Debug, Clone)]
struct CachedJwks {
    set: JwkSet,
    fetched: Instant,
}

const JWKS_TTL: Duration = Duration::from_secs(300);

#[derive(Debug, Clone, Deserialize)]
struct Discovery {
    issuer: String,
    authorization_endpoint: String,
    token_endpoint: String,
    jwks_uri: String,
    #[serde(default)]
    userinfo_endpoint: Option<String>,
}

/// The verified identity carried by an OIDC access token.
#[derive(Debug, Clone)]
pub struct OidcIdentity {
    pub subject: String,
    pub email: Option<String>,
    pub name: Option<String>,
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

#[derive(Debug, Deserialize)]
struct AccessClaims {
    sub: String,
    #[serde(default)]
    email: Option<String>,
    #[serde(default)]
    name: Option<String>,
    #[serde(default)]
    preferred_username: Option<String>,
    #[serde(default)]
    scope: Option<String>,
    #[serde(default)]
    client_id: Option<String>,
}

#[derive(Debug, Deserialize)]
struct UserInfoClaims {
    sub: String,
    #[serde(default)]
    email: Option<String>,
    #[serde(default)]
    name: Option<String>,
    #[serde(default)]
    preferred_username: Option<String>,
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
                jwks: RwLock::new(None),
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
        let claims: IdClaims = self
            .verify_jwt(
                discovery,
                id_token,
                &self.inner.settings.client_id,
                OidcError::IdToken,
            )
            .await?;
        if claims.nonce.as_deref() != Some(nonce) {
            return Err(OidcError::IdToken("nonce mismatch".to_string()));
        }
        Ok(claims)
    }

    /// The issuer advertised by discovery. Used as the stable identity link key.
    pub async fn issuer(&self) -> Result<String, OidcError> {
        Ok(self.discovery().await?.issuer)
    }

    /// Verify an OAuth/OIDC access token from the Authorization header.
    ///
    /// HomeID issues RFC 9068 `at+jwt` tokens whose audience is the client id.
    /// ID tokens are rejected: they are minted for the browser client, not for
    /// this resource server.
    pub async fn verify_access_token(&self, token: &str) -> Result<OidcIdentity, OidcError> {
        let discovery = self.discovery().await?;
        let audience = self
            .inner
            .settings
            .audience
            .as_deref()
            .unwrap_or(&self.inner.settings.client_id);
        let claims: AccessClaims = self
            .verify_jwt(&discovery, token, audience, OidcError::AccessToken)
            .await?;
        if claims.scope.is_none() && claims.client_id.is_none() {
            return Err(OidcError::AccessToken(
                "an access token is required, not an ID token".to_string(),
            ));
        }
        Ok(OidcIdentity {
            subject: claims.sub,
            email: claims.email,
            name: claims.name.or(claims.preferred_username),
        })
    }

    /// Resolve profile claims for a token that carries no email.
    pub async fn userinfo(
        &self,
        token: &str,
        expected_subject: &str,
    ) -> Result<OidcIdentity, OidcError> {
        let discovery = self.discovery().await?;
        let endpoint = discovery
            .userinfo_endpoint
            .as_deref()
            .ok_or_else(|| OidcError::UserInfo("provider has no userinfo endpoint".to_string()))?;
        let response = self
            .inner
            .http
            .get(endpoint)
            .bearer_auth(token)
            .send()
            .await?;
        if !response.status().is_success() {
            return Err(OidcError::UserInfo(format!(
                "provider returned {}",
                response.status()
            )));
        }
        let claims: UserInfoClaims = response.json().await?;
        if claims.sub != expected_subject {
            return Err(OidcError::UserInfo(
                "userinfo subject does not match the token".to_string(),
            ));
        }
        Ok(OidcIdentity {
            subject: claims.sub,
            email: claims.email,
            name: claims.name.or(claims.preferred_username),
        })
    }

    async fn verify_jwt<T: DeserializeOwned>(
        &self,
        discovery: &Discovery,
        token: &str,
        audience: &str,
        map_error: fn(String) -> OidcError,
    ) -> Result<T, OidcError> {
        let header = decode_header(token).map_err(|error| map_error(format!("header: {error}")))?;
        if !matches!(
            header.alg,
            jsonwebtoken::Algorithm::ES256
                | jsonwebtoken::Algorithm::ES384
                | jsonwebtoken::Algorithm::RS256
                | jsonwebtoken::Algorithm::PS256
                | jsonwebtoken::Algorithm::EdDSA
        ) {
            return Err(map_error("unsupported signing algorithm".to_string()));
        }
        let kid = header
            .kid
            .ok_or_else(|| map_error("missing key id".to_string()))?;
        let mut jwks = self.jwks(discovery, false).await?;
        let jwk = match jwks.find(&kid) {
            Some(jwk) => jwk.clone(),
            None => {
                jwks = self.jwks(discovery, true).await?;
                jwks.find(&kid)
                    .cloned()
                    .ok_or_else(|| map_error(format!("unknown key {kid}")))?
            }
        };
        let key =
            DecodingKey::from_jwk(&jwk).map_err(|error| map_error(format!("key: {error}")))?;
        let mut validation = Validation::new(header.alg);
        validation.set_audience(&[audience]);
        validation.set_issuer(&[discovery.issuer.as_str()]);
        validation.leeway = 30;
        let data =
            decode::<T>(token, &key, &validation).map_err(|error| map_error(error.to_string()))?;
        Ok(data.claims)
    }

    async fn jwks(&self, discovery: &Discovery, force: bool) -> Result<JwkSet, OidcError> {
        if !force {
            let cached = self.inner.jwks.read().await;
            if let Some(cached) = cached.as_ref()
                && cached.fetched.elapsed() < JWKS_TTL
            {
                return Ok(cached.set.clone());
            }
        }
        let mut cached = self.inner.jwks.write().await;
        if !force
            && let Some(current) = cached.as_ref()
            && current.fetched.elapsed() < JWKS_TTL
        {
            return Ok(current.set.clone());
        }
        let set: JwkSet = self
            .inner
            .http
            .get(&discovery.jwks_uri)
            .send()
            .await?
            .json()
            .await?;
        *cached = Some(CachedJwks {
            set: set.clone(),
            fetched: Instant::now(),
        });
        Ok(set)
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

    /// Map a verified OIDC identity to a local user, creating one when needed.
    ///
    /// Management credentials are admin-only, so a newly created account gets
    /// the same role rules as an interactive login. It cannot use the
    /// management surface until an administrator grants the role.
    pub async fn provision_user(
        &self,
        store: &Arc<dyn Store>,
        issuer: &str,
        identity: &OidcIdentity,
    ) -> Result<UserRecord, OidcError> {
        if let Some(user) = store.user_by_oidc_link(issuer, &identity.subject).await? {
            if user.disabled {
                return Err(OidcError::DisabledUser);
            }
            return Ok(user);
        }
        let email = identity
            .email
            .clone()
            .filter(|value| !value.trim().is_empty())
            .ok_or(OidcError::MissingEmail)?
            .to_ascii_lowercase();
        let user = match store.user_by_email(&email).await? {
            Some(user) => user,
            None => {
                let count = store.user_count().await?;
                let role =
                    if count == 0 || self.inner.admin_emails.iter().any(|admin| admin == &email) {
                        "admin"
                    } else {
                        "user"
                    };
                let id = Uuid::now_v7();
                store
                    .insert_user(&UserRecord {
                        id,
                        email: email.clone(),
                        name: identity.name.clone().unwrap_or_else(|| email.clone()),
                        role: role.to_string(),
                        disabled: false,
                        created_at: OffsetDateTime::now_utc(),
                        last_login_at: Some(OffsetDateTime::now_utc()),
                    })
                    .await?;
                store
                    .user_by_email(&email)
                    .await?
                    .ok_or_else(|| OidcError::Database(StoreError::NotFound))?
            }
        };
        if user.disabled {
            return Err(OidcError::DisabledUser);
        }
        store
            .upsert_oidc_link(issuer, &identity.subject, user.id, &user.email)
            .await?;
        if let Some(name) = &identity.name
            && !name.trim().is_empty()
            && name != &user.name
        {
            store.update_user_login(user.id, name).await?;
        }
        Ok(user)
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
