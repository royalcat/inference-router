use std::sync::Arc;

use axum::http::HeaderMap;
use base64::Engine as _;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use inference_api::engine::{CallContext, Principal};
use inference_api::error::ApiError;
use rand::Rng;
use serde_json::json;
use sha2::{Digest, Sha256};
use time::OffsetDateTime;
use uuid::Uuid;

use crate::store::{ApiTokenRecord, Store, StoreError};

pub const LOG_MODE_OFF: &str = "off";
pub const LOG_MODE_METADATA: &str = "metadata";
pub const LOG_MODE_BODIES: &str = "bodies";

/// How long a revoked inference API token stays visible in token lists.
pub const REVOKED_TOKEN_VISIBILITY_HOURS: i64 = 12;

pub type TokenRecord = ApiTokenRecord;

#[derive(Debug, Clone)]
pub struct CreatedToken {
    pub record: TokenRecord,
    pub plaintext: String,
}

#[derive(Clone)]
pub struct TokenStore {
    store: Arc<dyn Store>,
}

impl TokenStore {
    pub fn new(store: Arc<dyn Store>) -> Self {
        Self { store }
    }

    pub async fn authenticate(&self, headers: &HeaderMap) -> Result<CallContext, ApiError> {
        let presented = bearer_token(headers)
            .or_else(|| api_key_token(headers))
            .ok_or_else(|| ApiError::authentication("missing API token"))?;
        let hash = hash_token(presented);
        let record = self
            .store
            .authenticate_token(&hash)
            .await
            .map_err(store_error)?
            .ok_or_else(|| ApiError::authentication("invalid API token"))?;

        let token_id = record.token_id;
        let store = self.store.clone();
        tokio::spawn(async move {
            let _ = store.touch_token(token_id).await;
        });

        let principal = Principal {
            subject: record.user_id.to_string(),
            user_id: Some(record.user_id.to_string()),
            token_id: Some(record.token_id.to_string()),
            scopes: record.scopes,
            allowed_models: record.allowed_models,
            attributes: Default::default(),
        };
        let mut context = CallContext::new().with_principal(principal);
        context
            .attributes
            .insert("token_prefix".to_string(), json!(record.prefix));
        context
            .attributes
            .insert("email".to_string(), json!(record.email));
        context
            .attributes
            .insert("role".to_string(), json!(record.role));
        context
            .attributes
            .insert("log_mode".to_string(), json!(record.log_mode));
        context
            .attributes
            .insert("sample_rate".to_string(), json!(record.sample_rate));
        Ok(context)
    }

    #[allow(clippy::too_many_arguments)]
    pub async fn create(
        &self,
        user_id: Uuid,
        name: &str,
        scopes: Vec<String>,
        allowed_models: Option<Vec<String>>,
        log_mode: &str,
        sample_rate: f64,
        expires_at: Option<OffsetDateTime>,
    ) -> Result<CreatedToken, ApiError> {
        validate_log_mode(log_mode)?;
        let plaintext = generate_token();
        let record = ApiTokenRecord {
            id: Uuid::now_v7(),
            user_id,
            name: name.to_string(),
            prefix: token_prefix(&plaintext),
            scopes,
            allowed_models,
            log_mode: log_mode.to_string(),
            sample_rate,
            expires_at,
            last_used_at: None,
            created_at: OffsetDateTime::now_utc(),
            revoked_at: None,
        };
        self.store
            .insert_token(&record, &hash_token(&plaintext))
            .await
            .map_err(store_error)?;
        let record = self
            .store
            .get_token(user_id, record.id)
            .await
            .map_err(store_error)?
            .ok_or_else(|| ApiError::internal("created token disappeared"))?;
        Ok(CreatedToken { record, plaintext })
    }

    pub async fn get(
        &self,
        user_id: Uuid,
        token_id: Uuid,
    ) -> Result<Option<TokenRecord>, ApiError> {
        self.store
            .get_token(user_id, token_id)
            .await
            .map_err(store_error)
    }

    pub async fn list(&self, user_id: Uuid) -> Result<Vec<TokenRecord>, ApiError> {
        self.store.list_tokens(user_id).await.map_err(store_error)
    }

    /// List tokens visible at the current time, hiding tokens revoked at least
    /// `REVOKED_TOKEN_VISIBILITY_HOURS` ago unless `include_older_revoked` is set.
    pub async fn list_visible(
        &self,
        user_id: Uuid,
        include_older_revoked: bool,
    ) -> Result<Vec<TokenRecord>, ApiError> {
        let now = OffsetDateTime::now_utc();
        Ok(visible_tokens(
            self.list(user_id).await?,
            now,
            include_older_revoked,
        ))
    }

    pub async fn revoke(&self, user_id: Uuid, token_id: Uuid) -> Result<(), ApiError> {
        self.store
            .revoke_token(user_id, token_id)
            .await
            .map_err(store_error)
    }

    /// Update a token's request logging policy. Returns `None` when the token
    /// does not exist for this user.
    pub async fn set_log_mode(
        &self,
        user_id: Uuid,
        token_id: Uuid,
        log_mode: &str,
    ) -> Result<Option<TokenRecord>, ApiError> {
        validate_log_mode(log_mode)?;
        let Some(mut record) = self.get(user_id, token_id).await? else {
            return Ok(None);
        };
        self.store
            .set_token_log_mode(user_id, token_id, log_mode)
            .await
            .map_err(store_error)?;
        record.log_mode = log_mode.to_string();
        Ok(Some(record))
    }
}

