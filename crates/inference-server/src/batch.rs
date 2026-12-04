//! Postgres-backed async batch jobs and their worker.

use std::time::Duration;

use async_trait::async_trait;
use bytes::Bytes;
use inference_api::batch::{
    BatchItemRequest, BatchObject, BatchRequestCounts, BatchService, BatchStatus,
    CreateBatchRequest, FileObject,
};
use inference_api::dialect::anthropic;
use inference_api::engine::{CallContext, Principal};
use inference_api::error::ApiError;
use inference_api::service::InferenceService;
use inference_api::types::{ChatRequest, DecisionRequest, EmbeddingRequest};
use serde_json::{Value, json};
use sqlx::postgres::PgRow;
use sqlx::{PgPool, Row};
use time::OffsetDateTime;
use uuid::Uuid;

const MAX_FILE_BYTES: usize = 64 * 1024 * 1024;
const MAX_ITEMS: usize = 50_000;

#[derive(Clone)]
pub struct PostgresBatches {
    pool: PgPool,
}

impl PostgresBatches {
    pub fn new(pool: PgPool) -> Self {
        Self { pool }
    }
}

fn principal_ids(context: &CallContext) -> Result<(Uuid, Uuid), ApiError> {
    let principal = context
        .principal
        .as_ref()
        .ok_or_else(|| ApiError::authentication("missing principal"))?;
    let user_id = principal
        .user_id
        .as_deref()
        .and_then(|value| Uuid::parse_str(value).ok())
        .ok_or_else(|| ApiError::authentication("missing user id"))?;
    let token_id = principal
        .token_id
        .as_deref()
        .and_then(|value| Uuid::parse_str(value).ok())
        .ok_or_else(|| ApiError::authentication("missing token id"))?;
    Ok((user_id, token_id))
}

fn timestamp(value: OffsetDateTime) -> i64 {
    value.unix_timestamp()
}

fn status_from_str(value: &str) -> BatchStatus {
    match value {
        "validating" => BatchStatus::Validating,
        "failed" => BatchStatus::Failed,
        "in_progress" => BatchStatus::InProgress,
        "finalizing" => BatchStatus::Finalizing,
        "completed" => BatchStatus::Completed,
        "expired" => BatchStatus::Expired,
        "cancelling" => BatchStatus::Cancelling,
        "cancelled" => BatchStatus::Cancelled,
        _ => BatchStatus::Failed,
    }
}

fn row_to_file(row: &PgRow) -> Result<FileObject, ApiError> {
    Ok(FileObject {
        id: row.try_get::<Uuid, _>("id").map_err(row_error)?.to_string(),
        object: "file".to_string(),
        bytes: row.try_get::<i64, _>("bytes").map_err(row_error)? as u64,
        created_at: timestamp(row.try_get("created_at").map_err(row_error)?),
        filename: row.try_get("filename").map_err(row_error)?,
        purpose: row.try_get("purpose").map_err(row_error)?,
        status: Some("processed".to_string()),
    })
}

fn row_to_batch(row: &PgRow) -> Result<BatchObject, ApiError> {
    let status: String = row.try_get("status").map_err(row_error)?;
    let counts: BatchRequestCounts = row
        .try_get::<Value, _>("request_counts")
        .ok()
        .and_then(|value| serde_json::from_value(value).ok())
        .unwrap_or_default();
    Ok(BatchObject {
        id: row.try_get::<Uuid, _>("id").map_err(row_error)?.to_string(),
        object: "batch".to_string(),
        endpoint: row.try_get("endpoint").map_err(row_error)?,
        input_file_id: row
            .try_get::<Uuid, _>("input_file_id")
            .map_err(row_error)?
            .to_string(),
        completion_window: row.try_get("completion_window").map_err(row_error)?,
        status: status_from_str(&status),
        output_file_id: row
            .try_get::<Option<Uuid>, _>("output_file_id")
            .map_err(row_error)?
            .map(|id| id.to_string()),
        error_file_id: row
            .try_get::<Option<Uuid>, _>("error_file_id")
            .map_err(row_error)?
            .map(|id| id.to_string()),
        created_at: timestamp(row.try_get("created_at").map_err(row_error)?),
        in_progress_at: row
            .try_get::<Option<OffsetDateTime>, _>("started_at")
            .map_err(row_error)?
            .map(timestamp),
        expires_at: None,
        finalizing_at: None,
        completed_at: row
            .try_get::<Option<OffsetDateTime>, _>("completed_at")
            .map_err(row_error)?
            .map(timestamp),
        failed_at: None,
        cancelled_at: None,
        request_counts: counts,
        metadata: row
            .try_get::<Option<Value>, _>("metadata")
            .map_err(row_error)?
            .and_then(|value| value.as_object().cloned()),
    })
}

