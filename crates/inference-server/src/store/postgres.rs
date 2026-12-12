use async_trait::async_trait;
use serde_json::Value;
use sqlx::{PgPool, Row};
use time::OffsetDateTime;
use uuid::Uuid;

use super::{
    ApiTokenRecord, AuditRecord, BatchCounts, BatchFileRecord, BatchItemRecord, BatchJobRecord,
    BatchOutputItem, ClaimedBatchItem, CurrentUserRecord, DashboardStats, DeploymentRecord,
    ManagedRequestRow, ManagementTokenAuthRecord, ManagementTokenRecord, ModelRecord,
    OidcStateRecord, ProviderRecord, RecentRequestRecord, RequestLogDetail, RequestLogFilter,
    RequestLogRecord, RequestLogRow, Store, StoreError, StoreResult, TokenAuthRecord,
    TokenUsageRecord, UsageGroup, UsageRecord, UsageSummaryRecord, UserRecord,
};

pub struct PostgresStore {
    pool: PgPool,
}

impl PostgresStore {
    pub fn new(pool: PgPool) -> Self {
        Self { pool }
    }

    pub fn pool(&self) -> &PgPool {
        &self.pool
    }
}

#[async_trait]
impl Store for PostgresStore {
    async fn migrate(&self) -> StoreResult<()> {
        sqlx::migrate!("./migrations/postgres")
            .run(&self.pool)
            .await
            .map_err(|error| StoreError::Database(error.to_string()))
    }

    async fn user_by_email(&self, email: &str) -> StoreResult<Option<UserRecord>> {
        Ok(sqlx::query_as(
            "select id, email, name, role, disabled, created_at, last_login_at from users where email = $1",
        )
        .bind(email)
        .fetch_optional(&self.pool)
        .await?)
    }

    async fn user_by_id(&self, id: Uuid) -> StoreResult<Option<UserRecord>> {
        Ok(sqlx::query_as(
            "select id, email, name, role, disabled, created_at, last_login_at from users where id = $1",
        )
        .bind(id)
        .fetch_optional(&self.pool)
        .await?)
    }

    async fn list_users(&self) -> StoreResult<Vec<UserRecord>> {
        Ok(sqlx::query_as(
            "select id, email, name, role, disabled, created_at, last_login_at from users order by email",
        )
        .fetch_all(&self.pool)
        .await?)
    }

    async fn user_by_oidc_link(
        &self,
        issuer: &str,
        subject: &str,
    ) -> StoreResult<Option<UserRecord>> {
        Ok(sqlx::query_as(
            r#"select u.id, u.email, u.name, u.role, u.disabled, u.created_at, u.last_login_at
               from users u join oidc_links l on l.user_id = u.id
               where l.issuer = $1 and l.subject = $2"#,
        )
        .bind(issuer)
        .bind(subject)
        .fetch_optional(&self.pool)
        .await?)
    }

    async fn user_count(&self) -> StoreResult<i64> {
        Ok(sqlx::query_scalar("select count(*) from users")
            .fetch_one(&self.pool)
            .await?)
    }

    async fn insert_user(&self, user: &UserRecord) -> StoreResult<()> {
        sqlx::query(
            "insert into users (id, email, name, role, disabled, created_at, last_login_at) values ($1,$2,$3,$4,$5,$6,$7)",
        )
        .bind(user.id)
        .bind(&user.email)
        .bind(&user.name)
        .bind(&user.role)
        .bind(user.disabled)
        .bind(user.created_at)
        .bind(user.last_login_at)
        .execute(&self.pool)
        .await?;
        Ok(())
    }

    async fn update_user_login(&self, id: Uuid, name: &str) -> StoreResult<()> {
        sqlx::query("update users set name = $2, last_login_at = now() where id = $1")
            .bind(id)
            .bind(name)
            .execute(&self.pool)
            .await?;
        Ok(())
    }

    async fn set_user_role(&self, id: Uuid, role: &str, disabled: bool) -> StoreResult<()> {
        sqlx::query("update users set role = $2, disabled = $3 where id = $1")
            .bind(id)
            .bind(role)
            .bind(disabled)
            .execute(&self.pool)
            .await?;
        Ok(())
    }

    async fn upsert_oidc_link(
        &self,
        issuer: &str,
        subject: &str,
        user_id: Uuid,
        email: &str,
    ) -> StoreResult<()> {
        sqlx::query(
            r#"insert into oidc_links (issuer, subject, user_id, email)
               values ($1,$2,$3,$4)
               on conflict (issuer, subject) do update set user_id = excluded.user_id, email = excluded.email"#,
        )
        .bind(issuer)
        .bind(subject)
        .bind(user_id)
        .bind(email)
        .execute(&self.pool)
        .await?;
        Ok(())
    }

    async fn insert_oidc_state(&self, state: &str, record: &OidcStateRecord) -> StoreResult<()> {
        sqlx::query(
            "insert into oidc_states (state, nonce, pkce_verifier, redirect_to, expires_at) values ($1,$2,$3,$4, now() + interval '10 minutes')",
        )
        .bind(state)
        .bind(&record.nonce)
        .bind(&record.pkce_verifier)
        .bind(&record.redirect_to)
        .execute(&self.pool)
        .await?;
        Ok(())
    }

    async fn take_oidc_state(&self, state: &str) -> StoreResult<Option<OidcStateRecord>> {
        Ok(sqlx::query_as(
            "delete from oidc_states where state = $1 and expires_at > now() returning nonce, pkce_verifier, redirect_to",
        )
        .bind(state)
        .fetch_optional(&self.pool)
        .await?)
    }