pub fn hash_token(token: &str) -> Vec<u8> {
    Sha256::digest(token.as_bytes()).to_vec()
}

pub fn generate_token() -> String {
    let mut bytes = [0u8; 32];
    rand::rng().fill_bytes(&mut bytes);
    format!("sk-ir-{}", URL_SAFE_NO_PAD.encode(bytes))
}

pub fn token_prefix(token: &str) -> String {
    let suffix = token.strip_prefix("sk-ir-").unwrap_or(token);
    let visible: String = suffix.chars().take(8).collect();
    format!("sk-ir-{visible}")
}

/// Whether a token belongs in a token list at `now`.
///
/// Revoked tokens stay visible for [`REVOKED_TOKEN_VISIBILITY_HOURS`]. Expired
/// but unrevoked tokens stay visible regardless of expiry; expiry is separate
/// from revocation. `include_older_revoked` bypasses the window.
pub fn is_token_visible(
    token: &TokenRecord,
    now: OffsetDateTime,
    include_older_revoked: bool,
) -> bool {
    include_older_revoked
        || token.revoked_at.is_none_or(|revoked_at| {
            revoked_at > now - time::Duration::hours(REVOKED_TOKEN_VISIBILITY_HOURS)
        })
}

fn visible_tokens(
    tokens: Vec<TokenRecord>,
    now: OffsetDateTime,
    include_older_revoked: bool,
) -> Vec<TokenRecord> {
    tokens
        .into_iter()
        .filter(|token| is_token_visible(token, now, include_older_revoked))
        .collect()
}

fn validate_log_mode(mode: &str) -> Result<(), ApiError> {
    if matches!(mode, LOG_MODE_OFF | LOG_MODE_METADATA | LOG_MODE_BODIES) {
        Ok(())
    } else {
        Err(ApiError::invalid_request(
            "log_mode must be off, metadata or bodies",
        ))
    }
}

fn bearer_token(headers: &HeaderMap) -> Option<&str> {
    headers
        .get(axum::http::header::AUTHORIZATION)
        .and_then(|value| value.to_str().ok())
        .and_then(|value| value.strip_prefix("Bearer "))
        .map(str::trim)
        .filter(|value| !value.is_empty())
}

fn api_key_token(headers: &HeaderMap) -> Option<&str> {
    headers
        .get("x-api-key")
        .and_then(|value| value.to_str().ok())
        .map(str::trim)
        .filter(|value| !value.is_empty())
}

fn store_error(error: StoreError) -> ApiError {
    ApiError::internal(format!("database error: {error}"))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn now() -> OffsetDateTime {
        OffsetDateTime::from_unix_timestamp(1_700_000_000).unwrap()
    }

    fn token(
        revoked_at: Option<OffsetDateTime>,
        expires_at: Option<OffsetDateTime>,
    ) -> TokenRecord {
        TokenRecord {
            id: Uuid::nil(),
            user_id: Uuid::nil(),
            name: "test".to_string(),
            prefix: "sk-ir-test".to_string(),
            scopes: vec!["*".to_string()],
            allowed_models: None,
            log_mode: LOG_MODE_METADATA.to_string(),
            sample_rate: 1.0,
            expires_at,
            last_used_at: None,
            created_at: now(),
            revoked_at,
        }
    }

    #[test]
    fn recent_revocation_is_visible() {
        let token = token(Some(now() - time::Duration::hours(1)), None);
        assert!(is_token_visible(&token, now(), false));
    }

    #[test]
    fn eleven_hours_fifty_nine_minutes_is_visible() {
        let revoked_at = now() - time::Duration::hours(11) - time::Duration::minutes(59);
        assert!(is_token_visible(
            &token(Some(revoked_at), None),
            now(),
            false
        ));
    }

    #[test]
    fn exactly_twelve_hours_is_hidden() {
        let token = token(Some(now() - time::Duration::hours(12)), None);
        assert!(!is_token_visible(&token, now(), false));
    }

    #[test]
    fn older_revocation_is_hidden() {
        let token = token(Some(now() - time::Duration::hours(13)), None);
        assert!(!is_token_visible(&token, now(), false));
    }

    #[test]
    fn future_revocation_is_visible() {
        let token = token(Some(now() + time::Duration::hours(1)), None);
        assert!(is_token_visible(&token, now(), false));
    }

    #[test]
    fn include_older_revoked_bypasses_window() {
        let token = token(Some(now() - time::Duration::hours(13)), None);
        assert!(is_token_visible(&token, now(), true));
    }

    #[test]
    fn never_revoked_is_visible() {
        assert!(is_token_visible(&token(None, None), now(), false));
    }

    #[test]
    fn expired_unrevoked_is_visible() {
        let token = token(None, Some(now() - time::Duration::hours(1)));
        assert!(is_token_visible(&token, now(), false));
    }

    #[test]
    fn visible_tokens_filters_older_revocations() {
        let mut recent = token(Some(now() - time::Duration::hours(1)), None);
        recent.name = "recent".to_string();
        let mut old = token(Some(now() - time::Duration::hours(13)), None);
        old.name = "old".to_string();

        let visible = visible_tokens(vec![recent, old], now(), false);

        assert_eq!(visible.len(), 1);
        assert_eq!(visible[0].name, "recent");
    }

    #[test]
    fn visible_tokens_can_include_older_revocations() {
        let recent = token(Some(now() - time::Duration::hours(1)), None);
        let old = token(Some(now() - time::Duration::hours(13)), None);

        let visible = visible_tokens(vec![recent, old], now(), true);

        assert_eq!(visible.len(), 2);
    }
}