fn row_error(error: sqlx::Error) -> ApiError {
    ApiError::internal(format!("batch row: {error}"))
}

#[async_trait]
impl BatchService for PostgresBatches {
    async fn create_file(
        &self,
        context: &CallContext,
        filename: String,
        purpose: String,
        content: Bytes,
    ) -> Result<FileObject, ApiError> {
        if content.len() > MAX_FILE_BYTES {
            return Err(ApiError::invalid_request(format!(
                "file exceeds the {} byte limit",
                MAX_FILE_BYTES
            )));
        }
        let (user_id, token_id) = principal_ids(context)?;
        let id = Uuid::now_v7();
        sqlx::query(
            r#"
            insert into batch_files (id, user_id, token_id, filename, purpose, bytes, content, expires_at)
            values ($1, $2, $3, $4, $5, $6, $7, now() + interval '7 days')
            "#,
        )
        .bind(id)
        .bind(user_id)
        .bind(token_id)
        .bind(&filename)
        .bind(&purpose)
        .bind(content.len() as i64)
        .bind(content.as_ref())
        .execute(&self.pool)
        .await
        .map_err(row_error)?;
        let row = sqlx::query(
            "select id, filename, purpose, bytes, created_at from batch_files where id = $1",
        )
        .bind(id)
        .fetch_one(&self.pool)
        .await
        .map_err(row_error)?;
        row_to_file(&row)
    }

    async fn get_file(&self, context: &CallContext, id: &str) -> Result<FileObject, ApiError> {
        let (user_id, _) = principal_ids(context)?;
        let id = Uuid::parse_str(id).map_err(|_| ApiError::invalid_request("invalid file id"))?;
        let row = sqlx::query(
            "select id, filename, purpose, bytes, created_at from batch_files where id = $1 and user_id = $2",
        )
        .bind(id)
        .bind(user_id)
        .fetch_optional(&self.pool)
        .await
        .map_err(row_error)?
        .ok_or_else(|| ApiError::not_found("file not found"))?;
        row_to_file(&row)
    }

    async fn file_content(&self, context: &CallContext, id: &str) -> Result<Bytes, ApiError> {
        let (user_id, _) = principal_ids(context)?;
        let id = Uuid::parse_str(id).map_err(|_| ApiError::invalid_request("invalid file id"))?;
        let content: Vec<u8> =
            sqlx::query_scalar("select content from batch_files where id = $1 and user_id = $2")
                .bind(id)
                .bind(user_id)
                .fetch_optional(&self.pool)
                .await
                .map_err(row_error)?
                .ok_or_else(|| ApiError::not_found("file not found"))?;
        Ok(Bytes::from(content))
    }

