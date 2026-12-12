use async_trait::async_trait;
use serde_json::Value;
use time::OffsetDateTime;
use turso::transaction::TransactionBehavior;
use turso::{Builder, Connection, Database, Row, Value as TursoValue, params, params_from_iter};
use uuid::Uuid;

use super::{
    ApiTokenRecord, AuditRecord, BatchCounts, BatchFileRecord, BatchItemRecord, BatchJobRecord,
    BatchOutputItem, ClaimedBatchItem, CurrentUserRecord, DashboardStats, DeploymentRecord,
    ManagedRequestRow, ManagementTokenAuthRecord, ManagementTokenRecord, ModelRecord,
    OidcStateRecord, ProviderRecord, RecentRequestRecord, RequestLogDetail, RequestLogFilter,
    RequestLogRecord, RequestLogRow, Store, StoreError, StoreResult, TokenAuthRecord,
    TokenUsageRecord, UsageGroup, UsageRecord, UsageSummaryRecord, UserRecord,
};

pub struct TursoStore {
    db: Database,
}

impl TursoStore {
    pub async fn open(path: &str) -> StoreResult<Self> {
        if let Some(parent) = std::path::Path::new(path).parent()
            && !parent.as_os_str().is_empty()
        {
            std::fs::create_dir_all(parent)
                .map_err(|error| StoreError::Database(error.to_string()))?;
        }
        let db = Builder::new_local(path)
            .build()
            .await
            .map_err(|error| StoreError::Database(error.to_string()))?;
        Ok(Self { db })
    }

    fn conn(&self) -> StoreResult<Connection> {
        self.db
            .connect()
            .map_err(|error| StoreError::Database(error.to_string()))
    }
}

fn now() -> i64 {
    OffsetDateTime::now_utc().unix_timestamp()
}

async fn migration_applied(conn: &Connection, version: i64) -> StoreResult<bool> {
    let mut rows = conn
        .query(
            "select 1 from schema_migrations where version = ?1",
            params![version],
        )
        .await?;
    Ok(rows.next().await?.is_some())
}

fn ts(value: i64) -> StoreResult<OffsetDateTime> {
    OffsetDateTime::from_unix_timestamp(value)
        .map_err(|error| StoreError::Invalid(format!("timestamp: {error}")))
}

fn value(row: &Row, index: usize) -> StoreResult<TursoValue> {
    row.get_value(index).map_err(Into::into)
}

fn text(row: &Row, index: usize) -> StoreResult<String> {
    match value(row, index)? {
        TursoValue::Text(text) => Ok(text),
        other => Err(StoreError::Invalid(format!("expected text, got {other:?}"))),
    }
}

fn opt_text(row: &Row, index: usize) -> StoreResult<Option<String>> {
    match value(row, index)? {
        TursoValue::Text(text) => Ok(Some(text)),
        TursoValue::Null => Ok(None),
        other => Err(StoreError::Invalid(format!("expected text, got {other:?}"))),
    }
}

fn integer(row: &Row, index: usize) -> StoreResult<i64> {
    match value(row, index)? {
        TursoValue::Integer(value) => Ok(value),
        TursoValue::Real(value) if value.fract() == 0.0 => Ok(value as i64),
        other => Err(StoreError::Invalid(format!(
            "expected integer, got {other:?}"
        ))),
    }
}

fn opt_integer(row: &Row, index: usize) -> StoreResult<Option<i64>> {
    match value(row, index)? {
        TursoValue::Integer(value) => Ok(Some(value)),
        TursoValue::Real(value) if value.fract() == 0.0 => Ok(Some(value as i64)),
        TursoValue::Null => Ok(None),
        other => Err(StoreError::Invalid(format!(
            "expected integer, got {other:?}"
        ))),
    }
}

fn real(row: &Row, index: usize) -> StoreResult<f64> {
    match value(row, index)? {
        TursoValue::Real(value) => Ok(value),
        TursoValue::Integer(value) => Ok(value as f64),
        other => Err(StoreError::Invalid(format!("expected real, got {other:?}"))),
    }
}

fn boolean(row: &Row, index: usize) -> StoreResult<bool> {
    Ok(integer(row, index)? != 0)
}

fn blob(row: &Row, index: usize) -> StoreResult<Vec<u8>> {
    match value(row, index)? {
        TursoValue::Blob(value) => Ok(value),
        other => Err(StoreError::Invalid(format!("expected blob, got {other:?}"))),
    }
}

fn opt_blob(row: &Row, index: usize) -> StoreResult<Option<Vec<u8>>> {
    match value(row, index)? {
        TursoValue::Blob(value) => Ok(Some(value)),
        TursoValue::Null => Ok(None),
        other => Err(StoreError::Invalid(format!("expected blob, got {other:?}"))),
    }
}

fn json(row: &Row, index: usize) -> StoreResult<Value> {
    serde_json::from_str(&text(row, index)?)
        .map_err(|error| StoreError::Invalid(format!("json: {error}")))
}

fn opt_json(row: &Row, index: usize) -> StoreResult<Option<Value>> {
    opt_text(row, index)?
        .map(|text| {
            serde_json::from_str(&text)
                .map_err(|error| StoreError::Invalid(format!("json: {error}")))
        })
        .transpose()
}

fn json_text(value: &Value) -> StoreResult<String> {
    serde_json::to_string(value).map_err(|error| StoreError::Invalid(error.to_string()))
}

fn opt_json_text(value: Option<&Value>) -> StoreResult<Option<String>> {
    value.map(json_text).transpose()
}

#[async_trait]
impl Store for TursoStore {
    async fn migrate(&self) -> StoreResult<()> {
        let conn = self.conn()?;
        conn.execute_batch(include_str!("../../migrations/turso/0001_init.sql"))
            .await?;
        conn.execute(
            "insert or ignore into schema_migrations (version, applied_at) values (1, ?1)",
            params![now()],
        )
        .await?;
        conn.execute_batch(include_str!(
            "../../migrations/turso/0002_management_tokens.sql"
        ))
        .await?;
        conn.execute(
            "insert or ignore into schema_migrations (version, applied_at) values (2, ?1)",
            params![now()],
        )
        .await?;
        if !migration_applied(&conn, 3).await? {
            conn.execute_batch(include_str!(
                "../../migrations/turso/0003_provider_inline_media.sql"
            ))
            .await?;
            conn.execute(
                "insert or ignore into schema_migrations (version, applied_at) values (3, ?1)",
                params![now()],
            )
            .await?;
        }
        if !migration_applied(&conn, 4).await? {
            conn.execute_batch(include_str!(
                "../../migrations/turso/0004_provider_stream_idle_timeout.sql"
            ))
            .await?;
            conn.execute(
                "insert or ignore into schema_migrations (version, applied_at) values (4, ?1)",
                params![now()],
            )
            .await?;
        }
        Ok(())
    }

    async fn user_by_email(&self, email: &str) -> StoreResult<Option<UserRecord>> {
        let conn = self.conn()?;
        let mut rows = conn
            .query(
                "select id,email,name,role,disabled,created_at,last_login_at from users where email = ?1",
                params![email],
            )
            .await?;
        let Some(row) = rows.next().await? else {
            return Ok(None);
        };
        Ok(Some(UserRecord {
            id: Uuid::parse_str(&text(&row, 0)?)
                .map_err(|error| StoreError::Invalid(error.to_string()))?,
            email: text(&row, 1)?,
            name: text(&row, 2)?,
            role: text(&row, 3)?,
            disabled: boolean(&row, 4)?,
            created_at: ts(integer(&row, 5)?)?,
            last_login_at: opt_integer(&row, 6)?.map(ts).transpose()?,
        }))
    }

    async fn user_by_id(&self, id: Uuid) -> StoreResult<Option<UserRecord>> {
        let conn = self.conn()?;
        let mut rows = conn
            .query(
                "select id,email,name,role,disabled,created_at,last_login_at from users where id = ?1",
                params![id.to_string()],
            )
            .await?;
        let Some(row) = rows.next().await? else {
            return Ok(None);
        };
        Ok(Some(user_record(&row)?))
    }

    async fn list_users(&self) -> StoreResult<Vec<UserRecord>> {
        let conn = self.conn()?;
        let mut rows = conn
            .query(
                "select id,email,name,role,disabled,created_at,last_login_at from users order by email",
                (),
            )
            .await?;
        let mut records = Vec::new();
        while let Some(row) = rows.next().await? {
            records.push(user_record(&row)?);
        }
        Ok(records)
    }

    async fn user_by_oidc_link(
        &self,
        issuer: &str,
        subject: &str,
    ) -> StoreResult<Option<UserRecord>> {
        let conn = self.conn()?;
        let mut rows = conn
            .query(
                r#"select u.id,u.email,u.name,u.role,u.disabled,u.created_at,u.last_login_at
                   from users u join oidc_links l on l.user_id=u.id
                   where l.issuer=?1 and l.subject=?2"#,
                params![issuer, subject],
            )
            .await?;
        let Some(row) = rows.next().await? else {
            return Ok(None);
        };
        Ok(Some(user_record(&row)?))
    }

    async fn user_count(&self) -> StoreResult<i64> {
        let conn = self.conn()?;
        let mut rows = conn.query("select count(*) from users", ()).await?;
        let Some(row) = rows.next().await? else {
            return Ok(0);
        };
        integer(&row, 0)
    }