    async fn insert_bootstrap_token(
        &self,
        hash: &[u8],
        user_id: Uuid,
        expires_at: OffsetDateTime,
    ) -> StoreResult<()> {
        sqlx::query(
            "insert into bootstrap_tokens (token_hash, user_id, expires_at) values ($1,$2,$3)",
        )
        .bind(hash)
        .bind(user_id)
        .bind(expires_at)
        .execute(&self.pool)
        .await?;
        Ok(())
    }

    async fn consume_bootstrap_token(&self, hash: &[u8]) -> StoreResult<Option<Uuid>> {
        Ok(sqlx::query_scalar(
            "delete from bootstrap_tokens where token_hash = $1 and used_at is null and expires_at > now() returning user_id",
        )
        .bind(hash)
        .fetch_optional(&self.pool)
        .await?)
    }

    async fn create_session(
        &self,
        hash: &str,
        user_id: Uuid,
        expires_at: OffsetDateTime,
    ) -> StoreResult<()> {
        sqlx::query("insert into sessions (id, user_id, expires_at) values ($1,$2,$3)")
            .bind(hash)
            .bind(user_id)
            .bind(expires_at)
            .execute(&self.pool)
            .await?;
        Ok(())
    }

    async fn session_user(&self, hash: &str) -> StoreResult<Option<CurrentUserRecord>> {
        Ok(sqlx::query_as(
            r#"select u.id as user_id, u.email, u.name, u.role
               from sessions s join users u on u.id = s.user_id
               where s.id = $1 and s.expires_at > now() and not u.disabled"#,
        )
        .bind(hash)
        .fetch_optional(&self.pool)
        .await?)
    }

    async fn touch_session(&self, hash: &str) -> StoreResult<()> {
        sqlx::query("update sessions set last_seen_at = now() where id = $1")
            .bind(hash)
            .execute(&self.pool)
            .await?;
        Ok(())
    }

    async fn delete_session(&self, hash: &str) -> StoreResult<()> {
        sqlx::query("delete from sessions where id = $1")
            .bind(hash)
            .execute(&self.pool)
            .await?;
        Ok(())
    }

    async fn authenticate_token(&self, hash: &[u8]) -> StoreResult<Option<TokenAuthRecord>> {
        Ok(sqlx::query_as(
            r#"select t.id as token_id, t.user_id, t.scopes, t.allowed_models, t.log_mode,
                      t.sample_rate, t.prefix, t.expires_at, t.revoked_at,
                      u.email, u.role, u.disabled
               from api_tokens t join users u on u.id = t.user_id
               where t.hash = $1 and t.revoked_at is null
                 and (t.expires_at is null or t.expires_at > now())
                 and not u.disabled"#,
        )
        .bind(hash)
        .fetch_optional(&self.pool)
        .await?)
    }

    async fn touch_token(&self, token_id: Uuid) -> StoreResult<()> {
        sqlx::query("update api_tokens set last_used_at = now() where id = $1")
            .bind(token_id)
            .execute(&self.pool)
            .await?;
        Ok(())
    }

    async fn insert_token(&self, record: &ApiTokenRecord, hash: &[u8]) -> StoreResult<()> {
        sqlx::query(
            r#"insert into api_tokens
               (id,user_id,name,prefix,hash,scopes,allowed_models,log_mode,sample_rate,expires_at,created_at,last_used_at,revoked_at)
               values ($1,$2,$3,$4,$5,$6,$7,$8,$9,$10,$11,$12,$13)"#,
        )
        .bind(record.id)
        .bind(record.user_id)
        .bind(&record.name)
        .bind(&record.prefix)
        .bind(hash)
        .bind(&record.scopes)
        .bind(&record.allowed_models)
        .bind(&record.log_mode)
        .bind(record.sample_rate)
        .bind(record.expires_at)
        .bind(record.created_at)
        .bind(record.last_used_at)
        .bind(record.revoked_at)
        .execute(&self.pool)
        .await?;
        Ok(())
    }

    async fn get_token(
        &self,
        user_id: Uuid,
        token_id: Uuid,
    ) -> StoreResult<Option<ApiTokenRecord>> {
        Ok(sqlx::query_as(
            r#"select id,user_id,name,prefix,scopes,allowed_models,log_mode,sample_rate,
                      expires_at,last_used_at,created_at,revoked_at
               from api_tokens where id = $1 and user_id = $2"#,
        )
        .bind(token_id)
        .bind(user_id)
        .fetch_optional(&self.pool)
        .await?)
    }

    async fn list_tokens(&self, user_id: Uuid) -> StoreResult<Vec<ApiTokenRecord>> {
        Ok(sqlx::query_as(
            r#"select id,user_id,name,prefix,scopes,allowed_models,log_mode,sample_rate,
                      expires_at,last_used_at,created_at,revoked_at
               from api_tokens where user_id = $1 order by created_at desc"#,
        )
        .bind(user_id)
        .fetch_all(&self.pool)
        .await?)
    }

    async fn set_token_log_mode(
        &self,
        user_id: Uuid,
        token_id: Uuid,
        log_mode: &str,
    ) -> StoreResult<()> {
        sqlx::query("update api_tokens set log_mode = $3 where id = $1 and user_id = $2")
            .bind(token_id)
            .bind(user_id)
            .bind(log_mode)
            .execute(&self.pool)
            .await?;
        Ok(())
    }

    async fn revoke_token(&self, user_id: Uuid, token_id: Uuid) -> StoreResult<()> {
        sqlx::query(
            "update api_tokens set revoked_at = now() where id = $1 and user_id = $2 and revoked_at is null",
        )
        .bind(token_id)
        .bind(user_id)
        .execute(&self.pool)
        .await?;
        Ok(())
    }

