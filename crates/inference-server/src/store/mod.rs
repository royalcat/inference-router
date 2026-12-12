//! Database backends behind one domain contract.
//!
//! Postgres and the in-process Turso engine implement the same [`Store`].
//! SQL never leaves this module tree; the rest of the server works with records.

use async_trait::async_trait;
use serde_json::Value;
use time::OffsetDateTime;
use uuid::Uuid;

pub mod postgres;
pub mod turso;

#[derive(Debug, thiserror::Error)]
pub enum StoreError {
    #[error("database error: {0}")]
    Database(String),
    #[error("not found")]
    NotFound,
    #[error("conflict: {0}")]
    Conflict(String),
    #[error("invalid data: {0}")]
    Invalid(String),
}

pub type StoreResult<T> = Result<T, StoreError>;

impl From<sqlx::Error> for StoreError {
    fn from(error: sqlx::Error) -> Self {
        Self::Database(error.to_string())
    }
}

impl From<::turso::Error> for StoreError {
    fn from(error: ::turso::Error) -> Self {
        Self::Database(error.to_string())
    }
}

#[derive(Debug, Clone, sqlx::FromRow)]
pub struct UserRecord {
    pub id: Uuid,
    pub email: String,
    pub name: String,
    pub role: String,
    pub disabled: bool,
    pub created_at: OffsetDateTime,
    pub last_login_at: Option<OffsetDateTime>,
}

#[derive(Debug, Clone, sqlx::FromRow)]
pub struct CurrentUserRecord {
    pub user_id: Uuid,
    pub email: String,
    pub name: String,
    pub role: String,
}

#[derive(Debug, Clone, sqlx::FromRow)]
pub struct OidcStateRecord {
    pub nonce: String,
    pub pkce_verifier: String,
    pub redirect_to: String,
}

#[derive(Debug, Clone, sqlx::FromRow, serde::Serialize)]
pub struct ApiTokenRecord {
    pub id: Uuid,
    pub user_id: Uuid,
    pub name: String,
    pub prefix: String,
    pub scopes: Vec<String>,
    pub allowed_models: Option<Vec<String>>,
    pub log_mode: String,
    pub sample_rate: f64,
    #[serde(with = "time::serde::rfc3339::option")]
    pub expires_at: Option<OffsetDateTime>,
    #[serde(with = "time::serde::rfc3339::option")]
    pub last_used_at: Option<OffsetDateTime>,
    #[serde(with = "time::serde::rfc3339")]
    pub created_at: OffsetDateTime,
    #[serde(with = "time::serde::rfc3339::option")]
    pub revoked_at: Option<OffsetDateTime>,
}

#[derive(Debug, Clone, sqlx::FromRow)]
pub struct TokenAuthRecord {
    pub token_id: Uuid,
    pub user_id: Uuid,
    pub scopes: Vec<String>,
    pub allowed_models: Option<Vec<String>>,
    pub log_mode: String,
    pub sample_rate: f64,
    pub email: String,
    pub role: String,
    pub prefix: String,
    pub expires_at: Option<OffsetDateTime>,
    pub revoked_at: Option<OffsetDateTime>,
    pub disabled: bool,
}

#[derive(Debug, Clone, sqlx::FromRow, serde::Serialize)]
pub struct ManagementTokenRecord {
    pub id: Uuid,
    pub user_id: Uuid,
    pub name: String,
    pub prefix: String,
    pub scopes: Vec<String>,
    #[serde(with = "time::serde::rfc3339::option")]
    pub expires_at: Option<OffsetDateTime>,
    #[serde(with = "time::serde::rfc3339::option")]
    pub last_used_at: Option<OffsetDateTime>,
    #[serde(with = "time::serde::rfc3339")]
    pub created_at: OffsetDateTime,
    #[serde(with = "time::serde::rfc3339::option")]
    pub revoked_at: Option<OffsetDateTime>,
}

#[derive(Debug, Clone, sqlx::FromRow)]
pub struct ManagementTokenAuthRecord {
    pub token_id: Uuid,
    pub user_id: Uuid,
    pub scopes: Vec<String>,
    pub email: String,
    pub role: String,
    pub prefix: String,
    pub expires_at: Option<OffsetDateTime>,
    pub revoked_at: Option<OffsetDateTime>,
    pub disabled: bool,
}