    async fn insert_user(&self, user: &UserRecord) -> StoreResult<()> {
        let conn = self.conn()?;
        conn.execute(
            "insert into users (id,email,name,role,disabled,created_at,last_login_at) values (?1,?2,?3,?4,?5,?6,?7)",
            params![
                user.id.to_string(),
                user.email.clone(),
                user.name.clone(),
                user.role.clone(),
                user.disabled,
                user.created_at.unix_timestamp(),
                user.last_login_at.map(|value| value.unix_timestamp())
            ],
        )
        .await?;
        Ok(())
    }

    async fn update_user_login(&self, id: Uuid, name: &str) -> StoreResult<()> {
        let conn = self.conn()?;
        conn.execute(
            "update users set name = ?2, last_login_at = ?3 where id = ?1",
            params![id.to_string(), name, now()],
        )
        .await?;
        Ok(())
    }

    async fn set_user_role(&self, id: Uuid, role: &str, disabled: bool) -> StoreResult<()> {
        let conn = self.conn()?;
        conn.execute(
            "update users set role = ?2, disabled = ?3 where id = ?1",
            params![id.to_string(), role, disabled],
        )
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
        let conn = self.conn()?;
        conn.execute(
            r#"insert into oidc_links (issuer,subject,user_id,email,created_at)
               values (?1,?2,?3,?4,?5)
               on conflict (issuer,subject) do update set user_id=excluded.user_id, email=excluded.email"#,
            params![issuer, subject, user_id.to_string(), email, now()],
        )
        .await?;
        Ok(())
    }

    async fn insert_oidc_state(&self, state: &str, record: &OidcStateRecord) -> StoreResult<()> {
        let conn = self.conn()?;
        conn.execute(
            "insert into oidc_states (state,nonce,pkce_verifier,redirect_to,created_at,expires_at) values (?1,?2,?3,?4,?5,?6)",
            params![
                state,
                record.nonce.clone(),
                record.pkce_verifier.clone(),
                record.redirect_to.clone(),
                now(),
                now() + 600
            ],
        )
        .await?;
        Ok(())
    }

    async fn take_oidc_state(&self, state: &str) -> StoreResult<Option<OidcStateRecord>> {
        let conn = self.conn()?;
        let mut rows = conn
            .query(
                "delete from oidc_states where state = ?1 and expires_at > ?2 returning nonce,pkce_verifier,redirect_to",
                params![state, now()],
            )
            .await?;
        let Some(row) = rows.next().await? else {
            return Ok(None);
        };
        Ok(Some(OidcStateRecord {
            nonce: text(&row, 0)?,
            pkce_verifier: text(&row, 1)?,
            redirect_to: text(&row, 2)?,
        }))
    }

    async fn insert_bootstrap_token(
        &self,
        hash: &[u8],
        user_id: Uuid,
        expires_at: OffsetDateTime,
    ) -> StoreResult<()> {
        let conn = self.conn()?;
        conn.execute(
            "insert into bootstrap_tokens (token_hash,user_id,created_at,expires_at) values (?1,?2,?3,?4)",
            params![
                hash.to_vec(),
                user_id.to_string(),
                now(),
                expires_at.unix_timestamp()
            ],
        )
        .await?;
        Ok(())
    }

    async fn consume_bootstrap_token(&self, hash: &[u8]) -> StoreResult<Option<Uuid>> {
        let conn = self.conn()?;
        let mut rows = conn
            .query(
                "delete from bootstrap_tokens where token_hash = ?1 and used_at is null and expires_at > ?2 returning user_id",
                params![hash.to_vec(), now()],
            )
            .await?;
        let Some(row) = rows.next().await? else {
            return Ok(None);
        };
        Ok(Some(
            Uuid::parse_str(&text(&row, 0)?)
                .map_err(|error| StoreError::Invalid(error.to_string()))?,
        ))
    }

    async fn create_session(
        &self,
        hash: &str,
        user_id: Uuid,
        expires_at: OffsetDateTime,
    ) -> StoreResult<()> {
        let conn = self.conn()?;
        conn.execute(
            "insert into sessions (id,user_id,created_at,expires_at,last_seen_at) values (?1,?2,?3,?4,?5)",
            params![
                hash,
                user_id.to_string(),
                now(),
                expires_at.unix_timestamp(),
                now()
            ],
        )
        .await?;
        Ok(())
    }

    async fn session_user(&self, hash: &str) -> StoreResult<Option<CurrentUserRecord>> {
        let conn = self.conn()?;
        let mut rows = conn
            .query(
                r#"select u.id,u.email,u.name,u.role from sessions s join users u on u.id=s.user_id
                   where s.id=?1 and s.expires_at>?2 and u.disabled=0"#,
                params![hash, now()],
            )
            .await?;
        let Some(row) = rows.next().await? else {
            return Ok(None);
        };
        Ok(Some(CurrentUserRecord {
            user_id: Uuid::parse_str(&text(&row, 0)?)
                .map_err(|error| StoreError::Invalid(error.to_string()))?,
            email: text(&row, 1)?,
            name: text(&row, 2)?,
            role: text(&row, 3)?,
        }))
    }

    async fn touch_session(&self, hash: &str) -> StoreResult<()> {
        let conn = self.conn()?;
        conn.execute(
            "update sessions set last_seen_at=?2 where id=?1",
            params![hash, now()],
        )
        .await?;
        Ok(())
    }

    async fn delete_session(&self, hash: &str) -> StoreResult<()> {
        let conn = self.conn()?;
        conn.execute("delete from sessions where id=?1", params![hash])
            .await?;
        Ok(())
    }

    async fn authenticate_token(&self, hash: &[u8]) -> StoreResult<Option<TokenAuthRecord>> {
        let conn = self.conn()?;
        let mut rows = conn
            .query(
                r#"select t.id,t.user_id,t.scopes,t.allowed_models,t.log_mode,t.sample_rate,
                          t.prefix,t.expires_at,t.revoked_at,u.email,u.role,u.disabled
                   from api_tokens t join users u on u.id=t.user_id
                   where t.hash=?1 and t.revoked_at is null
                     and (t.expires_at is null or t.expires_at>?2) and u.disabled=0"#,
                params![hash.to_vec(), now()],
            )
            .await?;
        let Some(row) = rows.next().await? else {
            return Ok(None);
        };
        Ok(Some(TokenAuthRecord {
            token_id: Uuid::parse_str(&text(&row, 0)?)
                .map_err(|error| StoreError::Invalid(error.to_string()))?,
            user_id: Uuid::parse_str(&text(&row, 1)?)
                .map_err(|error| StoreError::Invalid(error.to_string()))?,
            scopes: serde_json::from_str(&text(&row, 2)?).unwrap_or_default(),
            allowed_models: opt_text(&row, 3)?
                .map(|value| serde_json::from_str(&value).unwrap_or_default()),
            log_mode: text(&row, 4)?,
            sample_rate: real(&row, 5)?,
            prefix: text(&row, 6)?,
            expires_at: opt_integer(&row, 7)?.map(ts).transpose()?,
            revoked_at: opt_integer(&row, 8)?.map(ts).transpose()?,
            email: text(&row, 9)?,
            role: text(&row, 10)?,
            disabled: boolean(&row, 11)?,
        }))
    }

    async fn touch_token(&self, token_id: Uuid) -> StoreResult<()> {
        let conn = self.conn()?;
        conn.execute(
            "update api_tokens set last_used_at=?2 where id=?1",
            params![token_id.to_string(), now()],
        )
        .await?;
        Ok(())
    }

    async fn insert_token(&self, record: &ApiTokenRecord, hash: &[u8]) -> StoreResult<()> {
        let conn = self.conn()?;
        conn.execute(
            r#"insert into api_tokens
               (id,user_id,name,prefix,hash,scopes,allowed_models,log_mode,sample_rate,expires_at,last_used_at,created_at,revoked_at)
               values (?1,?2,?3,?4,?5,?6,?7,?8,?9,?10,?11,?12,?13)"#,
            params![
                record.id.to_string(),
                record.user_id.to_string(),
                record.name.clone(),
                record.prefix.clone(),
                hash.to_vec(),
                serde_json::to_string(&record.scopes).unwrap_or_else(|_| "[]".to_string()),
                record
                    .allowed_models
                    .as_ref()
                    .map(|value| serde_json::to_string(value).unwrap_or_else(|_| "[]".to_string())),
                record.log_mode.clone(),
                record.sample_rate,
                record.expires_at.map(|value| value.unix_timestamp()),
                record.last_used_at.map(|value| value.unix_timestamp()),
                record.created_at.unix_timestamp(),
                record.revoked_at.map(|value| value.unix_timestamp())
            ],
        )
        .await?;
        Ok(())
    }

    async fn get_token(
        &self,
        user_id: Uuid,
        token_id: Uuid,
    ) -> StoreResult<Option<ApiTokenRecord>> {
        let conn = self.conn()?;
        let mut rows = conn
            .query(
                r#"select id,user_id,name,prefix,scopes,allowed_models,log_mode,sample_rate,
                          expires_at,last_used_at,created_at,revoked_at
                   from api_tokens where id=?1 and user_id=?2"#,
                params![token_id.to_string(), user_id.to_string()],
            )
            .await?;
        let Some(row) = rows.next().await? else {
            return Ok(None);
        };
        Ok(Some(token_record(&row)?))
    }