    async fn token_effective(
        &self,
        user_id: Uuid,
        token_id: Uuid,
    ) -> StoreResult<Option<TokenAuthRecord>> {
        Ok(sqlx::query_as(
            r#"select t.id as token_id, t.user_id, t.scopes, t.allowed_models, t.log_mode,
                      t.sample_rate, t.prefix, t.expires_at, t.revoked_at,
                      u.email, u.role, u.disabled
               from api_tokens t join users u on u.id = t.user_id
               where t.id = $1 and t.user_id = $2"#,
        )
        .bind(token_id)
        .bind(user_id)
        .fetch_optional(&self.pool)
        .await?)
    }

    async fn insert_management_token(
        &self,
        record: &ManagementTokenRecord,
        hash: &[u8],
    ) -> StoreResult<()> {
        sqlx::query(
            r#"insert into management_tokens
               (id,user_id,name,prefix,hash,scopes,expires_at,created_at,last_used_at,revoked_at)
               values ($1,$2,$3,$4,$5,$6,$7,$8,$9,$10)"#,
        )
        .bind(record.id)
        .bind(record.user_id)
        .bind(&record.name)
        .bind(&record.prefix)
        .bind(hash)
        .bind(&record.scopes)
        .bind(record.expires_at)
        .bind(record.created_at)
        .bind(record.last_used_at)
        .bind(record.revoked_at)
        .execute(&self.pool)
        .await?;
        Ok(())
    }

    async fn authenticate_management_token(
        &self,
        hash: &[u8],
    ) -> StoreResult<Option<ManagementTokenAuthRecord>> {
        Ok(sqlx::query_as(
            r#"select t.id as token_id, t.user_id, t.scopes, t.prefix, t.expires_at, t.revoked_at,
                      u.email, u.role, u.disabled
               from management_tokens t join users u on u.id = t.user_id
               where t.hash = $1 and t.revoked_at is null
                 and (t.expires_at is null or t.expires_at > now())
                 and not u.disabled"#,
        )
        .bind(hash)
        .fetch_optional(&self.pool)
        .await?)
    }

    async fn touch_management_token(&self, token_id: Uuid) -> StoreResult<()> {
        sqlx::query("update management_tokens set last_used_at = now() where id = $1")
            .bind(token_id)
            .execute(&self.pool)
            .await?;
        Ok(())
    }

    async fn list_management_tokens(
        &self,
        user_id: Option<Uuid>,
    ) -> StoreResult<Vec<ManagementTokenRecord>> {
        let sql = if user_id.is_some() {
            "select id,user_id,name,prefix,scopes,expires_at,last_used_at,created_at,revoked_at from management_tokens where user_id = $1 order by created_at desc"
        } else {
            "select id,user_id,name,prefix,scopes,expires_at,last_used_at,created_at,revoked_at from management_tokens order by created_at desc"
        };
        let mut query = sqlx::query_as(sql);
        if let Some(user_id) = user_id {
            query = query.bind(user_id);
        }
        Ok(query.fetch_all(&self.pool).await?)
    }

    async fn revoke_management_token(&self, token_id: Uuid) -> StoreResult<()> {
        sqlx::query(
            "update management_tokens set revoked_at = now() where id = $1 and revoked_at is null",
        )
        .bind(token_id)
        .execute(&self.pool)
        .await?;
        Ok(())
    }

    async fn token_usage(&self, user_id: Uuid) -> StoreResult<Vec<TokenUsageRecord>> {
        Ok(sqlx::query_as(
            r#"select token_id,
                      coalesce(sum(requests),0)::bigint as requests,
                      coalesce(sum(prompt_tokens + completion_tokens),0)::bigint as tokens,
                      coalesce(sum(cost),0)::float8 as cost
               from usage_buckets where user_id = $1 group by token_id"#,
        )
        .bind(user_id)
        .fetch_all(&self.pool)
        .await?)
    }

    async fn list_providers(&self) -> StoreResult<Vec<ProviderRecord>> {
        Ok(sqlx::query_as(
            "select id,name,kind,base_url,api_key_ciphertext,headers,timeout_ms,stream_idle_timeout_ms,enabled,inline_media,created_at from providers order by name",
        )
        .fetch_all(&self.pool)
        .await?)
    }

    async fn get_provider(&self, id: Uuid) -> StoreResult<Option<ProviderRecord>> {
        Ok(sqlx::query_as(
            "select id,name,kind,base_url,api_key_ciphertext,headers,timeout_ms,stream_idle_timeout_ms,enabled,inline_media,created_at from providers where id = $1",
        )
        .bind(id)
        .fetch_optional(&self.pool)
        .await?)
    }

    async fn insert_provider(&self, record: &ProviderRecord) -> StoreResult<()> {
        sqlx::query(
            "insert into providers (id,name,kind,base_url,api_key_ciphertext,headers,timeout_ms,stream_idle_timeout_ms,enabled,inline_media,created_at) values ($1,$2,$3,$4,$5,$6,$7,$8,$9,$10,$11)",
        )
        .bind(record.id)
        .bind(&record.name)
        .bind(&record.kind)
        .bind(&record.base_url)
        .bind(&record.api_key_ciphertext)
        .bind(&record.headers)
        .bind(record.timeout_ms)
        .bind(record.stream_idle_timeout_ms)
        .bind(record.enabled)
        .bind(record.inline_media)
        .bind(record.created_at)
        .execute(&self.pool)
        .await?;
        Ok(())
    }

