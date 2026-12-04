//! Async batch job contract.
//!
//! The wire shape follows the OpenAI file batch API. The server provides the
//! Postgres-backed implementation; standalone hosts can use the in-memory
//! helpers in this module.

use async_trait::async_trait;
use bytes::Bytes;
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};

use crate::engine::CallContext;
use crate::error::ApiError;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum BatchStatus {
    Validating,
    Failed,
    InProgress,
    Finalizing,
    Completed,
    Expired,
    Cancelling,
    Cancelled,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct FileObject {
    pub id: String,
    pub object: String,
    pub bytes: u64,
    pub created_at: i64,
    pub filename: String,
    pub purpose: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub status: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CreateBatchRequest {
    pub input_file_id: String,
    pub endpoint: String,
    #[serde(default = "default_completion_window")]
    pub completion_window: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub metadata: Option<Map<String, Value>>,
}

fn default_completion_window() -> String {
    "24h".to_string()
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct BatchRequestCounts {
    #[serde(default)]
    pub total: u64,
    #[serde(default)]
    pub completed: u64,
    #[serde(default)]
    pub failed: u64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct BatchObject {
    pub id: String,
    pub object: String,
    pub endpoint: String,
    pub input_file_id: String,
    pub completion_window: String,
    pub status: BatchStatus,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub output_file_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error_file_id: Option<String>,
    pub created_at: i64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub in_progress_at: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub expires_at: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub finalizing_at: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub completed_at: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub failed_at: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cancelled_at: Option<i64>,
    #[serde(default)]
    pub request_counts: BatchRequestCounts,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub metadata: Option<Map<String, Value>>,
}

/// One JSONL input line, matching the OpenAI batch shape.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct BatchItemRequest {
    pub custom_id: String,
    #[serde(default = "default_method")]
    pub method: String,
    pub url: String,
    pub body: Value,
}

fn default_method() -> String {
    "POST".to_string()
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct BatchItemResponse {
    pub status_code: u16,
    #[serde(default)]
    pub request_id: String,
    pub body: Value,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct BatchItemError {
    #[serde(default)]
    pub code: String,
    #[serde(default)]
    pub message: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct BatchItemResult {
    pub id: String,
    pub custom_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub response: Option<BatchItemResponse>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<BatchItemError>,
}

/// Storage-facing batch contract. The axum adapter mounts the file/batch routes
/// when a host supplies an implementation.
#[async_trait]
pub trait BatchService: Send + Sync {
    async fn create_file(
        &self,
        context: &CallContext,
        filename: String,
        purpose: String,
        content: Bytes,
    ) -> Result<FileObject, ApiError>;

    async fn get_file(&self, context: &CallContext, id: &str) -> Result<FileObject, ApiError>;

    async fn file_content(&self, context: &CallContext, id: &str) -> Result<Bytes, ApiError>;

    async fn create_batch(
        &self,
        context: &CallContext,
        request: CreateBatchRequest,
    ) -> Result<BatchObject, ApiError>;

    async fn get_batch(&self, context: &CallContext, id: &str) -> Result<BatchObject, ApiError>;

    async fn list_batches(&self, context: &CallContext) -> Result<Vec<BatchObject>, ApiError>;

    async fn cancel_batch(&self, context: &CallContext, id: &str) -> Result<BatchObject, ApiError>;
}

/// No-op implementation used when a host does not enable batch execution.
pub struct DisabledBatches;

#[async_trait]
impl BatchService for DisabledBatches {
    async fn create_file(
        &self,
        _context: &CallContext,
        _filename: String,
        _purpose: String,
        _content: Bytes,
    ) -> Result<FileObject, ApiError> {
        Err(ApiError::unsupported("batch jobs are not enabled"))
    }

    async fn get_file(&self, _context: &CallContext, _id: &str) -> Result<FileObject, ApiError> {
        Err(ApiError::unsupported("batch jobs are not enabled"))
    }

    async fn file_content(&self, _context: &CallContext, _id: &str) -> Result<Bytes, ApiError> {
        Err(ApiError::unsupported("batch jobs are not enabled"))
    }

    async fn create_batch(
        &self,
        _context: &CallContext,
        _request: CreateBatchRequest,
    ) -> Result<BatchObject, ApiError> {
        Err(ApiError::unsupported("batch jobs are not enabled"))
    }

    async fn get_batch(&self, _context: &CallContext, _id: &str) -> Result<BatchObject, ApiError> {
        Err(ApiError::unsupported("batch jobs are not enabled"))
    }

    async fn list_batches(&self, _context: &CallContext) -> Result<Vec<BatchObject>, ApiError> {
        Err(ApiError::unsupported("batch jobs are not enabled"))
    }

    async fn cancel_batch(
        &self,
        _context: &CallContext,
        _id: &str,
    ) -> Result<BatchObject, ApiError> {
        Err(ApiError::unsupported("batch jobs are not enabled"))
    }
}