    async fn list_tokens(&self, user_id: Uuid) -> StoreResult<Vec<ApiTokenRecord>> {
        let conn = self.conn()?;
        let mut rows = conn
            .query(
                r#"select id,user_id,name,prefix,scopes,allowed_models,log_mode,sample_rate,
                          expires_at,last_used_at,created_at,revoked_at
                   from api_tokens where user_id=?1 order by created_at desc"#,
                params![user_id.to_string()],
            )
            .await?;
        let mut records = Vec::new();
        while let Some(row) = rows.next().await? {
            records.push(token_record(&row)?);
        }
        Ok(records)
    }

    async fn set_token_log_mode(
        &self,
        user_id: Uuid,
        token_id: Uuid,
        log_mode: &str,
    ) -> StoreResult<()> {
        let conn = self.conn()?;
        conn.execute(
            "update api_tokens set log_mode=?3 where id=?1 and user_id=?2",
            params![
                token_id.to_string(),
                user_id.to_string(),
                log_mode.to_string()
            ],
        )
        .await?;
        Ok(())
    }

    async fn revoke_token(&self, user_id: Uuid, token_id: Uuid) -> StoreResult<()> {
        let conn = self.conn()?;
        conn.execute(
            "update api_tokens set revoked_at=?3 where id=?1 and user_id=?2 and revoked_at is null",
            params![token_id.to_string(), user_id.to_string(), now()],
        )
        .await?;
        Ok(())
    }

    async fn token_effective(
        &self,
        user_id: Uuid,
        token_id: Uuid,
    ) -> StoreResult<Option<TokenAuthRecord>> {
        let conn = self.conn()?;
        let mut rows = conn
            .query(
                r#"select t.id,t.user_id,t.scopes,t.allowed_models,t.log_mode,t.sample_rate,
                          t.prefix,t.expires_at,t.revoked_at,u.email,u.role,u.disabled
                   from api_tokens t join users u on u.id=t.user_id
                   where t.id=?1 and t.user_id=?2"#,
                params![token_id.to_string(), user_id.to_string()],
            )
            .await?;
        let Some(row) = rows.next().await? else {
            return Ok(None);
        };
        Ok(Some(TokenAuthRecord {
            token_id: Uuid::parse_str(&text(&row, 0)?)
                .map_err(|error| StoreError::Invalid(error.to_string()))?,
            user_id: Uuid::parse_str(&text(&row, 1)?)
                .map_err(|error| StoreError::Invalid(error.to_string()))?,
            scopes: serde_json::from_str(&text(&row, 2)?).unwrap_or_default(),
            allowed_models: opt_text(&row, 3)?
                .map(|value| serde_json::from_str(&value).unwrap_or_default()),
            log_mode: text(&row, 4)?,
            sample_rate: real(&row, 5)?,
            prefix: text(&row, 6)?,
            expires_at: opt_integer(&row, 7)?.map(ts).transpose()?,
            revoked_at: opt_integer(&row, 8)?.map(ts).transpose()?,
            email: text(&row, 9)?,
            role: text(&row, 10)?,
            disabled: boolean(&row, 11)?,
        }))
    }

    async fn token_usage(&self, user_id: Uuid) -> StoreResult<Vec<TokenUsageRecord>> {
        let conn = self.conn()?;
        let mut rows = conn
            .query(
                r#"select token_id, sum(requests), sum(prompt_tokens+completion_tokens), sum(cost)
                   from usage_buckets where user_id=?1 group by token_id"#,
                params![user_id.to_string()],
            )
            .await?;
        let mut records = Vec::new();
        while let Some(row) = rows.next().await? {
            records.push(TokenUsageRecord {
                token_id: Uuid::parse_str(&text(&row, 0)?)
                    .map_err(|error| StoreError::Invalid(error.to_string()))?,
                requests: integer(&row, 1)?,
                tokens: integer(&row, 2)?,
                cost: real(&row, 3)?,
            });
        }
        Ok(records)
    }

    async fn insert_management_token(
        &self,
        record: &ManagementTokenRecord,
        hash: &[u8],
    ) -> StoreResult<()> {
        let conn = self.conn()?;
        conn.execute(
            r#"insert into management_tokens
               (id,user_id,name,prefix,hash,scopes,expires_at,last_used_at,created_at,revoked_at)
               values (?1,?2,?3,?4,?5,?6,?7,?8,?9,?10)"#,
            params![
                record.id.to_string(),
                record.user_id.to_string(),
                record.name.clone(),
                record.prefix.clone(),
                hash.to_vec(),
                serde_json::to_string(&record.scopes).unwrap_or_else(|_| "[]".to_string()),
                record.expires_at.map(|value| value.unix_timestamp()),
                record.last_used_at.map(|value| value.unix_timestamp()),
                record.created_at.unix_timestamp(),
                record.revoked_at.map(|value| value.unix_timestamp())
            ],
        )
        .await?;
        Ok(())
    }

    async fn authenticate_management_token(
        &self,
        hash: &[u8],
    ) -> StoreResult<Option<ManagementTokenAuthRecord>> {
        let conn = self.conn()?;
        let mut rows = conn
            .query(
                r#"select t.id,t.user_id,t.scopes,t.prefix,t.expires_at,t.revoked_at,
                          u.email,u.role,u.disabled
                   from management_tokens t join users u on u.id=t.user_id
                   where t.hash=?1 and t.revoked_at is null
                     and (t.expires_at is null or t.expires_at>?2) and u.disabled=0"#,
                params![hash.to_vec(), now()],
            )
            .await?;
        let Some(row) = rows.next().await? else {
            return Ok(None);
        };
        Ok(Some(ManagementTokenAuthRecord {
            token_id: Uuid::parse_str(&text(&row, 0)?)
                .map_err(|error| StoreError::Invalid(error.to_string()))?,
            user_id: Uuid::parse_str(&text(&row, 1)?)
                .map_err(|error| StoreError::Invalid(error.to_string()))?,
            scopes: serde_json::from_str(&text(&row, 2)?).unwrap_or_default(),
            prefix: text(&row, 3)?,
            expires_at: opt_integer(&row, 4)?.map(ts).transpose()?,
            revoked_at: opt_integer(&row, 5)?.map(ts).transpose()?,
            email: text(&row, 6)?,
            role: text(&row, 7)?,
            disabled: boolean(&row, 8)?,
        }))
    }

    async fn touch_management_token(&self, token_id: Uuid) -> StoreResult<()> {
        let conn = self.conn()?;
        conn.execute(
            "update management_tokens set last_used_at=?2 where id=?1",
            params![token_id.to_string(), now()],
        )
        .await?;
        Ok(())
    }

    async fn list_management_tokens(
        &self,
        user_id: Option<Uuid>,
    ) -> StoreResult<Vec<ManagementTokenRecord>> {
        let conn = self.conn()?;
        let (sql, args): (&str, Vec<TursoValue>) = match user_id {
            Some(user_id) => (
                "select id,user_id,name,prefix,scopes,expires_at,last_used_at,created_at,revoked_at from management_tokens where user_id=?1 order by created_at desc",
                vec![TursoValue::Text(user_id.to_string())],
            ),
            None => (
                "select id,user_id,name,prefix,scopes,expires_at,last_used_at,created_at,revoked_at from management_tokens order by created_at desc",
                Vec::new(),
            ),
        };
        let mut rows = conn.query(sql, params_from_iter(args)).await?;
        let mut records = Vec::new();
        while let Some(row) = rows.next().await? {
            records.push(management_token_record(&row)?);
        }
        Ok(records)
    }

    async fn revoke_management_token(&self, token_id: Uuid) -> StoreResult<()> {
        let conn = self.conn()?;
        conn.execute(
            "update management_tokens set revoked_at=?2 where id=?1 and revoked_at is null",
            params![token_id.to_string(), now()],
        )
        .await?;
        Ok(())
    }

    async fn list_providers(&self) -> StoreResult<Vec<ProviderRecord>> {
        let conn = self.conn()?;
        let mut rows = conn
            .query(
                "select id,name,kind,base_url,api_key_ciphertext,headers,timeout_ms,stream_idle_timeout_ms,enabled,inline_media,created_at from providers order by name",
                (),
            )
            .await?;
        let mut records = Vec::new();
        while let Some(row) = rows.next().await? {
            records.push(ProviderRecord {
                id: Uuid::parse_str(&text(&row, 0)?)
                    .map_err(|error| StoreError::Invalid(error.to_string()))?,
                name: text(&row, 1)?,
                kind: text(&row, 2)?,
                base_url: text(&row, 3)?,
                api_key_ciphertext: opt_blob(&row, 4)?,
                headers: json(&row, 5)?,
                timeout_ms: opt_integer(&row, 6)?.map(|value| value as i32),
                stream_idle_timeout_ms: opt_integer(&row, 7)?.map(|value| value as i32),
                enabled: boolean(&row, 8)?,
                inline_media: boolean(&row, 9)?,
                created_at: ts(integer(&row, 10)?)?,
            });
        }
        Ok(records)
    }