    async fn update_provider(&self, record: &ProviderRecord) -> StoreResult<()> {
        let result = sqlx::query(
            "update providers set name=$2, kind=$3, base_url=$4, api_key_ciphertext=$5, headers=$6, timeout_ms=$7, stream_idle_timeout_ms=$8, enabled=$9, inline_media=$10, updated_at=now() where id=$1",
        )
        .bind(record.id)
        .bind(&record.name)
        .bind(&record.kind)
        .bind(&record.base_url)
        .bind(&record.api_key_ciphertext)
        .bind(&record.headers)
        .bind(record.timeout_ms)
        .bind(record.stream_idle_timeout_ms)
        .bind(record.enabled)
        .bind(record.inline_media)
        .execute(&self.pool)
        .await?;
        if result.rows_affected() == 0 {
            return Err(StoreError::NotFound);
        }
        Ok(())
    }

    async fn delete_provider(&self, id: Uuid) -> StoreResult<()> {
        let result = sqlx::query("delete from providers where id = $1")
            .bind(id)
            .execute(&self.pool)
            .await?;
        if result.rows_affected() == 0 {
            return Err(StoreError::NotFound);
        }
        Ok(())
    }

    async fn set_provider_enabled(&self, id: Uuid, enabled: bool) -> StoreResult<()> {
        sqlx::query("update providers set enabled = $2, updated_at = now() where id = $1")
            .bind(id)
            .bind(enabled)
            .execute(&self.pool)
            .await?;
        Ok(())
    }

    async fn list_models(&self) -> StoreResult<Vec<ModelRecord>> {
        Ok(sqlx::query_as(
            "select id,name,description,context_length,max_completion_tokens,pricing,capabilities,supported_parameters,policy,enabled,created_at from virtual_models order by id",
        )
        .fetch_all(&self.pool)
        .await?)
    }

    async fn get_model(&self, id: &str) -> StoreResult<Option<ModelRecord>> {
        Ok(sqlx::query_as(
            "select id,name,description,context_length,max_completion_tokens,pricing,capabilities,supported_parameters,policy,enabled,created_at from virtual_models where id = $1",
        )
        .bind(id)
        .fetch_optional(&self.pool)
        .await?)
    }

    async fn insert_model(&self, record: &ModelRecord) -> StoreResult<()> {
        sqlx::query(
            "insert into virtual_models (id,name,description,context_length,max_completion_tokens,pricing,capabilities,supported_parameters,policy,enabled,created_at) values ($1,$2,$3,$4,$5,$6,$7,$8,$9,$10,$11)",
        )
        .bind(&record.id)
        .bind(&record.name)
        .bind(&record.description)
        .bind(record.context_length)
        .bind(record.max_completion_tokens)
        .bind(&record.pricing)
        .bind(&record.capabilities)
        .bind(&record.supported_parameters)
        .bind(&record.policy)
        .bind(record.enabled)
        .bind(record.created_at)
        .execute(&self.pool)
        .await?;
        Ok(())
    }

    async fn update_model(&self, record: &ModelRecord) -> StoreResult<()> {
        let result = sqlx::query(
            "update virtual_models set name=$2, description=$3, context_length=$4, max_completion_tokens=$5, pricing=$6, capabilities=$7, supported_parameters=$8, policy=$9, enabled=$10, updated_at=now() where id=$1",
        )
        .bind(&record.id)
        .bind(&record.name)
        .bind(&record.description)
        .bind(record.context_length)
        .bind(record.max_completion_tokens)
        .bind(&record.pricing)
        .bind(&record.capabilities)
        .bind(&record.supported_parameters)
        .bind(&record.policy)
        .bind(record.enabled)
        .execute(&self.pool)
        .await?;
        if result.rows_affected() == 0 {
            return Err(StoreError::NotFound);
        }
        Ok(())
    }

    async fn delete_model(&self, id: &str) -> StoreResult<()> {
        let result = sqlx::query("delete from virtual_models where id = $1")
            .bind(id)
            .execute(&self.pool)
            .await?;
        if result.rows_affected() == 0 {
            return Err(StoreError::NotFound);
        }
        Ok(())
    }

    async fn list_deployments(&self) -> StoreResult<Vec<DeploymentRecord>> {
        Ok(sqlx::query_as(
            "select id,model_id,provider_id,upstream_model,weight,priority,capabilities,pricing,timeout_ms,enabled,created_at from deployments order by model_id, priority, weight desc",
        )
        .fetch_all(&self.pool)
        .await?)
    }

    async fn get_deployment(&self, id: Uuid) -> StoreResult<Option<DeploymentRecord>> {
        Ok(sqlx::query_as(
            "select id,model_id,provider_id,upstream_model,weight,priority,capabilities,pricing,timeout_ms,enabled,created_at from deployments where id = $1",
        )
        .bind(id)
        .fetch_optional(&self.pool)
        .await?)
    }

    async fn insert_deployment(&self, record: &DeploymentRecord) -> StoreResult<()> {
        sqlx::query(
            "insert into deployments (id,model_id,provider_id,upstream_model,weight,priority,capabilities,pricing,timeout_ms,enabled,created_at) values ($1,$2,$3,$4,$5,$6,$7,$8,$9,$10,$11)",
        )
        .bind(record.id)
        .bind(&record.model_id)
        .bind(record.provider_id)
        .bind(&record.upstream_model)
        .bind(record.weight)
        .bind(record.priority)
        .bind(&record.capabilities)
        .bind(&record.pricing)
        .bind(record.timeout_ms)
        .bind(record.enabled)
        .bind(record.created_at)
        .execute(&self.pool)
        .await?;
        Ok(())
    }

    async fn update_deployment(&self, record: &DeploymentRecord) -> StoreResult<()> {
        let result = sqlx::query(
            "update deployments set model_id=$2, provider_id=$3, upstream_model=$4, weight=$5, priority=$6, capabilities=$7, pricing=$8, timeout_ms=$9, enabled=$10, updated_at=now() where id=$1",
        )
        .bind(record.id)
        .bind(&record.model_id)
        .bind(record.provider_id)
        .bind(&record.upstream_model)
        .bind(record.weight)
        .bind(record.priority)
        .bind(&record.capabilities)
        .bind(&record.pricing)
        .bind(record.timeout_ms)
        .bind(record.enabled)
        .execute(&self.pool)
        .await?;
        if result.rows_affected() == 0 {
            return Err(StoreError::NotFound);
        }
        Ok(())
    }