#[derive(Debug, Clone, sqlx::FromRow)]
pub struct TokenUsageRecord {
    pub token_id: Uuid,
    pub requests: i64,
    pub tokens: i64,
    pub cost: f64,
}

#[derive(Debug, Clone, sqlx::FromRow)]
pub struct ProviderRecord {
    pub id: Uuid,
    pub name: String,
    pub kind: String,
    pub base_url: String,
    pub api_key_ciphertext: Option<Vec<u8>>,
    pub headers: Value,
    pub timeout_ms: Option<i32>,
    /// Per-provider stream idle deadline. `None` inherits the host default,
    /// `Some(0)` disables it and a positive value is milliseconds.
    pub stream_idle_timeout_ms: Option<i32>,
    pub enabled: bool,
    pub inline_media: bool,
    pub created_at: OffsetDateTime,
}

#[derive(Debug, Clone, sqlx::FromRow)]
pub struct ModelRecord {
    pub id: String,
    pub name: String,
    pub description: Option<String>,
    pub context_length: Option<i32>,
    pub max_completion_tokens: Option<i32>,
    pub pricing: Option<Value>,
    pub capabilities: Value,
    pub supported_parameters: Vec<String>,
    pub policy: Value,
    pub enabled: bool,
    pub created_at: OffsetDateTime,
}

#[derive(Debug, Clone, sqlx::FromRow)]
pub struct DeploymentRecord {
    pub id: Uuid,
    pub model_id: String,
    pub provider_id: Uuid,
    pub upstream_model: String,
    pub weight: i32,
    pub priority: i32,
    pub capabilities: Value,
    pub pricing: Option<Value>,
    pub timeout_ms: Option<i32>,
    pub enabled: bool,
    pub created_at: OffsetDateTime,
}

#[derive(Debug, Clone, sqlx::FromRow)]
pub struct RequestLogRecord {
    pub id: Uuid,
    pub request_id: String,
    pub user_id: Option<Uuid>,
    pub token_id: Option<Uuid>,
    pub model: String,
    pub provider: Option<String>,
    pub deployment_id: Option<Uuid>,
    pub operation: String,
    pub status: i32,
    pub error_kind: Option<String>,
    pub error_message: Option<String>,
    pub latency_ms: i64,
    pub first_token_ms: Option<i64>,
    pub prompt_tokens: i32,
    pub completion_tokens: i32,
    pub total_tokens: i32,
    pub cost: Option<f64>,
    pub cancelled: bool,
    pub request_body: Option<Value>,
    pub response_body: Option<Value>,
    pub created_at: OffsetDateTime,
}

#[derive(Debug, Clone)]
pub struct UsageRecord {
    pub token_id: Uuid,
    pub user_id: Uuid,
    pub model: String,
    pub requests: i64,
    pub errors: i64,
    pub prompt_tokens: i64,
    pub completion_tokens: i64,
    pub cost: f64,
    pub latency_ms: i64,
    pub first_token_ms: i64,
    pub bucket: OffsetDateTime,
}

#[derive(Debug, Clone, Default)]
pub struct DashboardStats {
    pub requests: i64,
    pub tokens: i64,
    pub cost: f64,
    pub users: i64,
    pub models: i64,
    pub active_tokens: i64,
}

#[derive(Debug, Clone, sqlx::FromRow, serde::Serialize)]
pub struct AuditRecord {
    pub id: Uuid,
    pub actor_user_id: Option<Uuid>,
    pub action: String,
    pub target: Option<String>,
    pub detail: Option<Value>,
    #[serde(with = "time::serde::rfc3339")]
    pub created_at: OffsetDateTime,
}

#[derive(Debug, Clone, Default)]
pub struct RequestLogFilter {
    pub limit: i64,
    pub offset: i64,
    pub model: Option<String>,
    pub status: Option<i32>,
    pub user_id: Option<Uuid>,
    pub token_id: Option<Uuid>,
    pub operation: Option<String>,
}

