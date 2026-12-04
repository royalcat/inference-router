//! SystemOne decision envelope projection. The reference uses `{"detail": ...}`
//! for errors and `{"model", "answers", "usage"}` for answers.

use crate::error::ApiError;
use crate::types::DecisionResponse;

pub fn response_json(response: &DecisionResponse) -> serde_json::Value {
    serde_json::to_value(response).unwrap_or_else(|_| serde_json::json!({}))
}

pub fn error_body(error: &ApiError) -> serde_json::Value {
    serde_json::json!({"detail": error.message})
}