    async fn delete_deployment(&self, id: Uuid) -> StoreResult<()> {
        let result = sqlx::query("delete from deployments where id = $1")
            .bind(id)
            .execute(&self.pool)
            .await?;
        if result.rows_affected() == 0 {
            return Err(StoreError::NotFound);
        }
        Ok(())
    }

    async fn record_request(&self, record: &RequestLogRecord) -> StoreResult<()> {
        sqlx::query(
            r#"insert into request_logs
               (id,request_id,user_id,token_id,model,provider,deployment_id,operation,status,
                error_kind,error_message,latency_ms,first_token_ms,prompt_tokens,completion_tokens,
                total_tokens,cost,cancelled,request_body,response_body,created_at)
               values ($1,$2,$3,$4,$5,$6,$7,$8,$9,$10,$11,$12,$13,$14,$15,$16,$17::numeric,$18,$19,$20,$21)"#,
        )
        .bind(record.id)
        .bind(&record.request_id)
        .bind(record.user_id)
        .bind(record.token_id)
        .bind(&record.model)
        .bind(&record.provider)
        .bind(record.deployment_id)
        .bind(&record.operation)
        .bind(record.status)
        .bind(&record.error_kind)
        .bind(&record.error_message)
        .bind(record.latency_ms)
        .bind(record.first_token_ms)
        .bind(record.prompt_tokens)
        .bind(record.completion_tokens)
        .bind(record.total_tokens)
        .bind(record.cost)
        .bind(record.cancelled)
        .bind(&record.request_body)
        .bind(&record.response_body)
        .bind(record.created_at)
        .execute(&self.pool)
        .await?;
        Ok(())
    }

    async fn add_usage(&self, record: &UsageRecord) -> StoreResult<()> {
        sqlx::query(
            r#"insert into usage_buckets
               (bucket,token_id,user_id,model,requests,errors,prompt_tokens,completion_tokens,cost,latency_sum_ms,first_token_sum_ms)
               values (date_trunc('hour',$1),$2,$3,$4,$5,$6,$7,$8,$9::numeric,$10,$11)
               on conflict (token_id, model, bucket) do update set
                 requests = usage_buckets.requests + excluded.requests,
                 errors = usage_buckets.errors + excluded.errors,
                 prompt_tokens = usage_buckets.prompt_tokens + excluded.prompt_tokens,
                 completion_tokens = usage_buckets.completion_tokens + excluded.completion_tokens,
                 cost = usage_buckets.cost + excluded.cost,
                 latency_sum_ms = usage_buckets.latency_sum_ms + excluded.latency_sum_ms,
                 first_token_sum_ms = usage_buckets.first_token_sum_ms + excluded.first_token_sum_ms"#,
        )
        .bind(record.bucket)
        .bind(record.token_id)
        .bind(record.user_id)
        .bind(&record.model)
        .bind(record.requests)
        .bind(record.errors)
        .bind(record.prompt_tokens)
        .bind(record.completion_tokens)
        .bind(record.cost)
        .bind(record.latency_ms)
        .bind(record.first_token_ms)
        .execute(&self.pool)
        .await?;
        Ok(())
    }

    async fn dashboard_stats(&self, user_id: Option<Uuid>) -> StoreResult<DashboardStats> {
        let (requests, tokens, cost): (i64, i64, f64) = sqlx::query_as(
            r#"select coalesce(sum(requests),0)::bigint as requests,
                      coalesce(sum(prompt_tokens + completion_tokens),0)::bigint as tokens,
                      coalesce(sum(cost),0)::float8 as cost
               from usage_buckets
               where bucket > date_trunc('hour', now()) - interval '24 hours'
                 and ($1::uuid is null or user_id = $1)"#,
        )
        .bind(user_id)
        .fetch_one(&self.pool)
        .await?;
        let users: i64 = sqlx::query_scalar("select count(*) from users")
            .fetch_one(&self.pool)
            .await?;
        let models: i64 = sqlx::query_scalar("select count(*) from virtual_models where enabled")
            .fetch_one(&self.pool)
            .await?;
        let active_tokens: i64 = sqlx::query_scalar(
            r#"select count(*) from api_tokens
               where revoked_at is null
                 and (expires_at is null or expires_at > now())
                 and ($1::uuid is null or user_id = $1)"#,
        )
        .bind(user_id)
        .fetch_one(&self.pool)
        .await?;
        Ok(DashboardStats {
            requests,
            tokens,
            cost,
            users,
            models,
            active_tokens,
        })
    }

    async fn recent_requests(
        &self,
        user_id: Option<Uuid>,
        limit: i64,
    ) -> StoreResult<Vec<RecentRequestRecord>> {
        Ok(sqlx::query_as(
            r#"select model,operation,status,total_tokens,latency_ms,created_at
               from request_logs
               where ($1::uuid is null or user_id = $1)
               order by created_at desc limit $2"#,
        )
        .bind(user_id)
        .bind(limit)
        .fetch_all(&self.pool)
        .await?)
    }

    async fn request_logs(&self, user_id: Uuid, limit: i64) -> StoreResult<Vec<RequestLogRow>> {
        Ok(sqlx::query_as(
            r#"select l.id,l.created_at,l.model,l.operation,l.status,t.prefix as token_prefix,
                      l.total_tokens,l.latency_ms,l.first_token_ms,l.error_message,
                      (l.request_body is not null or l.response_body is not null) as has_bodies
               from request_logs l left join api_tokens t on t.id = l.token_id
               where l.user_id = $1
               order by l.created_at desc, l.id desc limit $2"#,
        )
        .bind(user_id)
        .bind(limit)
        .fetch_all(&self.pool)
        .await?)
    }