    async fn get_provider(&self, id: Uuid) -> StoreResult<Option<ProviderRecord>> {
        let conn = self.conn()?;
        let mut rows = conn
            .query(
                "select id,name,kind,base_url,api_key_ciphertext,headers,timeout_ms,stream_idle_timeout_ms,enabled,inline_media,created_at from providers where id=?1",
                params![id.to_string()],
            )
            .await?;
        let Some(row) = rows.next().await? else {
            return Ok(None);
        };
        Ok(Some(provider_record(&row)?))
    }

    async fn insert_provider(&self, record: &ProviderRecord) -> StoreResult<()> {
        let conn = self.conn()?;
        conn.execute(
            "insert into providers (id,name,kind,base_url,api_key_ciphertext,headers,timeout_ms,stream_idle_timeout_ms,enabled,inline_media,created_at,updated_at) values (?1,?2,?3,?4,?5,?6,?7,?8,?9,?10,?11,?11)",
            params![
                record.id.to_string(),
                record.name.clone(),
                record.kind.clone(),
                record.base_url.clone(),
                record.api_key_ciphertext.clone(),
                json_text(&record.headers)?,
                record.timeout_ms,
                record.stream_idle_timeout_ms,
                record.enabled,
                record.inline_media,
                record.created_at.unix_timestamp()
            ],
        )
        .await?;
        Ok(())
    }

    async fn update_provider(&self, record: &ProviderRecord) -> StoreResult<()> {
        let conn = self.conn()?;
        let affected = conn
            .execute(
                "update providers set name=?2,kind=?3,base_url=?4,api_key_ciphertext=?5,headers=?6,timeout_ms=?7,stream_idle_timeout_ms=?8,enabled=?9,inline_media=?10,updated_at=?11 where id=?1",
                params![
                    record.id.to_string(),
                    record.name.clone(),
                    record.kind.clone(),
                    record.base_url.clone(),
                    record.api_key_ciphertext.clone(),
                    json_text(&record.headers)?,
                    record.timeout_ms,
                    record.stream_idle_timeout_ms,
                    record.enabled,
                    record.inline_media,
                    now()
                ],
            )
            .await?;
        if affected == 0 {
            return Err(StoreError::NotFound);
        }
        Ok(())
    }

    async fn delete_provider(&self, id: Uuid) -> StoreResult<()> {
        let conn = self.conn()?;
        let affected = conn
            .execute("delete from providers where id=?1", params![id.to_string()])
            .await?;
        if affected == 0 {
            return Err(StoreError::NotFound);
        }
        Ok(())
    }

    async fn set_provider_enabled(&self, id: Uuid, enabled: bool) -> StoreResult<()> {
        let conn = self.conn()?;
        conn.execute(
            "update providers set enabled=?2, updated_at=?3 where id=?1",
            params![id.to_string(), enabled, now()],
        )
        .await?;
        Ok(())
    }

    async fn list_models(&self) -> StoreResult<Vec<ModelRecord>> {
        let conn = self.conn()?;
        let mut rows = conn
            .query(
                "select id,name,description,context_length,max_completion_tokens,pricing,capabilities,supported_parameters,policy,enabled,created_at from virtual_models order by id",
                (),
            )
            .await?;
        let mut records = Vec::new();
        while let Some(row) = rows.next().await? {
            records.push(ModelRecord {
                id: text(&row, 0)?,
                name: text(&row, 1)?,
                description: opt_text(&row, 2)?,
                context_length: opt_integer(&row, 3)?.map(|value| value as i32),
                max_completion_tokens: opt_integer(&row, 4)?.map(|value| value as i32),
                pricing: opt_json(&row, 5)?,
                capabilities: json(&row, 6)?,
                supported_parameters: serde_json::from_str(&text(&row, 7)?).unwrap_or_default(),
                policy: json(&row, 8)?,
                enabled: boolean(&row, 9)?,
                created_at: ts(integer(&row, 10)?)?,
            });
        }
        Ok(records)
    }

    async fn get_model(&self, id: &str) -> StoreResult<Option<ModelRecord>> {
        let conn = self.conn()?;
        let mut rows = conn
            .query(
                "select id,name,description,context_length,max_completion_tokens,pricing,capabilities,supported_parameters,policy,enabled,created_at from virtual_models where id=?1",
                params![id],
            )
            .await?;
        let Some(row) = rows.next().await? else {
            return Ok(None);
        };
        Ok(Some(model_record(&row)?))
    }

    async fn insert_model(&self, record: &ModelRecord) -> StoreResult<()> {
        let conn = self.conn()?;
        conn.execute(
            "insert into virtual_models (id,name,description,context_length,max_completion_tokens,pricing,capabilities,supported_parameters,policy,enabled,created_at,updated_at) values (?1,?2,?3,?4,?5,?6,?7,?8,?9,?10,?11,?11)",
            params![
                record.id.clone(),
                record.name.clone(),
                record.description.clone(),
                record.context_length,
                record.max_completion_tokens,
                opt_json_text(record.pricing.as_ref())?,
                json_text(&record.capabilities)?,
                serde_json::to_string(&record.supported_parameters).unwrap_or_else(|_| "[]".to_string()),
                json_text(&record.policy)?,
                record.enabled,
                record.created_at.unix_timestamp()
            ],
        )
        .await?;
        Ok(())
    }

    async fn update_model(&self, record: &ModelRecord) -> StoreResult<()> {
        let conn = self.conn()?;
        let affected = conn
            .execute(
                "update virtual_models set name=?2,description=?3,context_length=?4,max_completion_tokens=?5,pricing=?6,capabilities=?7,supported_parameters=?8,policy=?9,enabled=?10,updated_at=?11 where id=?1",
                params![
                    record.id.clone(),
                    record.name.clone(),
                    record.description.clone(),
                    record.context_length,
                    record.max_completion_tokens,
                    opt_json_text(record.pricing.as_ref())?,
                    json_text(&record.capabilities)?,
                    serde_json::to_string(&record.supported_parameters).unwrap_or_else(|_| "[]".to_string()),
                    json_text(&record.policy)?,
                    record.enabled,
                    now()
                ],
            )
            .await?;
        if affected == 0 {
            return Err(StoreError::NotFound);
        }
        Ok(())
    }

    async fn delete_model(&self, id: &str) -> StoreResult<()> {
        let conn = self.conn()?;
        let affected = conn
            .execute("delete from virtual_models where id=?1", params![id])
            .await?;
        if affected == 0 {
            return Err(StoreError::NotFound);
        }
        Ok(())
    }

    async fn list_deployments(&self) -> StoreResult<Vec<DeploymentRecord>> {
        let conn = self.conn()?;
        let mut rows = conn
            .query(
                "select id,model_id,provider_id,upstream_model,weight,priority,capabilities,pricing,timeout_ms,enabled,created_at from deployments order by model_id,priority,weight desc",
                (),
            )
            .await?;
        let mut records = Vec::new();
        while let Some(row) = rows.next().await? {
            records.push(DeploymentRecord {
                id: Uuid::parse_str(&text(&row, 0)?)
                    .map_err(|error| StoreError::Invalid(error.to_string()))?,
                model_id: text(&row, 1)?,
                provider_id: Uuid::parse_str(&text(&row, 2)?)
                    .map_err(|error| StoreError::Invalid(error.to_string()))?,
                upstream_model: text(&row, 3)?,
                weight: integer(&row, 4)? as i32,
                priority: integer(&row, 5)? as i32,
                capabilities: json(&row, 6)?,
                pricing: opt_json(&row, 7)?,
                timeout_ms: opt_integer(&row, 8)?.map(|value| value as i32),
                enabled: boolean(&row, 9)?,
                created_at: ts(integer(&row, 10)?)?,
            });
        }
        Ok(records)
    }

    async fn get_deployment(&self, id: Uuid) -> StoreResult<Option<DeploymentRecord>> {
        let conn = self.conn()?;
        let mut rows = conn
            .query(
                "select id,model_id,provider_id,upstream_model,weight,priority,capabilities,pricing,timeout_ms,enabled,created_at from deployments where id=?1",
                params![id.to_string()],
            )
            .await?;
        let Some(row) = rows.next().await? else {
            return Ok(None);
        };
        Ok(Some(deployment_record(&row)?))
    }

    async fn insert_deployment(&self, record: &DeploymentRecord) -> StoreResult<()> {
        let conn = self.conn()?;
        conn.execute(
            "insert into deployments (id,model_id,provider_id,upstream_model,weight,priority,capabilities,pricing,timeout_ms,enabled,created_at,updated_at) values (?1,?2,?3,?4,?5,?6,?7,?8,?9,?10,?11,?11)",
            params![
                record.id.to_string(),
                record.model_id.clone(),
                record.provider_id.to_string(),
                record.upstream_model.clone(),
                record.weight,
                record.priority,
                json_text(&record.capabilities)?,
                opt_json_text(record.pricing.as_ref())?,
                record.timeout_ms,
                record.enabled,
                record.created_at.unix_timestamp()
            ],
        )
        .await?;
        Ok(())
    }