    async fn create_batch(
        &self,
        context: &CallContext,
        request: CreateBatchRequest,
    ) -> Result<BatchObject, ApiError> {
        let (user_id, token_id) = principal_ids(context)?;
        let input_id = Uuid::parse_str(&request.input_file_id)
            .map_err(|_| ApiError::invalid_request("invalid input_file_id"))?;
        let content: Vec<u8> =
            sqlx::query_scalar("select content from batch_files where id = $1 and user_id = $2")
                .bind(input_id)
                .bind(user_id)
                .fetch_optional(&self.pool)
                .await
                .map_err(row_error)?
                .ok_or_else(|| ApiError::not_found("input file not found"))?;

        let mut items = Vec::new();
        for (line_number, line) in content.split(|byte| *byte == b'\n').enumerate() {
            let line = line.trim_ascii();
            if line.is_empty() {
                continue;
            }
            let item: BatchItemRequest = serde_json::from_slice(line).map_err(|error| {
                ApiError::invalid_request(format!("line {}: {error}", line_number + 1))
            })?;
            if item.custom_id.is_empty() {
                return Err(ApiError::invalid_request("custom_id must not be empty"));
            }
            if !is_supported_url(&item.url) {
                return Err(ApiError::invalid_request(format!(
                    "unsupported batch url {}",
                    item.url
                )));
            }
            items.push(item);
        }
        if items.is_empty() {
            return Err(ApiError::invalid_request("input file has no batch items"));
        }
        if items.len() > MAX_ITEMS {
            return Err(ApiError::invalid_request(format!(
                "batch exceeds {MAX_ITEMS} items"
            )));
        }
        let mut seen = std::collections::HashSet::new();
        for item in &items {
            if !seen.insert(item.custom_id.clone()) {
                return Err(ApiError::invalid_request(format!(
                    "duplicate custom_id {}",
                    item.custom_id
                )));
            }
        }

        let id = Uuid::now_v7();
        let mut tx = self.pool.begin().await.map_err(row_error)?;
        sqlx::query(
            r#"
            insert into batch_jobs
                (id, user_id, token_id, input_file_id, endpoint, completion_window, status,
                 request_counts, metadata, started_at)
            values ($1, $2, $3, $4, $5, $6, 'in_progress', $7, $8, now())
            "#,
        )
        .bind(id)
        .bind(user_id)
        .bind(token_id)
        .bind(input_id)
        .bind(&request.endpoint)
        .bind(&request.completion_window)
        .bind(json!({"total": items.len(), "completed": 0, "failed": 0}))
        .bind(request.metadata.map(Value::Object))
        .execute(&mut *tx)
        .await
        .map_err(row_error)?;
        for item in items {
            sqlx::query(
                r#"
                insert into batch_items (id, batch_id, custom_id, method, url, body, state)
                values ($1, $2, $3, $4, $5, $6, 'pending')
                "#,
            )
            .bind(Uuid::now_v7())
            .bind(id)
            .bind(&item.custom_id)
            .bind(&item.method)
            .bind(&item.url)
            .bind(&item.body)
            .execute(&mut *tx)
            .await
            .map_err(row_error)?;
        }
        tx.commit().await.map_err(row_error)?;
        self.get_batch(context, &id.to_string()).await
    }

    async fn get_batch(&self, context: &CallContext, id: &str) -> Result<BatchObject, ApiError> {
        let (user_id, _) = principal_ids(context)?;
        let id = Uuid::parse_str(id).map_err(|_| ApiError::invalid_request("invalid batch id"))?;
        let row = sqlx::query("select * from batch_jobs where id = $1 and user_id = $2")
            .bind(id)
            .bind(user_id)
            .fetch_optional(&self.pool)
            .await
            .map_err(row_error)?
            .ok_or_else(|| ApiError::not_found("batch not found"))?;
        row_to_batch(&row)
    }

    async fn list_batches(&self, context: &CallContext) -> Result<Vec<BatchObject>, ApiError> {
        let (user_id, _) = principal_ids(context)?;
        let rows = sqlx::query(
            "select * from batch_jobs where user_id = $1 order by created_at desc limit 100",
        )
        .bind(user_id)
        .fetch_all(&self.pool)
        .await
        .map_err(row_error)?;
        rows.iter().map(row_to_batch).collect()
    }

    async fn cancel_batch(&self, context: &CallContext, id: &str) -> Result<BatchObject, ApiError> {
        let (user_id, _) = principal_ids(context)?;
        let id = Uuid::parse_str(id).map_err(|_| ApiError::invalid_request("invalid batch id"))?;
        sqlx::query(
            "update batch_jobs set cancel_requested = true, status = 'cancelling' where id = $1 and user_id = $2 and status in ('in_progress', 'finalizing')",
        )
        .bind(id)
        .bind(user_id)
        .execute(&self.pool)
        .await
        .map_err(row_error)?;
        self.get_batch(context, &id.to_string()).await
    }
}

fn is_supported_url(url: &str) -> bool {
    matches!(
        url,
        "/v1/chat/completions"
            | "/api/v1/chat/completions"
            | "/v1/embeddings"
            | "/api/v1/embeddings"
            | "/v1/messages"
            | "/v1/systemone"
            | "/api/v1/systemone"
    )
}