    async fn request_log(&self, id: Uuid) -> StoreResult<Option<RequestLogDetail>> {
        let row = sqlx::query(
            r#"select l.id,l.request_id,l.user_id,l.token_id,l.model,l.provider,l.deployment_id,
                      l.operation,l.status,l.error_kind,l.error_message,
                      l.latency_ms::bigint as latency_ms,
                      l.first_token_ms::bigint as first_token_ms,
                      l.prompt_tokens,l.completion_tokens,l.total_tokens,
                      l.cost::float8 as cost,l.cancelled,l.request_body,l.response_body,
                      l.created_at,t.prefix as token_prefix
               from request_logs l left join api_tokens t on t.id = l.token_id
               where l.id = $1"#,
        )
        .bind(id)
        .fetch_optional(&self.pool)
        .await?;
        row.map(|row| {
            Ok(RequestLogDetail {
                record: RequestLogRecord {
                    id: row.try_get("id")?,
                    request_id: row.try_get("request_id")?,
                    user_id: row.try_get("user_id")?,
                    token_id: row.try_get("token_id")?,
                    model: row.try_get("model")?,
                    provider: row.try_get("provider")?,
                    deployment_id: row.try_get("deployment_id")?,
                    operation: row.try_get("operation")?,
                    status: row.try_get("status")?,
                    error_kind: row.try_get("error_kind")?,
                    error_message: row.try_get("error_message")?,
                    latency_ms: row.try_get("latency_ms")?,
                    first_token_ms: row.try_get("first_token_ms")?,
                    prompt_tokens: row.try_get("prompt_tokens")?,
                    completion_tokens: row.try_get("completion_tokens")?,
                    total_tokens: row.try_get("total_tokens")?,
                    cost: row.try_get("cost")?,
                    cancelled: row.try_get("cancelled")?,
                    request_body: row.try_get("request_body")?,
                    response_body: row.try_get("response_body")?,
                    created_at: row.try_get("created_at")?,
                },
                token_prefix: row.try_get("token_prefix")?,
            })
        })
        .transpose()
    }

    async fn request_logs_filtered(
        &self,
        filter: &RequestLogFilter,
    ) -> StoreResult<Vec<ManagedRequestRow>> {
        let mut query = sqlx::QueryBuilder::<sqlx::Postgres>::new(
            r#"select l.id,l.request_id,l.model,l.provider,l.operation,l.status,l.error_kind,
                      l.error_message,l.latency_ms,l.prompt_tokens,l.completion_tokens,
                      l.total_tokens,l.cost::float8 as cost,l.cancelled,l.user_id,l.token_id,
                      t.prefix as token_prefix,l.created_at
               from request_logs l left join api_tokens t on t.id = l.token_id
               where true"#,
        );
        if let Some(model) = &filter.model {
            query.push(" and l.model = ").push_bind(model);
        }
        if let Some(status) = filter.status {
            query.push(" and l.status = ").push_bind(status);
        }
        if let Some(user_id) = filter.user_id {
            query.push(" and l.user_id = ").push_bind(user_id);
        }
        if let Some(token_id) = filter.token_id {
            query.push(" and l.token_id = ").push_bind(token_id);
        }
        if let Some(operation) = &filter.operation {
            query.push(" and l.operation = ").push_bind(operation);
        }
        query
            .push(" order by l.created_at desc, l.id desc limit ")
            .push_bind(filter.limit)
            .push(" offset ")
            .push_bind(filter.offset);
        Ok(query.build_query_as().fetch_all(&self.pool).await?)
    }

    async fn usage_summary(
        &self,
        since: OffsetDateTime,
        group: UsageGroup,
        limit: i64,
        user_id: Option<Uuid>,
    ) -> StoreResult<Vec<UsageSummaryRecord>> {
        let key = match group {
            UsageGroup::Model => "model",
            UsageGroup::User => "user_id::text",
            UsageGroup::Token => "token_id::text",
        };
        let sql = format!(
            r#"select {key} as key,
                      coalesce(sum(requests),0)::bigint as requests,
                      coalesce(sum(errors),0)::bigint as errors,
                      coalesce(sum(prompt_tokens),0)::bigint as prompt_tokens,
                      coalesce(sum(completion_tokens),0)::bigint as completion_tokens,
                      coalesce(sum(cost),0)::float8 as cost
               from usage_buckets
               where bucket >= $1 and ($3::uuid is null or user_id = $3)
               group by {key} order by requests desc limit $2"#
        );
        Ok(sqlx::query_as(sqlx::AssertSqlSafe(sql))
            .bind(since)
            .bind(limit)
            .bind(user_id)
            .fetch_all(&self.pool)
            .await?)
    }

    async fn audit(
        &self,
        actor: Option<Uuid>,
        action: &str,
        target: Option<&str>,
        detail: Option<&Value>,
    ) -> StoreResult<()> {
        sqlx::query(
            "insert into audit_log (id,actor_user_id,action,target,detail) values ($1,$2,$3,$4,$5)",
        )
        .bind(Uuid::now_v7())
        .bind(actor)
        .bind(action)
        .bind(target)
        .bind(detail)
        .execute(&self.pool)
        .await?;
        Ok(())
    }

    async fn recent_audit(&self, limit: i64, offset: i64) -> StoreResult<Vec<AuditRecord>> {
        Ok(sqlx::query_as(
            "select id,actor_user_id,action,target,detail,created_at from audit_log order by created_at desc, id desc limit $1 offset $2",
        )
        .bind(limit)
        .bind(offset)
        .fetch_all(&self.pool)
        .await?)
    }