    async fn update_deployment(&self, record: &DeploymentRecord) -> StoreResult<()> {
        let conn = self.conn()?;
        let affected = conn
            .execute(
                "update deployments set model_id=?2,provider_id=?3,upstream_model=?4,weight=?5,priority=?6,capabilities=?7,pricing=?8,timeout_ms=?9,enabled=?10,updated_at=?11 where id=?1",
                params![
                    record.id.to_string(),
                    record.model_id.clone(),
                    record.provider_id.to_string(),
                    record.upstream_model.clone(),
                    record.weight,
                    record.priority,
                    json_text(&record.capabilities)?,
                    opt_json_text(record.pricing.as_ref())?,
                    record.timeout_ms,
                    record.enabled,
                    now()
                ],
            )
            .await?;
        if affected == 0 {
            return Err(StoreError::NotFound);
        }
        Ok(())
    }

    async fn delete_deployment(&self, id: Uuid) -> StoreResult<()> {
        let conn = self.conn()?;
        let affected = conn
            .execute(
                "delete from deployments where id=?1",
                params![id.to_string()],
            )
            .await?;
        if affected == 0 {
            return Err(StoreError::NotFound);
        }
        Ok(())
    }

    async fn record_request(&self, record: &RequestLogRecord) -> StoreResult<()> {
        let conn = self.conn()?;
        conn.execute(
            r#"insert into request_logs
               (id,request_id,user_id,token_id,model,provider,deployment_id,operation,status,
                error_kind,error_message,latency_ms,first_token_ms,prompt_tokens,completion_tokens,
                total_tokens,cost,cancelled,request_body,response_body,created_at)
               values (?1,?2,?3,?4,?5,?6,?7,?8,?9,?10,?11,?12,?13,?14,?15,?16,?17,?18,?19,?20,?21)"#,
            params![
                record.id.to_string(),
                record.request_id.clone(),
                record.user_id.map(|value| value.to_string()),
                record.token_id.map(|value| value.to_string()),
                record.model.clone(),
                record.provider.clone(),
                record.deployment_id.map(|value| value.to_string()),
                record.operation.clone(),
                record.status,
                record.error_kind.clone(),
                record.error_message.clone(),
                record.latency_ms,
                record.first_token_ms,
                record.prompt_tokens,
                record.completion_tokens,
                record.total_tokens,
                record.cost,
                record.cancelled,
                opt_json_text(record.request_body.as_ref())?,
                opt_json_text(record.response_body.as_ref())?,
                record.created_at.unix_timestamp()
            ],
        )
        .await?;
        Ok(())
    }

    async fn add_usage(&self, record: &UsageRecord) -> StoreResult<()> {
        let conn = self.conn()?;
        let bucket = record.bucket.unix_timestamp() / 3600 * 3600;
        conn.execute(
            r#"insert into usage_buckets
               (bucket,token_id,user_id,model,requests,errors,prompt_tokens,completion_tokens,cost,latency_sum_ms,first_token_sum_ms)
               values (?1,?2,?3,?4,?5,?6,?7,?8,?9,?10,?11)
               on conflict (token_id,model,bucket) do update set
                 requests=usage_buckets.requests+excluded.requests,
                 errors=usage_buckets.errors+excluded.errors,
                 prompt_tokens=usage_buckets.prompt_tokens+excluded.prompt_tokens,
                 completion_tokens=usage_buckets.completion_tokens+excluded.completion_tokens,
                 cost=usage_buckets.cost+excluded.cost,
                 latency_sum_ms=usage_buckets.latency_sum_ms+excluded.latency_sum_ms,
                 first_token_sum_ms=usage_buckets.first_token_sum_ms+excluded.first_token_sum_ms"#,
            params![
                bucket,
                record.token_id.to_string(),
                record.user_id.to_string(),
                record.model.clone(),
                record.requests,
                record.errors,
                record.prompt_tokens,
                record.completion_tokens,
                record.cost,
                record.latency_ms,
                record.first_token_ms
            ],
        )
        .await?;
        Ok(())
    }

    async fn dashboard_stats(&self, user_id: Option<Uuid>) -> StoreResult<DashboardStats> {
        let conn = self.conn()?;
        let cutoff = now() - 86_400;
        let user = user_id.map(|value| value.to_string());
        let mut rows = conn
            .query(
                "select coalesce(sum(requests),0), coalesce(sum(prompt_tokens+completion_tokens),0), coalesce(sum(cost),0) from usage_buckets where bucket > ?1 and (?2 is null or user_id=?2)",
                params![cutoff, user.clone()],
            )
            .await?;
        let (requests, tokens, cost) = if let Some(row) = rows.next().await? {
            (integer(&row, 0)?, integer(&row, 1)?, real(&row, 2)?)
        } else {
            (0, 0, 0.0)
        };
        let users = scalar(&conn, "select count(*) from users").await?;
        let models = scalar(&conn, "select count(*) from virtual_models where enabled=1").await?;
        let active_tokens = {
            let mut rows = conn
                .query(
                    "select count(*) from api_tokens where revoked_at is null and (expires_at is null or expires_at > ?1) and (?2 is null or user_id=?2)",
                    params![now(), user],
                )
                .await?;
            match rows.next().await? {
                Some(row) => integer(&row, 0)?,
                None => 0,
            }
        };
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
        let conn = self.conn()?;
        let user = user_id.map(|value| value.to_string());
        let mut rows = conn
            .query(
                "select model,operation,status,total_tokens,latency_ms,created_at from request_logs where (?1 is null or user_id=?1) order by created_at desc limit ?2",
                params![user, limit],
            )
            .await?;
        let mut records = Vec::new();
        while let Some(row) = rows.next().await? {
            records.push(RecentRequestRecord {
                model: text(&row, 0)?,
                operation: text(&row, 1)?,
                status: integer(&row, 2)? as i32,
                total_tokens: integer(&row, 3)? as i32,
                latency_ms: integer(&row, 4)? as i32,
                created_at: ts(integer(&row, 5)?)?,
            });
        }
        Ok(records)
    }

    async fn request_logs(&self, user_id: Uuid, limit: i64) -> StoreResult<Vec<RequestLogRow>> {
        let conn = self.conn()?;
        let mut rows = conn
            .query(
                r#"select l.id,l.created_at,l.model,l.operation,l.status,t.prefix,
                          l.total_tokens,l.latency_ms,l.first_token_ms,l.error_message,
                          case when l.request_body is not null or l.response_body is not null
                               then 1 else 0 end
                   from request_logs l left join api_tokens t on t.id=l.token_id
                   where l.user_id=?1
                   order by l.created_at desc, l.id desc limit ?2"#,
                params![user_id.to_string(), limit],
            )
            .await?;
        let mut records = Vec::new();
        while let Some(row) = rows.next().await? {
            records.push(RequestLogRow {
                id: uuid(&row, 0)?,
                created_at: ts(integer(&row, 1)?)?,
                model: text(&row, 2)?,
                operation: text(&row, 3)?,
                status: integer(&row, 4)? as i32,
                token_prefix: opt_text(&row, 5)?,
                total_tokens: integer(&row, 6)? as i32,
                latency_ms: integer(&row, 7)? as i32,
                first_token_ms: opt_integer(&row, 8)?.map(|value| value as i32),
                error_message: opt_text(&row, 9)?,
                has_bodies: integer(&row, 10)? != 0,
            });
        }
        Ok(records)
    }

    async fn request_log(&self, id: Uuid) -> StoreResult<Option<RequestLogDetail>> {
        let conn = self.conn()?;
        let mut rows = conn
            .query(
                r#"select l.id,l.request_id,l.user_id,l.token_id,l.model,l.provider,
                          l.deployment_id,l.operation,l.status,l.error_kind,l.error_message,
                          l.latency_ms,l.first_token_ms,l.prompt_tokens,l.completion_tokens,
                          l.total_tokens,l.cost,l.cancelled,l.request_body,l.response_body,
                          l.created_at,t.prefix
                   from request_logs l left join api_tokens t on t.id=l.token_id
                   where l.id=?1"#,
                params![id.to_string()],
            )
            .await?;
        let Some(row) = rows.next().await? else {
            return Ok(None);
        };
        Ok(Some(RequestLogDetail {
            record: RequestLogRecord {
                id: uuid(&row, 0)?,
                request_id: text(&row, 1)?,
                user_id: opt_uuid(&row, 2)?,
                token_id: opt_uuid(&row, 3)?,
                model: text(&row, 4)?,
                provider: opt_text(&row, 5)?,
                deployment_id: opt_uuid(&row, 6)?,
                operation: text(&row, 7)?,
                status: integer(&row, 8)? as i32,
                error_kind: opt_text(&row, 9)?,
                error_message: opt_text(&row, 10)?,
                latency_ms: integer(&row, 11)?,
                first_token_ms: opt_integer(&row, 12)?,
                prompt_tokens: integer(&row, 13)? as i32,
                completion_tokens: integer(&row, 14)? as i32,
                total_tokens: integer(&row, 15)? as i32,
                cost: opt_real(&row, 16)?,
                cancelled: integer(&row, 17)? != 0,
                request_body: opt_json(&row, 18)?,
                response_body: opt_json(&row, 19)?,
                created_at: ts(integer(&row, 20)?)?,
            },
            token_prefix: opt_text(&row, 21)?,
        }))
    }

