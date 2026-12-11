//! SystemOne decision envelope projection. The reference uses `{"detail": ...}`
//! for errors and `{"model", "answers", "usage"}` for answers.
//!
//! SystemOne's usage is `{input_tokens, output_tokens}`, not the OpenAI
//! `{prompt_tokens, completion_tokens, total_tokens}` shape the canonical
//! [`crate::types::Usage`] serializes by default.

use serde_json::{Map, Value};

use crate::error::ApiError;
use crate::types::DecisionResponse;

pub fn response_json(response: &DecisionResponse) -> Value {
    let mut object = response.extra.clone();
    if let Some(model) = &response.model {
        object.insert("model".to_string(), Value::String(model.clone()));
    }
    object.insert(
        "answers".to_string(),
        serde_json::to_value(&response.answers).unwrap_or_else(|_| Value::Object(Map::new())),
    );
    let usage = response.usage.as_ref();
    object.insert(
        "usage".to_string(),
        serde_json::json!({
            "input_tokens": usage.map(|usage| usage.prompt_tokens).unwrap_or(0),
            "output_tokens": usage.map(|usage| usage.completion_tokens).unwrap_or(0),
        }),
    );
    Value::Object(object)
}

pub fn error_body(error: &ApiError) -> serde_json::Value {
    let detail = error
        .detail
        .clone()
        .unwrap_or_else(|| Value::String(error.message.clone()));
    serde_json::json!({"detail": detail})
}
