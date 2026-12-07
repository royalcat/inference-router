//! Database-backed async batch jobs and their worker.

use std::sync::Arc;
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
use time::OffsetDateTime;
use uuid::Uuid;

use crate::store::{
    BatchFileRecord, BatchItemRecord, BatchJobRecord, BatchOutputItem, ClaimedBatchItem, Store,
};

pub const MAX_FILE_BYTES: usize = 64 * 1024 * 1024;
const MAX_ITEMS: usize = 50_000;

#[derive(Clone)]
pub struct Batches {
    store: Arc<dyn Store>,
}

impl Batches {
    pub fn new(store: Arc<dyn Store>) -> Self {
        Self { store }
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

fn file_object(record: &BatchFileRecord) -> FileObject {
    FileObject {
        id: record.id.to_string(),
        object: "file".to_string(),
        bytes: record.bytes.max(0) as u64,
        created_at: timestamp(record.created_at),
        filename: record.filename.clone(),
        purpose: record.purpose.clone(),
        status: Some("processed".to_string()),
    }
}

fn batch_object(record: &BatchJobRecord) -> BatchObject {
    let counts: BatchRequestCounts =
        serde_json::from_value(record.request_counts.clone()).unwrap_or_default();
    BatchObject {
        id: record.id.to_string(),
        object: "batch".to_string(),
        endpoint: record.endpoint.clone(),
        input_file_id: record.input_file_id.to_string(),
        completion_window: record.completion_window.clone(),
        status: status_from_str(&record.status),
        output_file_id: record.output_file_id.map(|id| id.to_string()),
        error_file_id: record.error_file_id.map(|id| id.to_string()),
        created_at: timestamp(record.created_at),
        in_progress_at: record.started_at.map(timestamp),
        expires_at: None,
        finalizing_at: None,
        completed_at: record.completed_at.map(timestamp),
        failed_at: None,
        cancelled_at: None,
        request_counts: counts,
        metadata: record
            .metadata
            .as_ref()
            .and_then(|value| value.as_object().cloned()),
    }
}

fn store_error(error: crate::store::StoreError) -> ApiError {
    ApiError::internal(format!("database error: {error}"))
}

#[async_trait]
impl BatchService for Batches {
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
            ))
            .with_status(413));
        }
        let (user_id, token_id) = principal_ids(context)?;
        let now = OffsetDateTime::now_utc();
        let record = BatchFileRecord {
            id: Uuid::now_v7(),
            user_id,
            token_id,
            filename,
            purpose,
            bytes: content.len() as i64,
            content: content.to_vec(),
            created_at: now,
            expires_at: Some(now + time::Duration::days(7)),
        };
        self.store
            .insert_batch_file(&record)
            .await
            .map_err(store_error)?;
        Ok(file_object(&record))
    }

    async fn get_file(&self, context: &CallContext, id: &str) -> Result<FileObject, ApiError> {
        let (user_id, _) = principal_ids(context)?;
        let id = Uuid::parse_str(id).map_err(|_| ApiError::invalid_request("invalid file id"))?;
        let record = self
            .store
            .get_batch_file(user_id, id)
            .await
            .map_err(store_error)?
            .ok_or_else(|| ApiError::not_found("file not found"))?;
        Ok(file_object(&record))
    }

    async fn file_content(&self, context: &CallContext, id: &str) -> Result<Bytes, ApiError> {
        let (user_id, _) = principal_ids(context)?;
        let id = Uuid::parse_str(id).map_err(|_| ApiError::invalid_request("invalid file id"))?;
        let content = self
            .store
            .batch_file_content(user_id, id)
            .await
            .map_err(store_error)?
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
        let content = self
            .store
            .batch_file_content(user_id, input_id)
            .await
            .map_err(store_error)?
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

        let now = OffsetDateTime::now_utc();
        let job = BatchJobRecord {
            id: Uuid::now_v7(),
            user_id,
            token_id,
            input_file_id: input_id,
            endpoint: request.endpoint,
            completion_window: request.completion_window,
            status: "in_progress".to_string(),
            output_file_id: None,
            error_file_id: None,
            request_counts: json!({"total": items.len(), "completed": 0, "failed": 0}),
            metadata: request.metadata.map(Value::Object),
            cancel_requested: false,
            created_at: now,
            started_at: Some(now),
            completed_at: None,
        };
        let item_records: Vec<BatchItemRecord> = items
            .into_iter()
            .map(|item| BatchItemRecord {
                id: Uuid::now_v7(),
                batch_id: job.id,
                custom_id: item.custom_id,
                method: item.method,
                url: item.url,
                body: item.body,
                state: "pending".to_string(),
                attempts: 0,
                next_attempt_at: now,
            })
            .collect();
        self.store
            .insert_batch_job(&job, &item_records)
            .await
            .map_err(store_error)?;
        Ok(batch_object(&job))
    }

    async fn get_batch(&self, context: &CallContext, id: &str) -> Result<BatchObject, ApiError> {
        let (user_id, _) = principal_ids(context)?;
        let id = Uuid::parse_str(id).map_err(|_| ApiError::invalid_request("invalid batch id"))?;
        let record = self
            .store
            .get_batch_job(user_id, id)
            .await
            .map_err(store_error)?
            .ok_or_else(|| ApiError::not_found("batch not found"))?;
        Ok(batch_object(&record))
    }

    async fn list_batches(&self, context: &CallContext) -> Result<Vec<BatchObject>, ApiError> {
        let (user_id, _) = principal_ids(context)?;
        Ok(self
            .store
            .list_batch_jobs(user_id)
            .await
            .map_err(store_error)?
            .iter()
            .map(batch_object)
            .collect())
    }

    async fn cancel_batch(&self, context: &CallContext, id: &str) -> Result<BatchObject, ApiError> {
        let (user_id, _) = principal_ids(context)?;
        let id = Uuid::parse_str(id).map_err(|_| ApiError::invalid_request("invalid batch id"))?;
        self.store
            .cancel_batch_job(user_id, id)
            .await
            .map_err(store_error)?;
        let record = self
            .store
            .get_batch_job(user_id, id)
            .await
            .map_err(store_error)?
            .ok_or_else(|| ApiError::not_found("batch not found"))?;
        Ok(batch_object(&record))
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

/// Spawn the background worker. The queue lives in the selected database, so
/// it survives process restarts.
pub fn spawn_worker(
    store: Arc<dyn Store>,
    inference: InferenceService,
) -> tokio::task::JoinHandle<()> {
    tokio::spawn(async move {
        loop {
            match store.claim_batch_items(8).await {
                Ok(items) if !items.is_empty() => {
                    let mut tasks = Vec::new();
                    for item in items {
                        let store = store.clone();
                        let inference = inference.clone();
                        tasks.push(tokio::spawn(async move {
                            if let Err(error) = process_item(&store, &inference, item).await {
                                tracing::warn!(%error, "batch item failed");
                            }
                        }));
                    }
                    for task in tasks {
                        let _ = task.await;
                    }
                    finalize_jobs(&store).await;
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

async fn process_item(
    store: &Arc<dyn Store>,
    inference: &InferenceService,
    item: ClaimedBatchItem,
) -> Result<(), ApiError> {
    let mut context = match token_context(store, item.user_id, item.token_id).await {
        Ok(context) => context,
        Err(error) => {
            record_failure(store, &item, &error, false).await?;
            return Ok(());
        }
    };
    context
        .attributes
        .insert("request_body".to_string(), item.body.clone());
    let outcome = execute(inference, &context, &item.url, item.body.clone()).await;
    match outcome {
        Ok((body, usage)) => {
            let response = json!({
                "status_code": 200,
                "request_id": context.request_id,
                "body": body
            });
            store
                .complete_batch_item(item.id, &response, usage.as_ref())
                .await
                .map_err(store_error)?;
        }
        Err(error) => {
            record_failure(store, &item, &error, error.is_retryable()).await?;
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
    store: &Arc<dyn Store>,
    user_id: Uuid,
    token_id: Uuid,
) -> Result<CallContext, ApiError> {
    let record = store
        .token_effective(user_id, token_id)
        .await
        .map_err(store_error)?
        .ok_or_else(|| ApiError::authentication("batch token no longer exists"))?;
    if record.revoked_at.is_some()
        || record.disabled
        || record
            .expires_at
            .is_some_and(|expires| expires <= OffsetDateTime::now_utc())
    {
        return Err(ApiError::authentication("batch token is no longer active"));
    }
    let principal = Principal {
        subject: user_id.to_string(),
        user_id: Some(user_id.to_string()),
        token_id: Some(token_id.to_string()),
        scopes: record.scopes,
        allowed_models: record.allowed_models,
        attributes: Default::default(),
    };
    let mut context = CallContext::new().with_principal(principal);
    context
        .attributes
        .insert("log_mode".to_string(), json!(record.log_mode));
    context
        .attributes
        .insert("sample_rate".to_string(), json!(record.sample_rate));
    Ok(context)
}

async fn record_failure(
    store: &Arc<dyn Store>,
    item: &ClaimedBatchItem,
    error: &ApiError,
    retryable: bool,
) -> Result<(), ApiError> {
    let error_value = json!({"code": error.kind, "message": error.message});
    if retryable && item.attempts < 2 {
        let delay = 2_i64.pow((item.attempts + 1) as u32);
        store
            .retry_batch_item(
                item.id,
                OffsetDateTime::now_utc() + time::Duration::seconds(delay),
                &error_value,
            )
            .await
            .map_err(store_error)?;
    } else {
        store
            .fail_batch_item(item.id, &error_value)
            .await
            .map_err(store_error)?;
    }
    finalize_jobs(store).await;
    Ok(())
}

async fn finalize_jobs(store: &Arc<dyn Store>) {
    let jobs = match store.open_batch_jobs().await {
        Ok(jobs) => jobs,
        Err(error) => {
            tracing::warn!(%error, "could not load batch jobs for finalization");
            return;
        }
    };
    for job_id in jobs {
        if let Err(error) = finalize_job(store, job_id).await {
            tracing::warn!(%error, %job_id, "could not finalize batch job");
        }
    }
}

async fn finalize_job(store: &Arc<dyn Store>, job_id: Uuid) -> Result<(), ApiError> {
    let counts = store.batch_counts(job_id).await.map_err(store_error)?;
    let request_counts = json!({
        "total": counts.total,
        "completed": counts.completed,
        "failed": counts.failed
    });
    store
        .set_batch_request_counts(job_id, &request_counts)
        .await
        .map_err(store_error)?;
    if counts.open > 0 {
        return Ok(());
    }
    let Some(job) = store.batch_job(job_id).await.map_err(store_error)? else {
        return Ok(());
    };
    if job.cancel_requested {
        store
            .finish_batch_job(job_id, "cancelled", job.output_file_id)
            .await
            .map_err(store_error)?;
        return Ok(());
    }
    if job.status == "completed" {
        return Ok(());
    }
    if job.output_file_id.is_some() {
        store
            .finish_batch_job(job_id, "completed", job.output_file_id)
            .await
            .map_err(store_error)?;
        return Ok(());
    }

    let items = store
        .batch_items_for_output(job_id)
        .await
        .map_err(store_error)?;
    let content = output_jsonl(&items);
    let output_id = Uuid::now_v7();
    let now = OffsetDateTime::now_utc();
    let output = BatchFileRecord {
        id: output_id,
        user_id: job.user_id,
        token_id: job.token_id,
        filename: format!("batch-{job_id}-output.jsonl"),
        purpose: "batch_output".to_string(),
        bytes: content.len() as i64,
        content: content.into_bytes(),
        created_at: now,
        expires_at: Some(now + time::Duration::days(7)),
    };
    store
        .insert_batch_file(&output)
        .await
        .map_err(store_error)?;
    store
        .finish_batch_job(job_id, "completed", Some(output_id))
        .await
        .map_err(store_error)?;
    Ok(())
}

fn output_jsonl(items: &[BatchOutputItem]) -> String {
    let mut lines = Vec::with_capacity(items.len());
    for item in items {
        let line = if let Some(response) = &item.response {
            json!({"id": item.id, "custom_id": item.custom_id, "response": response})
        } else {
            json!({
                "id": item.id,
                "custom_id": item.custom_id,
                "error": item.error.clone().unwrap_or_else(|| json!({"code": "error", "message": "unknown error"}))
            })
        };
        lines.push(serde_json::to_string(&line).unwrap_or_default());
    }
    lines.join("\n")
}