/// Spawn the background worker. It survives process restarts because the queue
/// lives in Postgres.
pub fn spawn_worker(pool: PgPool, inference: InferenceService) -> tokio::task::JoinHandle<()> {
    tokio::spawn(async move {
        loop {
            match claim(&pool).await {
                Ok(items) if !items.is_empty() => {
                    let mut tasks = Vec::new();
                    for item in items {
                        let pool = pool.clone();
                        let inference = inference.clone();
                        tasks.push(tokio::spawn(async move {
                            if let Err(error) = process_item(&pool, &inference, item).await {
                                tracing::warn!(%error, "batch item failed");
                            }
                        }));
                    }
                    for task in tasks {
                        let _ = task.await;
                    }
                    finalize_jobs(&pool).await;
                }
                Ok(_) => tokio::time::sleep(Duration::from_secs(1)).await,
                Err(error) => {
                    tracing::warn!(%error, "batch worker claim failed");
                    tokio::time::sleep(Duration::from_secs(2)).await;
                }
            }
        }
    })
}

#[allow(dead_code)]
struct ClaimedItem {
    id: Uuid,
    batch_id: Uuid,
    custom_id: String,
    url: String,
    body: Value,
    user_id: Uuid,
    token_id: Uuid,
}

async fn claim(pool: &PgPool) -> Result<Vec<ClaimedItem>, sqlx::Error> {
    let mut tx = pool.begin().await?;
    let rows = sqlx::query(
        r#"
        select i.id, i.batch_id, i.custom_id, i.url, i.body, j.user_id, j.token_id
        from batch_items i
        join batch_jobs j on j.id = i.batch_id
        where i.state = 'pending'
          and i.next_attempt_at <= now()
          and j.status in ('in_progress', 'finalizing')
          and j.cancel_requested = false
        order by i.next_attempt_at
        limit 8
        for update of i skip locked
        "#,
    )
    .fetch_all(&mut *tx)
    .await?;
    let mut items = Vec::with_capacity(rows.len());
    for row in rows {
        let id: Uuid = row.try_get("id")?;
        sqlx::query("update batch_items set state = 'running', updated_at = now() where id = $1")
            .bind(id)
            .execute(&mut *tx)
            .await?;
        items.push(ClaimedItem {
            id,
            batch_id: row.try_get("batch_id")?,
            custom_id: row.try_get("custom_id")?,
            url: row.try_get("url")?,
            body: row.try_get("body")?,
            user_id: row.try_get("user_id")?,
            token_id: row.try_get("token_id")?,
        });
    }
    tx.commit().await?;
    Ok(items)
}

async fn process_item(
    pool: &PgPool,
    inference: &InferenceService,
    item: ClaimedItem,
) -> Result<(), ApiError> {
    let context = match token_context(pool, item.user_id, item.token_id).await {
        Ok(context) => context,
        Err(error) => {
            record_failure(pool, &item, &error, false).await?;
            return Ok(());
        }
    };
    let mut context = context;
    context
        .attributes
        .insert("request_body".to_string(), item.body.clone());
    let outcome = execute(inference, &context, &item.url, item.body.clone()).await;
    match outcome {
        Ok((body, usage)) => {
            sqlx::query(
                r#"
                update batch_items
                set state = 'completed', attempts = attempts + 1,
                    response = $2, usage = $3, error = null, updated_at = now()
                where id = $1
                "#,
            )
            .bind(item.id)
            .bind(json!({
                "status_code": 200,
                "request_id": context.request_id,
                "body": body
            }))
            .bind(usage)
            .execute(pool)
            .await
            .map_err(row_error)?;
        }
        Err(error) => {
            record_failure(pool, &item, &error, error.is_retryable()).await?;
        }
    }
    Ok(())
}

async fn execute(
    inference: &InferenceService,
    context: &CallContext,
    url: &str,
    body: Value,
) -> Result<(Value, Option<Value>), ApiError> {
    match url {
        "/v1/chat/completions" | "/api/v1/chat/completions" => {
            let mut request: ChatRequest = serde_json::from_value(body)
                .map_err(|error| ApiError::invalid_request(format!("chat body: {error}")))?;
            request.stream = Some(false);
            let response = inference.chat_complete(request, context.clone()).await?;
            let usage = response
                .usage
                .as_ref()
                .and_then(|usage| serde_json::to_value(usage).ok());
            Ok((serde_json::to_value(response).unwrap_or_default(), usage))
        }
        "/v1/embeddings" | "/api/v1/embeddings" => {
            let request: EmbeddingRequest = serde_json::from_value(body)
                .map_err(|error| ApiError::invalid_request(format!("embeddings body: {error}")))?;
            let response = inference.embeddings(request, context.clone()).await?;
            let usage = response
                .usage
                .as_ref()
                .and_then(|usage| serde_json::to_value(usage).ok());
            Ok((serde_json::to_value(response).unwrap_or_default(), usage))
        }
        "/v1/systemone" | "/api/v1/systemone" => {
            let request: DecisionRequest = serde_json::from_value(body)
                .map_err(|error| ApiError::invalid_request(format!("systemone body: {error}")))?;
            let response = inference.decide(request, context.clone()).await?;
            let usage = response
                .usage
                .as_ref()
                .and_then(|usage| serde_json::to_value(usage).ok());
            Ok((serde_json::to_value(response).unwrap_or_default(), usage))
        }
        "/v1/messages" => {
            let bytes = serde_json::to_vec(&body)
                .map_err(|error| ApiError::invalid_request(format!("messages body: {error}")))?;
            let mut request = anthropic::decode_request(&bytes)?;
            request.stream = Some(false);
            let response = inference.chat_complete(request, context.clone()).await?;
            let usage = response
                .usage
                .as_ref()
                .and_then(|usage| serde_json::to_value(usage).ok());
            Ok((anthropic::response_json(&response), usage))
        }
        _ => Err(ApiError::unsupported(format!("batch url {url}"))),
    }
}

