use axum::http::HeaderMap;
use base64::Engine as _;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use inference_api::engine::CallContext;
use inference_api::engine::Principal;
use inference_api::error::ApiError;
use rand::Rng;
use serde_json::json;
use sha2::{Digest, Sha256};
use sqlx::PgPool;
use sqlx::Row;
use time::OffsetDateTime;
use uuid::Uuid;

pub const LOG_MODE_OFF: &str = "off";
pub const LOG_MODE_METADATA: &str = "metadata";
pub const LOG_MODE_BODIES: &str = "bodies";

#[derive(Debug, Clone)]
pub struct TokenRecord {
    pub id: Uuid,
    pub user_id: Uuid,
    pub name: String,
    pub prefix: String,
    pub scopes: Vec<String>,
    pub allowed_models: Option<Vec<String>>,
    pub log_mode: String,
    pub sample_rate: f64,
    pub expires_at: Option<OffsetDateTime>,
    pub last_used_at: Option<OffsetDateTime>,
    pub created_at: OffsetDateTime,
    pub revoked_at: Option<OffsetDateTime>,
}

#[derive(Debug, Clone)]
pub struct CreatedToken {
    pub record: TokenRecord,
    pub plaintext: String,
}

#[derive(Clone)]
pub struct TokenStore {
    pool: PgPool,
}

impl TokenStore {
    pub fn new(pool: PgPool) -> Self {
        Self { pool }
    }

