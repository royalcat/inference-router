use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};

use super::usage::Usage;

/// SystemOne / d3 decision request.
///
/// The envelope is deliberately permissive: the reference server validates the
/// question objects itself and reports invalid questions inside `answers`, so
/// the transport only owns the envelope fields.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct DecisionRequest {
    #[serde(default)]
    pub state: Value,
    #[serde(default)]
    pub questions: Map<String, Value>,
    /// Image inputs shared by every question (data URLs or engine-specific
    /// values; the engine owns decoding).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub images: Vec<Value>,
    /// Video inputs shared by every question.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub videos: Vec<Value>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model: Option<String>,
    #[serde(flatten)]
    pub extra: Map<String, Value>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct DecisionResponse {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model: Option<String>,
    #[serde(default)]
    pub answers: Map<String, Value>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub usage: Option<Usage>,
    #[serde(flatten)]
    pub extra: Map<String, Value>,
}