async fn token_context(
    pool: &PgPool,
    user_id: Uuid,
    token_id: Uuid,
) -> Result<CallContext, ApiError> {
    let row = sqlx::query(
        r#"
        select t.scopes, t.allowed_models, t.log_mode, t.sample_rate, t.revoked_at,
               t.expires_at, u.disabled
        from api_tokens t
        join users u on u.id = t.user_id
        where t.id = $1 and t.user_id = $2
        "#,
    )
    .bind(token_id)
    .bind(user_id)
    .fetch_optional(pool)
    .await
    .map_err(row_error)?
    .ok_or_else(|| ApiError::authentication("batch token no longer exists"))?;
    let revoked: Option<OffsetDateTime> = row.try_get("revoked_at").map_err(row_error)?;
    let expires: Option<OffsetDateTime> = row.try_get("expires_at").map_err(row_error)?;
    let disabled: bool = row.try_get("disabled").map_err(row_error)?;
    if revoked.is_some()
        || disabled
        || expires.is_some_and(|expires| expires <= OffsetDateTime::now_utc())
    {
        return Err(ApiError::authentication("batch token is no longer active"));
    }
    let scopes: Vec<String> = row.try_get("scopes").map_err(row_error)?;
    let allowed_models: Option<Vec<String>> = row.try_get("allowed_models").map_err(row_error)?;
    let log_mode: String = row.try_get("log_mode").map_err(row_error)?;
    let sample_rate: f64 = row.try_get("sample_rate").map_err(row_error)?;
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
        .insert("log_mode".to_string(), json!(log_mode));
    context
        .attributes
        .insert("sample_rate".to_string(), json!(sample_rate));
    Ok(context)
}

async fn record_failure(
    pool: &PgPool,
    item: &ClaimedItem,
    error: &ApiError,
    retryable: bool,
) -> Result<(), ApiError> {
    let attempts: i32 = sqlx::query_scalar("select attempts from batch_items where id = $1")
        .bind(item.id)
        .fetch_one(pool)
        .await
        .map_err(row_error)?;
    if retryable && attempts < 2 {
        let delay = 2_i64.pow((attempts + 1) as u32);
        sqlx::query(
            r#"
            update batch_items
            set state = 'pending', attempts = attempts + 1,
                next_attempt_at = now() + make_interval(secs => $2),
                error = $3, updated_at = now()
            where id = $1
            "#,
        )
        .bind(item.id)
        .bind(delay as f64)
        .bind(json!({"code": error.kind, "message": error.message}))
        .execute(pool)
        .await
        .map_err(row_error)?;
    } else {
        sqlx::query(
            r#"
            update batch_items
            set state = 'failed', attempts = attempts + 1,
                error = $2, updated_at = now()
            where id = $1
            "#,
        )
        .bind(item.id)
        .bind(json!({"code": error.kind, "message": error.message}))
        .execute(pool)
        .await
        .map_err(row_error)?;
    }
    finalize_jobs(pool).await;
    Ok(())
}