#[derive(Debug, Clone, sqlx::FromRow)]
pub struct ManagedRequestRow {
    pub id: Uuid,
    pub request_id: String,
    pub model: String,
    pub provider: Option<String>,
    pub operation: String,
    pub status: i32,
    pub error_kind: Option<String>,
    pub error_message: Option<String>,
    pub latency_ms: i64,
    pub prompt_tokens: i32,
    pub completion_tokens: i32,
    pub total_tokens: i32,
    pub cost: Option<f64>,
    pub cancelled: bool,
    pub user_id: Option<Uuid>,
    pub token_id: Option<Uuid>,
    pub token_prefix: Option<String>,
    pub created_at: OffsetDateTime,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum UsageGroup {
    Model,
    User,
    Token,
}

#[derive(Debug, Clone, sqlx::FromRow, serde::Serialize)]
pub struct UsageSummaryRecord {
    pub key: String,
    pub requests: i64,
    pub errors: i64,
    pub prompt_tokens: i64,
    pub completion_tokens: i64,
    pub cost: f64,
}

#[derive(Debug, Clone, sqlx::FromRow)]
pub struct RecentRequestRecord {
    pub model: String,
    pub operation: String,
    pub status: i32,
    pub total_tokens: i32,
    pub latency_ms: i32,
    pub created_at: OffsetDateTime,
}

#[derive(Debug, Clone, sqlx::FromRow)]
pub struct RequestLogRow {
    pub id: Uuid,
    pub created_at: OffsetDateTime,
    pub model: String,
    pub operation: String,
    pub status: i32,
    pub token_prefix: Option<String>,
    pub total_tokens: i32,
    pub latency_ms: i32,
    pub first_token_ms: Option<i32>,
    pub error_message: Option<String>,
    pub has_bodies: bool,
}

/// A request log with the display fields that live outside `request_logs`.
#[derive(Debug, Clone)]
pub struct RequestLogDetail {
    pub record: RequestLogRecord,
    pub token_prefix: Option<String>,
}

#[derive(Debug, Clone, sqlx::FromRow)]
pub struct BatchFileRecord {
    pub id: Uuid,
    pub user_id: Uuid,
    pub token_id: Uuid,
    pub filename: String,
    pub purpose: String,
    pub bytes: i64,
    pub content: Vec<u8>,
    pub created_at: OffsetDateTime,
    pub expires_at: Option<OffsetDateTime>,
}

#[derive(Debug, Clone, sqlx::FromRow, serde::Serialize)]
pub struct BatchJobRecord {
    pub id: Uuid,
    pub user_id: Uuid,
    pub token_id: Uuid,
    pub input_file_id: Uuid,
    pub endpoint: String,
    pub completion_window: String,
    pub status: String,
    pub output_file_id: Option<Uuid>,
    pub error_file_id: Option<Uuid>,
    pub request_counts: Value,
    pub metadata: Option<Value>,
    pub cancel_requested: bool,
    #[serde(with = "time::serde::rfc3339")]
    pub created_at: OffsetDateTime,
    #[serde(with = "time::serde::rfc3339::option")]
    pub started_at: Option<OffsetDateTime>,
    #[serde(with = "time::serde::rfc3339::option")]
    pub completed_at: Option<OffsetDateTime>,
}

#[derive(Debug, Clone, sqlx::FromRow)]
pub struct BatchItemRecord {
    pub id: Uuid,
    pub batch_id: Uuid,
    pub custom_id: String,
    pub method: String,
    pub url: String,
    pub body: Value,
    pub state: String,
    pub attempts: i32,
    pub next_attempt_at: OffsetDateTime,
}

#[derive(Debug, Clone, sqlx::FromRow)]
pub struct ClaimedBatchItem {
    pub id: Uuid,
    pub batch_id: Uuid,
    pub custom_id: String,
    pub url: String,
    pub body: Value,
    pub user_id: Uuid,
    pub token_id: Uuid,
    pub attempts: i32,
}

#[derive(Debug, Clone, Default)]
pub struct BatchCounts {
    pub total: i64,
    pub completed: i64,
    pub failed: i64,
    pub open: i64,
}

#[derive(Debug, Clone, sqlx::FromRow)]
pub struct BatchOutputItem {
    pub id: Uuid,
    pub custom_id: String,
    pub response: Option<Value>,
    pub error: Option<Value>,
}

#[async_trait]
pub trait Store: Send + Sync {
    async fn migrate(&self) -> StoreResult<()>;