    async fn request_logs_filtered(
        &self,
        filter: &RequestLogFilter,
    ) -> StoreResult<Vec<ManagedRequestRow>> {
        let conn = self.conn()?;
        let mut sql = String::from(
            r#"select l.id,l.request_id,l.model,l.provider,l.operation,l.status,l.error_kind,
                      l.error_message,l.latency_ms,l.prompt_tokens,l.completion_tokens,
                      l.total_tokens,l.cost,l.cancelled,l.user_id,l.token_id,
                      t.prefix as token_prefix,l.created_at
               from request_logs l left join api_tokens t on t.id=l.token_id
               where 1=1"#,
        );
        let mut args: Vec<TursoValue> = Vec::new();
        if let Some(model) = &filter.model {
            sql.push_str(" and l.model=?");
            args.push(TursoValue::Text(model.clone()));
        }
        if let Some(status) = filter.status {
            sql.push_str(" and l.status=?");
            args.push(TursoValue::Integer(status as i64));
        }
        if let Some(user_id) = filter.user_id {
            sql.push_str(" and l.user_id=?");
            args.push(TursoValue::Text(user_id.to_string()));
        }
        if let Some(token_id) = filter.token_id {
            sql.push_str(" and l.token_id=?");
            args.push(TursoValue::Text(token_id.to_string()));
        }
        if let Some(operation) = &filter.operation {
            sql.push_str(" and l.operation=?");
            args.push(TursoValue::Text(operation.clone()));
        }
        sql.push_str(" order by l.created_at desc, l.id desc limit ? offset ?");
        args.push(TursoValue::Integer(filter.limit));
        args.push(TursoValue::Integer(filter.offset));
        let mut rows = conn.query(&sql, params_from_iter(args)).await?;
        let mut records = Vec::new();
        while let Some(row) = rows.next().await? {
            records.push(managed_request_row(&row)?);
        }
        Ok(records)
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
            UsageGroup::User => "cast(user_id as text)",
            UsageGroup::Token => "cast(token_id as text)",
        };
        let sql = format!(
            r#"select {key} as key,
                      coalesce(sum(requests),0) as requests,
                      coalesce(sum(errors),0) as errors,
                      coalesce(sum(prompt_tokens),0) as prompt_tokens,
                      coalesce(sum(completion_tokens),0) as completion_tokens,
                      coalesce(sum(cost),0) as cost
               from usage_buckets
               where bucket>=?1 and (?3 is null or user_id=?3)
               group by {key} order by requests desc limit ?2"#
        );
        let conn = self.conn()?;
        let user = user_id.map(|value| value.to_string());
        let mut rows = conn
            .query(&sql, params![since.unix_timestamp(), limit, user])
            .await?;
        let mut records = Vec::new();
        while let Some(row) = rows.next().await? {
            records.push(UsageSummaryRecord {
                key: text(&row, 0)?,
                requests: integer(&row, 1)?,
                errors: integer(&row, 2)?,
                prompt_tokens: integer(&row, 3)?,
                completion_tokens: integer(&row, 4)?,
                cost: real(&row, 5)?,
            });
        }
        Ok(records)
    }

    async fn audit(
        &self,
        actor: Option<Uuid>,
        action: &str,
        target: Option<&str>,
        detail: Option<&Value>,
    ) -> StoreResult<()> {
        let conn = self.conn()?;
        conn.execute(
            "insert into audit_log (id,actor_user_id,action,target,detail,created_at) values (?1,?2,?3,?4,?5,?6)",
            params![
                Uuid::now_v7().to_string(),
                actor.map(|value| value.to_string()),
                action,
                target,
                opt_json_text(detail)?,
                now()
            ],
        )
        .await?;
        Ok(())
    }

    async fn recent_audit(&self, limit: i64, offset: i64) -> StoreResult<Vec<AuditRecord>> {
        let conn = self.conn()?;
        let mut rows = conn
            .query(
                "select id,actor_user_id,action,target,detail,created_at from audit_log order by created_at desc, id desc limit ?1 offset ?2",
                params![limit, offset],
            )
            .await?;
        let mut records = Vec::new();
        while let Some(row) = rows.next().await? {
            records.push(AuditRecord {
                id: Uuid::parse_str(&text(&row, 0)?)
                    .map_err(|error| StoreError::Invalid(error.to_string()))?,
                actor_user_id: opt_text(&row, 1)?
                    .map(|value| Uuid::parse_str(&value))
                    .transpose()
                    .map_err(|error| StoreError::Invalid(error.to_string()))?,
                action: text(&row, 2)?,
                target: opt_text(&row, 3)?,
                detail: opt_json(&row, 4)?,
                created_at: ts(integer(&row, 5)?)?,
            });
        }
        Ok(records)
    }

    async fn insert_batch_file(&self, record: &BatchFileRecord) -> StoreResult<()> {
        let conn = self.conn()?;
        conn.execute(
            "insert into batch_files (id,user_id,token_id,filename,purpose,bytes,content,created_at,expires_at) values (?1,?2,?3,?4,?5,?6,?7,?8,?9)",
            params![
                record.id.to_string(),
                record.user_id.to_string(),
                record.token_id.to_string(),
                record.filename.clone(),
                record.purpose.clone(),
                record.bytes,
                record.content.clone(),
                record.created_at.unix_timestamp(),
                record.expires_at.map(|value| value.unix_timestamp())
            ],
        )
        .await?;
        Ok(())
    }

    async fn get_batch_file(
        &self,
        user_id: Uuid,
        id: Uuid,
    ) -> StoreResult<Option<BatchFileRecord>> {
        let conn = self.conn()?;
        let mut rows = conn
            .query(
                "select id,user_id,token_id,filename,purpose,bytes,content,created_at,expires_at from batch_files where id=?1 and user_id=?2",
                params![id.to_string(), user_id.to_string()],
            )
            .await?;
        let Some(row) = rows.next().await? else {
            return Ok(None);
        };
        Ok(Some(BatchFileRecord {
            id: Uuid::parse_str(&text(&row, 0)?)
                .map_err(|error| StoreError::Invalid(error.to_string()))?,
            user_id: Uuid::parse_str(&text(&row, 1)?)
                .map_err(|error| StoreError::Invalid(error.to_string()))?,
            token_id: Uuid::parse_str(&text(&row, 2)?)
                .map_err(|error| StoreError::Invalid(error.to_string()))?,
            filename: text(&row, 3)?,
            purpose: text(&row, 4)?,
            bytes: integer(&row, 5)?,
            content: blob(&row, 6)?,
            created_at: ts(integer(&row, 7)?)?,
            expires_at: opt_integer(&row, 8)?.map(ts).transpose()?,
        }))
    }

    async fn batch_file_content(&self, user_id: Uuid, id: Uuid) -> StoreResult<Option<Vec<u8>>> {
        let conn = self.conn()?;
        let mut rows = conn
            .query(
                "select content from batch_files where id=?1 and user_id=?2",
                params![id.to_string(), user_id.to_string()],
            )
            .await?;
        let Some(row) = rows.next().await? else {
            return Ok(None);
        };
        Ok(Some(blob(&row, 0)?))
    }

    async fn insert_batch_job(
        &self,
        job: &BatchJobRecord,
        items: &[BatchItemRecord],
    ) -> StoreResult<()> {
        let conn = self.conn()?;
        let mut conn = conn;
        let tx = conn
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .await?;
        tx.execute(
            r#"insert into batch_jobs
               (id,user_id,token_id,input_file_id,endpoint,completion_window,status,output_file_id,error_file_id,request_counts,metadata,cancel_requested,created_at,started_at,completed_at)
               values (?1,?2,?3,?4,?5,?6,?7,?8,?9,?10,?11,?12,?13,?14,?15)"#,
            params![
                job.id.to_string(),
                job.user_id.to_string(),
                job.token_id.to_string(),
                job.input_file_id.to_string(),
                job.endpoint.clone(),
                job.completion_window.clone(),
                job.status.clone(),
                job.output_file_id.map(|value| value.to_string()),
                job.error_file_id.map(|value| value.to_string()),
                json_text(&job.request_counts)?,
                opt_json_text(job.metadata.as_ref())?,
                job.cancel_requested,
                job.created_at.unix_timestamp(),
                job.started_at.map(|value| value.unix_timestamp()),
                job.completed_at.map(|value| value.unix_timestamp())
            ],
        )
        .await?;
        for item in items {
            tx.execute(
                "insert into batch_items (id,batch_id,custom_id,method,url,body,state,attempts,next_attempt_at,created_at,updated_at) values (?1,?2,?3,?4,?5,?6,?7,?8,?9,?10,?10)",
                params![
                    item.id.to_string(),
                    item.batch_id.to_string(),
                    item.custom_id.clone(),
                    item.method.clone(),
                    item.url.clone(),
                    json_text(&item.body)?,
                    item.state.clone(),
                    item.attempts,
                    item.next_attempt_at.unix_timestamp(),
                    now()
                ],
            )
            .await?;
        }
        tx.commit().await?;
        Ok(())
    }

    async fn get_batch_job(&self, user_id: Uuid, id: Uuid) -> StoreResult<Option<BatchJobRecord>> {
        let conn = self.conn()?;
        let mut rows = conn
            .query(
                r#"select id,user_id,token_id,input_file_id,endpoint,completion_window,status,
                          output_file_id,error_file_id,request_counts,metadata,cancel_requested,
                          created_at,started_at,completed_at
                   from batch_jobs where id=?1 and user_id=?2"#,
                params![id.to_string(), user_id.to_string()],
            )
            .await?;
        let Some(row) = rows.next().await? else {
            return Ok(None);
        };
        Ok(Some(batch_job_record(&row)?))
    }

    async fn list_batch_jobs(&self, user_id: Uuid) -> StoreResult<Vec<BatchJobRecord>> {
        let conn = self.conn()?;
        let mut rows = conn
            .query(
                r#"select id,user_id,token_id,input_file_id,endpoint,completion_window,status,
                          output_file_id,error_file_id,request_counts,metadata,cancel_requested,
                          created_at,started_at,completed_at
                   from batch_jobs where user_id=?1 order by created_at desc limit 100"#,
                params![user_id.to_string()],
            )
            .await?;
        let mut records = Vec::new();
        while let Some(row) = rows.next().await? {
            records.push(batch_job_record(&row)?);
        }
        Ok(records)
    }

    async fn list_all_batch_jobs(
        &self,
        limit: i64,
        offset: i64,
    ) -> StoreResult<Vec<BatchJobRecord>> {
        let conn = self.conn()?;
        let mut rows = conn
            .query(
                r#"select id,user_id,token_id,input_file_id,endpoint,completion_window,status,
                          output_file_id,error_file_id,request_counts,metadata,cancel_requested,
                          created_at,started_at,completed_at
                   from batch_jobs order by created_at desc limit ?1 offset ?2"#,
                params![limit, offset],
            )
            .await?;
        let mut records = Vec::new();
        while let Some(row) = rows.next().await? {
            records.push(batch_job_record(&row)?);
        }
        Ok(records)
    }

    async fn get_batch_job_any(&self, id: Uuid) -> StoreResult<Option<BatchJobRecord>> {
        let conn = self.conn()?;
        let mut rows = conn
            .query(
                r#"select id,user_id,token_id,input_file_id,endpoint,completion_window,status,
                          output_file_id,error_file_id,request_counts,metadata,cancel_requested,
                          created_at,started_at,completed_at
                   from batch_jobs where id=?1"#,
                params![id.to_string()],
            )
            .await?;
        let Some(row) = rows.next().await? else {
            return Ok(None);
        };
        Ok(Some(batch_job_record(&row)?))
    }

    async fn cancel_batch_job(&self, user_id: Uuid, id: Uuid) -> StoreResult<()> {
        let conn = self.conn()?;
        conn.execute(
            "update batch_jobs set cancel_requested=1,status='cancelling' where id=?1 and user_id=?2 and status in ('in_progress','finalizing')",
            params![id.to_string(), user_id.to_string()],
        )
        .await?;
        Ok(())
    }

    async fn cancel_batch_job_any(&self, id: Uuid) -> StoreResult<()> {
        let conn = self.conn()?;
        conn.execute(
            "update batch_jobs set cancel_requested=1,status='cancelling' where id=?1 and status in ('in_progress','finalizing')",
            params![id.to_string()],
        )
        .await?;
        Ok(())
    }

    async fn claim_batch_items(&self, limit: i64) -> StoreResult<Vec<ClaimedBatchItem>> {
        let conn = self.conn()?;
        let mut conn = conn;
        let tx = conn
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .await?;
        let mut rows = tx
            .query(
                r#"select i.id,i.batch_id,i.custom_id,i.url,i.body,i.attempts,j.user_id,j.token_id
                   from batch_items i join batch_jobs j on j.id=i.batch_id
                   where i.state='pending' and i.next_attempt_at<=?1
                     and j.status in ('in_progress','finalizing') and j.cancel_requested=0
                   order by i.next_attempt_at limit ?2"#,
                params![now(), limit],
            )
            .await?;
        let mut items = Vec::new();
        while let Some(row) = rows.next().await? {
            items.push(ClaimedBatchItem {
                id: Uuid::parse_str(&text(&row, 0)?)
                    .map_err(|error| StoreError::Invalid(error.to_string()))?,
                batch_id: Uuid::parse_str(&text(&row, 1)?)
                    .map_err(|error| StoreError::Invalid(error.to_string()))?,
                custom_id: text(&row, 2)?,
                url: text(&row, 3)?,
                body: json(&row, 4)?,
                attempts: integer(&row, 5)? as i32,
                user_id: Uuid::parse_str(&text(&row, 6)?)
                    .map_err(|error| StoreError::Invalid(error.to_string()))?,
                token_id: Uuid::parse_str(&text(&row, 7)?)
                    .map_err(|error| StoreError::Invalid(error.to_string()))?,
            });
        }
        for item in &items {
            tx.execute(
                "update batch_items set state='running',updated_at=?2 where id=?1",
                params![item.id.to_string(), now()],
            )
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
        let conn = self.conn()?;
        conn.execute(
            "update batch_items set state='completed',attempts=attempts+1,response=?2,usage=?3,error=null,updated_at=?4 where id=?1",
            params![
                id.to_string(),
                json_text(response)?,
                opt_json_text(usage)?,
                now()
            ],
        )
        .await?;
        Ok(())
    }

    async fn retry_batch_item(
        &self,
        id: Uuid,
        next_attempt_at: OffsetDateTime,
        error: &Value,
    ) -> StoreResult<()> {
        let conn = self.conn()?;
        conn.execute(
            "update batch_items set state='pending',attempts=attempts+1,next_attempt_at=?2,error=?3,updated_at=?4 where id=?1",
            params![
                id.to_string(),
                next_attempt_at.unix_timestamp(),
                json_text(error)?,
                now()
            ],
        )
        .await?;
        Ok(())
    }

    async fn fail_batch_item(&self, id: Uuid, error: &Value) -> StoreResult<()> {
        let conn = self.conn()?;
        conn.execute(
            "update batch_items set state='failed',attempts=attempts+1,error=?2,updated_at=?3 where id=?1",
            params![id.to_string(), json_text(error)?, now()],
        )
        .await?;
        Ok(())
    }

    async fn batch_counts(&self, job_id: Uuid) -> StoreResult<BatchCounts> {
        let conn = self.conn()?;
        let mut rows = conn
            .query(
                r#"select count(*),
                          sum(case when state='completed' then 1 else 0 end),
                          sum(case when state='failed' then 1 else 0 end),
                          sum(case when state in ('pending','running') then 1 else 0 end)
                   from batch_items where batch_id=?1"#,
                params![job_id.to_string()],
            )
            .await?;
        let Some(row) = rows.next().await? else {
            return Ok(BatchCounts::default());
        };
        Ok(BatchCounts {
            total: integer(&row, 0)?,
            completed: opt_integer(&row, 1)?.unwrap_or(0),
            failed: opt_integer(&row, 2)?.unwrap_or(0),
            open: opt_integer(&row, 3)?.unwrap_or(0),
        })
    }

    async fn batch_items_for_output(&self, job_id: Uuid) -> StoreResult<Vec<BatchOutputItem>> {
        let conn = self.conn()?;
        let mut rows = conn
            .query(
                "select id,custom_id,response,error from batch_items where batch_id=?1 order by created_at",
                params![job_id.to_string()],
            )
            .await?;
        let mut records = Vec::new();
        while let Some(row) = rows.next().await? {
            records.push(BatchOutputItem {
                id: Uuid::parse_str(&text(&row, 0)?)
                    .map_err(|error| StoreError::Invalid(error.to_string()))?,
                custom_id: text(&row, 1)?,
                response: opt_json(&row, 2)?,
                error: opt_json(&row, 3)?,
            });
        }
        Ok(records)
    }

    async fn set_batch_request_counts(&self, job_id: Uuid, counts: &Value) -> StoreResult<()> {
        let conn = self.conn()?;
        conn.execute(
            "update batch_jobs set request_counts=?2 where id=?1",
            params![job_id.to_string(), json_text(counts)?],
        )
        .await?;
        Ok(())
    }

    async fn finish_batch_job(
        &self,
        job_id: Uuid,
        status: &str,
        output_file_id: Option<Uuid>,
    ) -> StoreResult<()> {
        let conn = self.conn()?;
        conn.execute(
            "update batch_jobs set status=?2,output_file_id=?3,completed_at=?4 where id=?1",
            params![
                job_id.to_string(),
                status,
                output_file_id.map(|value| value.to_string()),
                now()
            ],
        )
        .await?;
        Ok(())
    }

    async fn open_batch_jobs(&self) -> StoreResult<Vec<Uuid>> {
        let conn = self.conn()?;
        let mut rows = conn
            .query(
                "select id from batch_jobs where status in ('in_progress','finalizing','cancelling')",
                (),
            )
            .await?;
        let mut ids = Vec::new();
        while let Some(row) = rows.next().await? {
            ids.push(
                Uuid::parse_str(&text(&row, 0)?)
                    .map_err(|error| StoreError::Invalid(error.to_string()))?,
            );
        }
        Ok(ids)
    }

    async fn batch_job(&self, job_id: Uuid) -> StoreResult<Option<BatchJobRecord>> {
        let conn = self.conn()?;
        let mut rows = conn
            .query(
                r#"select id,user_id,token_id,input_file_id,endpoint,completion_window,status,
                          output_file_id,error_file_id,request_counts,metadata,cancel_requested,
                          created_at,started_at,completed_at
                   from batch_jobs where id=?1"#,
                params![job_id.to_string()],
            )
            .await?;
        let Some(row) = rows.next().await? else {
            return Ok(None);
        };
        Ok(Some(batch_job_record(&row)?))
    }

    async fn batch_job_token(&self, job_id: Uuid) -> StoreResult<Option<(Uuid, Uuid)>> {
        let conn = self.conn()?;
        let mut rows = conn
            .query(
                "select user_id,token_id from batch_jobs where id=?1",
                params![job_id.to_string()],
            )
            .await?;
        let Some(row) = rows.next().await? else {
            return Ok(None);
        };
        Ok(Some((
            Uuid::parse_str(&text(&row, 0)?)
                .map_err(|error| StoreError::Invalid(error.to_string()))?,
            Uuid::parse_str(&text(&row, 1)?)
                .map_err(|error| StoreError::Invalid(error.to_string()))?,
        )))
    }
}