async fn finalize_jobs(pool: &PgPool) {
    let jobs = match sqlx::query(
        r#"
        select id from batch_jobs
        where status in ('in_progress', 'finalizing', 'cancelling')
        "#,
    )
    .fetch_all(pool)
    .await
    {
        Ok(rows) => rows,
        Err(error) => {
            tracing::warn!(%error, "could not load batch jobs for finalization");
            return;
        }
    };
    for row in jobs {
        let job_id: Uuid = match row.try_get("id") {
            Ok(id) => id,
            Err(_) => continue,
        };
        if let Err(error) = finalize_job(pool, job_id).await {
            tracing::warn!(%error, %job_id, "could not finalize batch job");
        }
    }
}

async fn finalize_job(pool: &PgPool, job_id: Uuid) -> Result<(), ApiError> {
    let counts = sqlx::query(
        r#"
        select count(*) as total,
               count(*) filter (where state = 'completed') as completed,
               count(*) filter (where state = 'failed') as failed,
               count(*) filter (where state in ('pending', 'running')) as open
        from batch_items where batch_id = $1
        "#,
    )
    .bind(job_id)
    .fetch_one(pool)
    .await
    .map_err(row_error)?;
    let total: i64 = counts.try_get("total").map_err(row_error)?;
    let completed: i64 = counts.try_get("completed").map_err(row_error)?;
    let failed: i64 = counts.try_get("failed").map_err(row_error)?;
    let open: i64 = counts.try_get("open").map_err(row_error)?;
    let request_counts = json!({"total": total, "completed": completed, "failed": failed});
    sqlx::query("update batch_jobs set request_counts = $2 where id = $1")
        .bind(job_id)
        .bind(&request_counts)
        .execute(pool)
        .await
        .map_err(row_error)?;
    if open > 0 {
        return Ok(());
    }
    let job = sqlx::query(
        "select cancel_requested, status, user_id, token_id, output_file_id from batch_jobs where id = $1",
    )
    .bind(job_id)
    .fetch_one(pool)
    .await
    .map_err(row_error)?;
    let cancel_requested: bool = job.try_get("cancel_requested").map_err(row_error)?;
    let status: String = job.try_get("status").map_err(row_error)?;
    if cancel_requested {
        sqlx::query(
            "update batch_jobs set status = 'cancelled', completed_at = now() where id = $1",
        )
        .bind(job_id)
        .execute(pool)
        .await
        .map_err(row_error)?;
        return Ok(());
    }
    if status == "completed" {
        return Ok(());
    }
    let user_id: Uuid = job.try_get("user_id").map_err(row_error)?;
    let token_id: Uuid = job.try_get("token_id").map_err(row_error)?;
    let existing_output: Option<Uuid> = job.try_get("output_file_id").map_err(row_error)?;
    let output_id = if let Some(output) = existing_output {
        output
    } else {
        let items = sqlx::query(
            "select id, custom_id, response, error from batch_items where batch_id = $1 order by created_at",
        )
        .bind(job_id)
        .fetch_all(pool)
        .await
        .map_err(row_error)?;
        let mut lines = Vec::with_capacity(items.len());
        for item in items {
            let id: Uuid = item.try_get("id").map_err(row_error)?;
            let custom_id: String = item.try_get("custom_id").map_err(row_error)?;
            let response: Option<Value> = item.try_get("response").map_err(row_error)?;
            let error: Option<Value> = item.try_get("error").map_err(row_error)?;
            let line = if let Some(response) = response {
                json!({"id": id, "custom_id": custom_id, "response": response})
            } else {
                json!({"id": id, "custom_id": custom_id, "error": error.unwrap_or_else(|| json!({"code": "error", "message": "unknown error"}))})
            };
            lines.push(serde_json::to_string(&line).unwrap_or_default());
        }
        let content = lines.join("\n");
        let output_id = Uuid::now_v7();
        sqlx::query(
            r#"
            insert into batch_files (id, user_id, token_id, filename, purpose, bytes, content, expires_at)
            values ($1, $2, $3, $4, 'batch_output', $5, $6, now() + interval '7 days')
            "#,
        )
        .bind(output_id)
        .bind(user_id)
        .bind(token_id)
        .bind(format!("batch-{job_id}-output.jsonl"))
        .bind(content.len() as i64)
        .bind(content.as_bytes())
        .execute(pool)
        .await
        .map_err(row_error)?;
        output_id
    };
    sqlx::query(
        "update batch_jobs set status = 'completed', output_file_id = $2, completed_at = now() where id = $1",
    )
    .bind(job_id)
    .bind(output_id)
    .execute(pool)
    .await
    .map_err(row_error)?;
    Ok(())
}