    // Users, OIDC and sessions.
    async fn user_by_email(&self, email: &str) -> StoreResult<Option<UserRecord>>;
    async fn user_by_id(&self, id: Uuid) -> StoreResult<Option<UserRecord>>;
    async fn list_users(&self) -> StoreResult<Vec<UserRecord>>;
    async fn user_by_oidc_link(
        &self,
        issuer: &str,
        subject: &str,
    ) -> StoreResult<Option<UserRecord>>;
    async fn user_count(&self) -> StoreResult<i64>;
    async fn insert_user(&self, user: &UserRecord) -> StoreResult<()>;
    async fn update_user_login(&self, id: Uuid, name: &str) -> StoreResult<()>;
    async fn set_user_role(&self, id: Uuid, role: &str, disabled: bool) -> StoreResult<()>;
    async fn upsert_oidc_link(
        &self,
        issuer: &str,
        subject: &str,
        user_id: Uuid,
        email: &str,
    ) -> StoreResult<()>;
    async fn insert_oidc_state(&self, state: &str, record: &OidcStateRecord) -> StoreResult<()>;
    async fn take_oidc_state(&self, state: &str) -> StoreResult<Option<OidcStateRecord>>;
    async fn insert_bootstrap_token(
        &self,
        hash: &[u8],
        user_id: Uuid,
        expires_at: OffsetDateTime,
    ) -> StoreResult<()>;
    async fn consume_bootstrap_token(&self, hash: &[u8]) -> StoreResult<Option<Uuid>>;
    async fn create_session(
        &self,
        hash: &str,
        user_id: Uuid,
        expires_at: OffsetDateTime,
    ) -> StoreResult<()>;
    async fn session_user(&self, hash: &str) -> StoreResult<Option<CurrentUserRecord>>;
    async fn touch_session(&self, hash: &str) -> StoreResult<()>;
    async fn delete_session(&self, hash: &str) -> StoreResult<()>;

    // API tokens.
    async fn authenticate_token(&self, hash: &[u8]) -> StoreResult<Option<TokenAuthRecord>>;
    async fn touch_token(&self, token_id: Uuid) -> StoreResult<()>;
    async fn insert_token(&self, record: &ApiTokenRecord, hash: &[u8]) -> StoreResult<()>;
    async fn get_token(&self, user_id: Uuid, token_id: Uuid)
    -> StoreResult<Option<ApiTokenRecord>>;
    async fn list_tokens(&self, user_id: Uuid) -> StoreResult<Vec<ApiTokenRecord>>;
    async fn set_token_log_mode(
        &self,
        user_id: Uuid,
        token_id: Uuid,
        log_mode: &str,
    ) -> StoreResult<()>;
    async fn revoke_token(&self, user_id: Uuid, token_id: Uuid) -> StoreResult<()>;
    async fn token_usage(&self, user_id: Uuid) -> StoreResult<Vec<TokenUsageRecord>>;
    async fn token_effective(
        &self,
        user_id: Uuid,
        token_id: Uuid,
    ) -> StoreResult<Option<TokenAuthRecord>>;

    // Management tokens.
    async fn insert_management_token(
        &self,
        record: &ManagementTokenRecord,
        hash: &[u8],
    ) -> StoreResult<()>;
    async fn authenticate_management_token(
        &self,
        hash: &[u8],
    ) -> StoreResult<Option<ManagementTokenAuthRecord>>;
    async fn touch_management_token(&self, token_id: Uuid) -> StoreResult<()>;
    async fn list_management_tokens(
        &self,
        user_id: Option<Uuid>,
    ) -> StoreResult<Vec<ManagementTokenRecord>>;
    async fn revoke_management_token(&self, token_id: Uuid) -> StoreResult<()>;

    // Catalog.
    async fn list_providers(&self) -> StoreResult<Vec<ProviderRecord>>;
    async fn get_provider(&self, id: Uuid) -> StoreResult<Option<ProviderRecord>>;
    async fn insert_provider(&self, record: &ProviderRecord) -> StoreResult<()>;
    async fn update_provider(&self, record: &ProviderRecord) -> StoreResult<()>;
    async fn delete_provider(&self, id: Uuid) -> StoreResult<()>;
    async fn set_provider_enabled(&self, id: Uuid, enabled: bool) -> StoreResult<()>;
    async fn list_models(&self) -> StoreResult<Vec<ModelRecord>>;
    async fn get_model(&self, id: &str) -> StoreResult<Option<ModelRecord>>;
    async fn insert_model(&self, record: &ModelRecord) -> StoreResult<()>;
    async fn update_model(&self, record: &ModelRecord) -> StoreResult<()>;
    async fn delete_model(&self, id: &str) -> StoreResult<()>;
    async fn list_deployments(&self) -> StoreResult<Vec<DeploymentRecord>>;
    async fn get_deployment(&self, id: Uuid) -> StoreResult<Option<DeploymentRecord>>;
    async fn insert_deployment(&self, record: &DeploymentRecord) -> StoreResult<()>;
    async fn update_deployment(&self, record: &DeploymentRecord) -> StoreResult<()>;
    async fn delete_deployment(&self, id: Uuid) -> StoreResult<()>;