fn token_record(row: &Row) -> StoreResult<ApiTokenRecord> {
    Ok(ApiTokenRecord {
        id: Uuid::parse_str(&text(row, 0)?)
            .map_err(|error| StoreError::Invalid(error.to_string()))?,
        user_id: Uuid::parse_str(&text(row, 1)?)
            .map_err(|error| StoreError::Invalid(error.to_string()))?,
        name: text(row, 2)?,
        prefix: text(row, 3)?,
        scopes: serde_json::from_str(&text(row, 4)?).unwrap_or_default(),
        allowed_models: opt_text(row, 5)?
            .map(|value| serde_json::from_str(&value).unwrap_or_default()),
        log_mode: text(row, 6)?,
        sample_rate: real(row, 7)?,
        expires_at: opt_integer(row, 8)?.map(ts).transpose()?,
        last_used_at: opt_integer(row, 9)?.map(ts).transpose()?,
        created_at: ts(integer(row, 10)?)?,
        revoked_at: opt_integer(row, 11)?.map(ts).transpose()?,
    })
}

fn user_record(row: &Row) -> StoreResult<UserRecord> {
    Ok(UserRecord {
        id: Uuid::parse_str(&text(row, 0)?)
            .map_err(|error| StoreError::Invalid(error.to_string()))?,
        email: text(row, 1)?,
        name: text(row, 2)?,
        role: text(row, 3)?,
        disabled: boolean(row, 4)?,
        created_at: ts(integer(row, 5)?)?,
        last_login_at: opt_integer(row, 6)?.map(ts).transpose()?,
    })
}