    async fn insert_batch_file(&self, record: &BatchFileRecord) -> StoreResult<()> {
        sqlx::query(
            "insert into batch_files (id,user_id,token_id,filename,purpose,bytes,content,created_at,expires_at) values ($1,$2,$3,$4,$5,$6,$7,$8,$9)",
        )
        .bind(record.id)
        .bind(record.user_id)
        .bind(record.token_id)
        .bind(&record.filename)
        .bind(&record.purpose)
        .bind(record.bytes)
        .bind(&record.content)
        .bind(record.created_at)
        .bind(record.expires_at)
        .execute(&self.pool)
        .await?;
        Ok(())
    }

    async fn get_batch_file(
        &self,
        user_id: Uuid,
        id: Uuid,
    ) -> StoreResult<Option<BatchFileRecord>> {
        Ok(sqlx::query_as(
            "select id,user_id,token_id,filename,purpose,bytes,content,created_at,expires_at from batch_files where id = $1 and user_id = $2",
        )
        .bind(id)
        .bind(user_id)
        .fetch_optional(&self.pool)
        .await?)
    }

    async fn batch_file_content(&self, user_id: Uuid, id: Uuid) -> StoreResult<Option<Vec<u8>>> {
        Ok(
            sqlx::query_scalar("select content from batch_files where id = $1 and user_id = $2")
                .bind(id)
                .bind(user_id)
                .fetch_optional(&self.pool)
                .await?,
        )
    }

    async fn insert_batch_job(
        &self,
        job: &BatchJobRecord,
        items: &[BatchItemRecord],
    ) -> StoreResult<()> {
        let mut tx = self.pool.begin().await?;
        sqlx::query(
            r#"insert into batch_jobs
               (id,user_id,token_id,input_file_id,endpoint,completion_window,status,output_file_id,
                error_file_id,request_counts,metadata,cancel_requested,created_at,started_at,completed_at)
               values ($1,$2,$3,$4,$5,$6,$7,$8,$9,$10,$11,$12,$13,$14,$15)"#,
        )
        .bind(job.id)
        .bind(job.user_id)
        .bind(job.token_id)
        .bind(job.input_file_id)
        .bind(&job.endpoint)
        .bind(&job.completion_window)
        .bind(&job.status)
        .bind(job.output_file_id)
        .bind(job.error_file_id)
        .bind(&job.request_counts)
        .bind(&job.metadata)
        .bind(job.cancel_requested)
        .bind(job.created_at)
        .bind(job.started_at)
        .bind(job.completed_at)
        .execute(&mut *tx)
        .await?;
        for item in items {
            sqlx::query(
                "insert into batch_items (id,batch_id,custom_id,method,url,body,state,attempts,next_attempt_at) values ($1,$2,$3,$4,$5,$6,$7,$8,$9)",
            )
            .bind(item.id)
            .bind(item.batch_id)
            .bind(&item.custom_id)
            .bind(&item.method)
            .bind(&item.url)
            .bind(&item.body)
            .bind(&item.state)
            .bind(item.attempts)
            .bind(item.next_attempt_at)
            .execute(&mut *tx)
            .await?;
        }
        tx.commit().await?;
        Ok(())
    }

    async fn get_batch_job(&self, user_id: Uuid, id: Uuid) -> StoreResult<Option<BatchJobRecord>> {
        Ok(sqlx::query_as(
            r#"select id,user_id,token_id,input_file_id,endpoint,completion_window,status,
                      output_file_id,error_file_id,request_counts,metadata,cancel_requested,
                      created_at,started_at,completed_at
               from batch_jobs where id = $1 and user_id = $2"#,
        )
        .bind(id)
        .bind(user_id)
        .fetch_optional(&self.pool)
        .await?)
    }

    async fn list_batch_jobs(&self, user_id: Uuid) -> StoreResult<Vec<BatchJobRecord>> {
        Ok(sqlx::query_as(
            r#"select id,user_id,token_id,input_file_id,endpoint,completion_window,status,
                      output_file_id,error_file_id,request_counts,metadata,cancel_requested,
                      created_at,started_at,completed_at
               from batch_jobs where user_id = $1 order by created_at desc limit 100"#,
        )
        .bind(user_id)
        .fetch_all(&self.pool)
        .await?)
    }

    async fn list_all_batch_jobs(
        &self,
        limit: i64,
        offset: i64,
    ) -> StoreResult<Vec<BatchJobRecord>> {
        Ok(sqlx::query_as(
            r#"select id,user_id,token_id,input_file_id,endpoint,completion_window,status,
                      output_file_id,error_file_id,request_counts,metadata,cancel_requested,
                      created_at,started_at,completed_at
               from batch_jobs order by created_at desc limit $1 offset $2"#,
        )
        .bind(limit)
        .bind(offset)
        .fetch_all(&self.pool)
        .await?)
    }

    async fn get_batch_job_any(&self, id: Uuid) -> StoreResult<Option<BatchJobRecord>> {
        Ok(sqlx::query_as(
            r#"select id,user_id,token_id,input_file_id,endpoint,completion_window,status,
                      output_file_id,error_file_id,request_counts,metadata,cancel_requested,
                      created_at,started_at,completed_at
               from batch_jobs where id = $1"#,
        )
        .bind(id)
        .fetch_optional(&self.pool)
        .await?)
    }

    async fn cancel_batch_job(&self, user_id: Uuid, id: Uuid) -> StoreResult<()> {
        sqlx::query(
            "update batch_jobs set cancel_requested = true, status = 'cancelling' where id = $1 and user_id = $2 and status in ('in_progress','finalizing')",
        )
        .bind(id)
        .bind(user_id)
        .execute(&self.pool)
        .await?;
        Ok(())
    }