    // Logs, usage and audit.
    async fn record_request(&self, record: &RequestLogRecord) -> StoreResult<()>;
    async fn add_usage(&self, record: &UsageRecord) -> StoreResult<()>;
    async fn dashboard_stats(&self, user_id: Option<Uuid>) -> StoreResult<DashboardStats>;
    async fn recent_requests(
        &self,
        user_id: Option<Uuid>,
        limit: i64,
    ) -> StoreResult<Vec<RecentRequestRecord>>;
    async fn request_logs(&self, user_id: Uuid, limit: i64) -> StoreResult<Vec<RequestLogRow>>;
    async fn request_log(&self, id: Uuid) -> StoreResult<Option<RequestLogDetail>>;
    async fn request_logs_filtered(
        &self,
        filter: &RequestLogFilter,
    ) -> StoreResult<Vec<ManagedRequestRow>>;
    async fn usage_summary(
        &self,
        since: OffsetDateTime,
        group: UsageGroup,
        limit: i64,
        user_id: Option<Uuid>,
    ) -> StoreResult<Vec<UsageSummaryRecord>>;
    async fn audit(
        &self,
        actor: Option<Uuid>,
        action: &str,
        target: Option<&str>,
        detail: Option<&Value>,
    ) -> StoreResult<()>;
    async fn recent_audit(&self, limit: i64, offset: i64) -> StoreResult<Vec<AuditRecord>>;

    // Batch.
    async fn insert_batch_file(&self, record: &BatchFileRecord) -> StoreResult<()>;
    async fn get_batch_file(&self, user_id: Uuid, id: Uuid)
    -> StoreResult<Option<BatchFileRecord>>;
    async fn batch_file_content(&self, user_id: Uuid, id: Uuid) -> StoreResult<Option<Vec<u8>>>;
    async fn insert_batch_job(
        &self,
        job: &BatchJobRecord,
        items: &[BatchItemRecord],
    ) -> StoreResult<()>;
    async fn get_batch_job(&self, user_id: Uuid, id: Uuid) -> StoreResult<Option<BatchJobRecord>>;
    async fn list_batch_jobs(&self, user_id: Uuid) -> StoreResult<Vec<BatchJobRecord>>;
    async fn list_all_batch_jobs(
        &self,
        limit: i64,
        offset: i64,
    ) -> StoreResult<Vec<BatchJobRecord>>;
    async fn get_batch_job_any(&self, id: Uuid) -> StoreResult<Option<BatchJobRecord>>;
    async fn cancel_batch_job(&self, user_id: Uuid, id: Uuid) -> StoreResult<()>;
    async fn cancel_batch_job_any(&self, id: Uuid) -> StoreResult<()>;
    async fn claim_batch_items(&self, limit: i64) -> StoreResult<Vec<ClaimedBatchItem>>;
    async fn complete_batch_item(
        &self,
        id: Uuid,
        response: &Value,
        usage: Option<&Value>,
    ) -> StoreResult<()>;
    async fn retry_batch_item(
        &self,
        id: Uuid,
        next_attempt_at: OffsetDateTime,
        error: &Value,
    ) -> StoreResult<()>;
    async fn fail_batch_item(&self, id: Uuid, error: &Value) -> StoreResult<()>;
    async fn batch_counts(&self, job_id: Uuid) -> StoreResult<BatchCounts>;
    async fn batch_items_for_output(&self, job_id: Uuid) -> StoreResult<Vec<BatchOutputItem>>;
    async fn set_batch_request_counts(&self, job_id: Uuid, counts: &Value) -> StoreResult<()>;
    async fn finish_batch_job(
        &self,
        job_id: Uuid,
        status: &str,
        output_file_id: Option<Uuid>,
    ) -> StoreResult<()>;
    async fn batch_job(&self, job_id: Uuid) -> StoreResult<Option<BatchJobRecord>>;
    async fn batch_job_token(&self, job_id: Uuid) -> StoreResult<Option<(Uuid, Uuid)>>;
    async fn open_batch_jobs(&self) -> StoreResult<Vec<Uuid>>;
}