fn provider_record(row: &Row) -> StoreResult<ProviderRecord> {
    Ok(ProviderRecord {
        id: Uuid::parse_str(&text(row, 0)?)
            .map_err(|error| StoreError::Invalid(error.to_string()))?,
        name: text(row, 1)?,
        kind: text(row, 2)?,
        base_url: text(row, 3)?,
        api_key_ciphertext: opt_blob(row, 4)?,
        headers: json(row, 5)?,
        timeout_ms: opt_integer(row, 6)?.map(|value| value as i32),
        stream_idle_timeout_ms: opt_integer(row, 7)?.map(|value| value as i32),
        enabled: boolean(row, 8)?,
        inline_media: boolean(row, 9)?,
        created_at: ts(integer(row, 10)?)?,
    })
}

fn model_record(row: &Row) -> StoreResult<ModelRecord> {
    Ok(ModelRecord {
        id: text(row, 0)?,
        name: text(row, 1)?,
        description: opt_text(row, 2)?,
        context_length: opt_integer(row, 3)?.map(|value| value as i32),
        max_completion_tokens: opt_integer(row, 4)?.map(|value| value as i32),
        pricing: opt_json(row, 5)?,
        capabilities: json(row, 6)?,
        supported_parameters: serde_json::from_str(&text(row, 7)?).unwrap_or_default(),
        policy: json(row, 8)?,
        enabled: boolean(row, 9)?,
        created_at: ts(integer(row, 10)?)?,
    })
}

fn deployment_record(row: &Row) -> StoreResult<DeploymentRecord> {
    Ok(DeploymentRecord {
        id: Uuid::parse_str(&text(row, 0)?)
            .map_err(|error| StoreError::Invalid(error.to_string()))?,
        model_id: text(row, 1)?,
        provider_id: Uuid::parse_str(&text(row, 2)?)
            .map_err(|error| StoreError::Invalid(error.to_string()))?,
        upstream_model: text(row, 3)?,
        weight: integer(row, 4)? as i32,
        priority: integer(row, 5)? as i32,
        capabilities: json(row, 6)?,
        pricing: opt_json(row, 7)?,
        timeout_ms: opt_integer(row, 8)?.map(|value| value as i32),
        enabled: boolean(row, 9)?,
        created_at: ts(integer(row, 10)?)?,
    })
}

fn managed_request_row(row: &Row) -> StoreResult<ManagedRequestRow> {
    Ok(ManagedRequestRow {
        id: Uuid::parse_str(&text(row, 0)?)
            .map_err(|error| StoreError::Invalid(error.to_string()))?,
        request_id: text(row, 1)?,
        model: text(row, 2)?,
        provider: opt_text(row, 3)?,
        operation: text(row, 4)?,
        status: integer(row, 5)? as i32,
        error_kind: opt_text(row, 6)?,
        error_message: opt_text(row, 7)?,
        latency_ms: integer(row, 8)?,
        prompt_tokens: integer(row, 9)? as i32,
        completion_tokens: integer(row, 10)? as i32,
        total_tokens: integer(row, 11)? as i32,
        cost: opt_real(row, 12)?,
        cancelled: boolean(row, 13)?,
        user_id: opt_text(row, 14)?
            .map(|value| Uuid::parse_str(&value))
            .transpose()
            .map_err(|error| StoreError::Invalid(error.to_string()))?,
        token_id: opt_text(row, 15)?
            .map(|value| Uuid::parse_str(&value))
            .transpose()
            .map_err(|error| StoreError::Invalid(error.to_string()))?,
        token_prefix: opt_text(row, 16)?,
        created_at: ts(integer(row, 17)?)?,
    })
}

fn opt_real(row: &Row, index: usize) -> StoreResult<Option<f64>> {
    match value(row, index)? {
        TursoValue::Real(value) => Ok(Some(value)),
        TursoValue::Integer(value) => Ok(Some(value as f64)),
        TursoValue::Null => Ok(None),
        other => Err(StoreError::Invalid(format!("expected real, got {other:?}"))),
    }
}

fn uuid(row: &Row, index: usize) -> StoreResult<Uuid> {
    Uuid::parse_str(&text(row, index)?).map_err(|error| StoreError::Invalid(error.to_string()))
}

fn opt_uuid(row: &Row, index: usize) -> StoreResult<Option<Uuid>> {
    opt_text(row, index)?
        .map(|value| Uuid::parse_str(&value))
        .transpose()
        .map_err(|error| StoreError::Invalid(error.to_string()))
}

fn management_token_record(row: &Row) -> StoreResult<ManagementTokenRecord> {
    Ok(ManagementTokenRecord {
        id: Uuid::parse_str(&text(row, 0)?)
            .map_err(|error| StoreError::Invalid(error.to_string()))?,
        user_id: Uuid::parse_str(&text(row, 1)?)
            .map_err(|error| StoreError::Invalid(error.to_string()))?,
        name: text(row, 2)?,
        prefix: text(row, 3)?,
        scopes: serde_json::from_str(&text(row, 4)?).unwrap_or_default(),
        expires_at: opt_integer(row, 5)?.map(ts).transpose()?,
        last_used_at: opt_integer(row, 6)?.map(ts).transpose()?,
        created_at: ts(integer(row, 7)?)?,
        revoked_at: opt_integer(row, 8)?.map(ts).transpose()?,
    })
}

fn batch_job_record(row: &Row) -> StoreResult<BatchJobRecord> {
    Ok(BatchJobRecord {
        id: Uuid::parse_str(&text(row, 0)?)
            .map_err(|error| StoreError::Invalid(error.to_string()))?,
        user_id: Uuid::parse_str(&text(row, 1)?)
            .map_err(|error| StoreError::Invalid(error.to_string()))?,
        token_id: Uuid::parse_str(&text(row, 2)?)
            .map_err(|error| StoreError::Invalid(error.to_string()))?,
        input_file_id: Uuid::parse_str(&text(row, 3)?)
            .map_err(|error| StoreError::Invalid(error.to_string()))?,
        endpoint: text(row, 4)?,
        completion_window: text(row, 5)?,
        status: text(row, 6)?,
        output_file_id: opt_text(row, 7)?
            .map(|value| Uuid::parse_str(&value))
            .transpose()
            .map_err(|error| StoreError::Invalid(error.to_string()))?,
        error_file_id: opt_text(row, 8)?
            .map(|value| Uuid::parse_str(&value))
            .transpose()
            .map_err(|error| StoreError::Invalid(error.to_string()))?,
        request_counts: json(row, 9)?,
        metadata: opt_json(row, 10)?,
        cancel_requested: boolean(row, 11)?,
        created_at: ts(integer(row, 12)?)?,
        started_at: opt_integer(row, 13)?.map(ts).transpose()?,
        completed_at: opt_integer(row, 14)?.map(ts).transpose()?,
    })
}

async fn scalar(conn: &Connection, sql: &str) -> StoreResult<i64> {
    let mut rows = conn.query(sql, ()).await?;
    let Some(row) = rows.next().await? else {
        return Ok(0);
    };
    integer(&row, 0)
}