    pub async fn authenticate(&self, headers: &HeaderMap) -> Result<CallContext, ApiError> {
        let presented = bearer_token(headers)
            .or_else(|| api_key_token(headers))
            .ok_or_else(|| ApiError::authentication("missing API token"))?;
        let hash = hash_token(presented);
        let row = sqlx::query(
            r#"
            select t.id, t.user_id, t.name, t.prefix, t.scopes, t.allowed_models,
                   t.log_mode, t.sample_rate, t.expires_at, t.last_used_at,
                   t.created_at, t.revoked_at, u.email, u.role, u.disabled
            from api_tokens t
            join users u on u.id = t.user_id
            where t.hash = $1
              and t.revoked_at is null
              and (t.expires_at is null or t.expires_at > now())
              and not u.disabled
            "#,
        )
        .bind(hash)
        .fetch_optional(&self.pool)
        .await
        .map_err(|error| ApiError::internal(format!("token lookup failed: {error}")))?
        .ok_or_else(|| ApiError::authentication("invalid API token"))?;

        let token_id: Uuid = row
            .try_get("id")
            .map_err(|error| ApiError::internal(format!("token row: {error}")))?;
        let user_id: Uuid = row
            .try_get("user_id")
            .map_err(|error| ApiError::internal(format!("token row: {error}")))?;
        let scopes: Vec<String> = row
            .try_get("scopes")
            .map_err(|error| ApiError::internal(format!("token row: {error}")))?;
        let allowed_models: Option<Vec<String>> = row
            .try_get("allowed_models")
            .map_err(|error| ApiError::internal(format!("token row: {error}")))?;
        let log_mode: String = row
            .try_get("log_mode")
            .map_err(|error| ApiError::internal(format!("token row: {error}")))?;
        let sample_rate: f64 = row
            .try_get("sample_rate")
            .map_err(|error| ApiError::internal(format!("token row: {error}")))?;
        let prefix: String = row
            .try_get("prefix")
            .map_err(|error| ApiError::internal(format!("token row: {error}")))?;
        let email: String = row
            .try_get("email")
            .map_err(|error| ApiError::internal(format!("token row: {error}")))?;
        let role: String = row
            .try_get("role")
            .map_err(|error| ApiError::internal(format!("token row: {error}")))?;

        let pool = self.pool.clone();
        tokio::spawn(async move {
            let _ = sqlx::query("update api_tokens set last_used_at = now() where id = $1")
                .bind(token_id)
                .execute(&pool)
                .await;
        });

        let principal = Principal {
            subject: user_id.to_string(),
            user_id: Some(user_id.to_string()),
            token_id: Some(token_id.to_string()),
            scopes,
            allowed_models,
            attributes: Default::default(),
        };
        let mut context = CallContext::new().with_principal(principal);
        context
            .attributes
            .insert("token_prefix".to_string(), json!(prefix));
        context.attributes.insert("email".to_string(), json!(email));
        context.attributes.insert("role".to_string(), json!(role));
        context
            .attributes
            .insert("log_mode".to_string(), json!(log_mode));
        context
            .attributes
            .insert("sample_rate".to_string(), json!(sample_rate));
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
        let id = Uuid::now_v7();
        let plaintext = generate_token();
        let prefix = token_prefix(&plaintext);
        let hash = hash_token(&plaintext);
        sqlx::query(
            r#"
            insert into api_tokens
                (id, user_id, name, prefix, hash, scopes, allowed_models, log_mode, sample_rate, expires_at)
            values ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10)
            "#,
        )
        .bind(id)
        .bind(user_id)
        .bind(name)
        .bind(&prefix)
        .bind(&hash)
        .bind(&scopes)
        .bind(&allowed_models)
        .bind(log_mode)
        .bind(sample_rate)
        .bind(expires_at)
        .execute(&self.pool)
        .await
        .map_err(|error| ApiError::internal(format!("could not create token: {error}")))?;
        let record = self
            .get(user_id, id)
            .await?
            .ok_or_else(|| ApiError::internal("created token disappeared"))?;
        Ok(CreatedToken { record, plaintext })
    }

    pub async fn get(
        &self,
        user_id: Uuid,
        token_id: Uuid,
    ) -> Result<Option<TokenRecord>, ApiError> {
        let row = sqlx::query(
            r#"
            select id, user_id, name, prefix, scopes, allowed_models, log_mode,
                   sample_rate, expires_at, last_used_at, created_at, revoked_at
            from api_tokens
            where id = $1 and user_id = $2
            "#,
        )
        .bind(token_id)
        .bind(user_id)
        .fetch_optional(&self.pool)
        .await
        .map_err(|error| ApiError::internal(format!("token lookup failed: {error}")))?;
        row.map(row_to_record).transpose()
    }

    pub async fn list(&self, user_id: Uuid) -> Result<Vec<TokenRecord>, ApiError> {
        let rows = sqlx::query(
            r#"
            select id, user_id, name, prefix, scopes, allowed_models, log_mode,
                   sample_rate, expires_at, last_used_at, created_at, revoked_at
            from api_tokens
            where user_id = $1
            order by created_at desc
            "#,
        )
        .bind(user_id)
        .fetch_all(&self.pool)
        .await
        .map_err(|error| ApiError::internal(format!("token list failed: {error}")))?;
        rows.into_iter().map(row_to_record).collect()
    }

    pub async fn revoke(&self, user_id: Uuid, token_id: Uuid) -> Result<(), ApiError> {
        sqlx::query(
            "update api_tokens set revoked_at = now() where id = $1 and user_id = $2 and revoked_at is null",
        )
        .bind(token_id)
        .bind(user_id)
        .execute(&self.pool)
        .await
        .map_err(|error| ApiError::internal(format!("token revoke failed: {error}")))?;
        Ok(())
    }
}

fn row_to_record(row: sqlx::postgres::PgRow) -> Result<TokenRecord, ApiError> {
    Ok(TokenRecord {
        id: row.try_get("id").map_err(row_error)?,
        user_id: row.try_get("user_id").map_err(row_error)?,
        name: row.try_get("name").map_err(row_error)?,
        prefix: row.try_get("prefix").map_err(row_error)?,
        scopes: row.try_get("scopes").map_err(row_error)?,
        allowed_models: row.try_get("allowed_models").map_err(row_error)?,
        log_mode: row.try_get("log_mode").map_err(row_error)?,
        sample_rate: row.try_get("sample_rate").map_err(row_error)?,
        expires_at: row.try_get("expires_at").map_err(row_error)?,
        last_used_at: row.try_get("last_used_at").map_err(row_error)?,
        created_at: row.try_get("created_at").map_err(row_error)?,
        revoked_at: row.try_get("revoked_at").map_err(row_error)?,
    })
}

fn row_error(error: sqlx::Error) -> ApiError {
    ApiError::internal(format!("token row: {error}"))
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