    async fn cancel_batch_job_any(&self, id: Uuid) -> StoreResult<()> {
        sqlx::query(
            "update batch_jobs set cancel_requested = true, status = 'cancelling' where id = $1 and status in ('in_progress','finalizing')",
        )
        .bind(id)
        .execute(&self.pool)
        .await?;
        Ok(())
    }

    async fn claim_batch_items(&self, limit: i64) -> StoreResult<Vec<ClaimedBatchItem>> {
        let mut tx = self.pool.begin().await?;
        let items: Vec<ClaimedBatchItem> = sqlx::query_as(
            r#"select i.id, i.batch_id, i.custom_id, i.url, i.body, i.attempts, j.user_id, j.token_id
               from batch_items i join batch_jobs j on j.id = i.batch_id
               where i.state = 'pending' and i.next_attempt_at <= now()
                 and j.status in ('in_progress','finalizing') and j.cancel_requested = false
               order by i.next_attempt_at
               limit $1
               for update of i skip locked"#,
        )
        .bind(limit)
        .fetch_all(&mut *tx)
        .await?;
        for item in &items {
            sqlx::query(
                "update batch_items set state = 'running', updated_at = now() where id = $1",
            )
            .bind(item.id)
            .execute(&mut *tx)
            .await?;
        }
        tx.commit().await?;
        Ok(items)
    }

    async fn complete_batch_item(
        &self,
        id: Uuid,
        response: &Value,
        usage: Option<&Value>,
    ) -> StoreResult<()> {
        sqlx::query(
            "update batch_items set state='completed', attempts=attempts+1, response=$2, usage=$3, error=null, updated_at=now() where id=$1",
        )
        .bind(id)
        .bind(response)
        .bind(usage)
        .execute(&self.pool)
        .await?;
        Ok(())
    }

    async fn retry_batch_item(
        &self,
        id: Uuid,
        next_attempt_at: OffsetDateTime,
        error: &Value,
    ) -> StoreResult<()> {
        sqlx::query(
            "update batch_items set state='pending', attempts=attempts+1, next_attempt_at=$2, error=$3, updated_at=now() where id=$1",
        )
        .bind(id)
        .bind(next_attempt_at)
        .bind(error)
        .execute(&self.pool)
        .await?;
        Ok(())
    }

    async fn fail_batch_item(&self, id: Uuid, error: &Value) -> StoreResult<()> {
        sqlx::query(
            "update batch_items set state='failed', attempts=attempts+1, error=$2, updated_at=now() where id=$1",
        )
        .bind(id)
        .bind(error)
        .execute(&self.pool)
        .await?;
        Ok(())
    }

    async fn batch_counts(&self, job_id: Uuid) -> StoreResult<BatchCounts> {
        let row = sqlx::query(
            r#"select count(*) as total,
                      count(*) filter (where state='completed') as completed,
                      count(*) filter (where state='failed') as failed,
                      count(*) filter (where state in ('pending','running')) as open
               from batch_items where batch_id=$1"#,
        )
        .bind(job_id)
        .fetch_one(&self.pool)
        .await?;
        Ok(BatchCounts {
            total: row.try_get("total")?,
            completed: row.try_get("completed")?,
            failed: row.try_get("failed")?,
            open: row.try_get("open")?,
        })
    }

    async fn batch_items_for_output(&self, job_id: Uuid) -> StoreResult<Vec<BatchOutputItem>> {
        Ok(sqlx::query_as(
            "select id,custom_id,response,error from batch_items where batch_id=$1 order by created_at",
        )
        .bind(job_id)
        .fetch_all(&self.pool)
        .await?)
    }

    async fn set_batch_request_counts(&self, job_id: Uuid, counts: &Value) -> StoreResult<()> {
        sqlx::query("update batch_jobs set request_counts=$2 where id=$1")
            .bind(job_id)
            .bind(counts)
            .execute(&self.pool)
            .await?;
        Ok(())
    }

    async fn finish_batch_job(
        &self,
        job_id: Uuid,
        status: &str,
        output_file_id: Option<Uuid>,
    ) -> StoreResult<()> {
        sqlx::query(
            "update batch_jobs set status=$2, output_file_id=$3, completed_at=now() where id=$1",
        )
        .bind(job_id)
        .bind(status)
        .bind(output_file_id)
        .execute(&self.pool)
        .await?;
        Ok(())
    }

    async fn open_batch_jobs(&self) -> StoreResult<Vec<Uuid>> {
        Ok(sqlx::query_scalar(
            "select id from batch_jobs where status in ('in_progress','finalizing','cancelling')",
        )
        .fetch_all(&self.pool)
        .await?)
    }

    async fn batch_job(&self, job_id: Uuid) -> StoreResult<Option<BatchJobRecord>> {
        Ok(sqlx::query_as(
            r#"select id,user_id,token_id,input_file_id,endpoint,completion_window,status,
                      output_file_id,error_file_id,request_counts,metadata,cancel_requested,
                      created_at,started_at,completed_at
               from batch_jobs where id = $1"#,
        )
        .bind(job_id)
        .fetch_optional(&self.pool)
        .await?)
    }

    async fn batch_job_token(&self, job_id: Uuid) -> StoreResult<Option<(Uuid, Uuid)>> {
        let row = sqlx::query("select user_id,token_id from batch_jobs where id=$1")
            .bind(job_id)
            .fetch_optional(&self.pool)
            .await?;
        row.map(|row| Ok((row.try_get("user_id")?, row.try_get("token_id")?)))
            .transpose()
    }
}
