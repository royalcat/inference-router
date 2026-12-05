use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};

use super::usage::Usage;

/// One embeddings request, matching the OpenAI/OpenRouter wire shape.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct EmbeddingRequest {
    pub model: String,
    pub input: EmbeddingInput,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub dimensions: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub encoding_format: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub user: Option<String>,
    #[serde(flatten)]
    pub extra: Map<String, Value>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(untagged)]
pub enum EmbeddingInput {
    Text(String),
    Texts(Vec<String>),
    TokenIds(Vec<u32>),
    TokenIdBatches(Vec<Vec<u32>>),
    /// Multimodal input, an OpenRouter extension: one array item per input,
    /// each shaped like `{"content": [{"type": "image_url", ...}]}`. The
    /// payload is passed to the upstream unchanged; the engine owns decoding.
    ///
    /// Kept last in the untagged enum so plain text and token-id inputs keep
    /// their specific variants.
    Content(Vec<Value>),
}

impl Default for EmbeddingInput {
    fn default() -> Self {
        Self::Text(String::new())
    }
}

impl EmbeddingInput {
    /// Number of inputs, used by adapters to verify the response cardinality.
    pub fn len(&self) -> usize {
        match self {
            Self::Text(_) => 1,
            Self::Texts(values) => values.len(),
            Self::TokenIds(_) => 1,
            Self::TokenIdBatches(values) => values.len(),
            Self::Content(values) => values.len(),
        }
    }

    pub fn is_empty(&self) -> bool {
        match self {
            Self::Text(text) => text.is_empty(),
            Self::Texts(values) => values.is_empty(),
            Self::TokenIds(values) => values.is_empty(),
            Self::TokenIdBatches(values) => values.is_empty(),
            Self::Content(values) => values.is_empty(),
        }
    }
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct EmbeddingResponse {
    #[serde(default)]
    pub object: String,
    #[serde(default)]
    pub data: Vec<EmbeddingObject>,
    #[serde(default)]
    pub model: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub usage: Option<Usage>,
    #[serde(flatten)]
    pub extra: Map<String, Value>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct EmbeddingObject {
    #[serde(default)]
    pub object: String,
    #[serde(default)]
    pub index: u32,
    #[serde(default)]
    pub embedding: Vec<f32>,
    #[serde(flatten)]
    pub extra: Map<String, Value>,
}

impl EmbeddingResponse {
    pub fn new(model: impl Into<String>, data: Vec<EmbeddingObject>) -> Self {
        Self {
            object: "list".to_string(),
            data,
            model: model.into(),
            usage: None,
            extra: Map::new(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn multimodal_content_input_round_trips() {
        let input = serde_json::json!([{
            "content": [
                {"type": "text", "text": "a photo"},
                {"type": "image_url", "image_url": {"url": "data:image/jpeg;base64,AAAA"}}
            ]
        }]);
        let request: EmbeddingRequest = serde_json::from_value(serde_json::json!({
            "model": "embeddinggemma-2",
            "input": input,
            "dimensions": 768,
            "encoding_format": "float"
        }))
        .unwrap();
        assert!(matches!(request.input, EmbeddingInput::Content(ref values) if values.len() == 1));
        assert_eq!(request.input.len(), 1);
        let encoded = serde_json::to_value(&request).unwrap();
        assert_eq!(encoded["input"], input);
        assert_eq!(encoded["dimensions"], 768);
        assert_eq!(encoded["encoding_format"], "float");
    }

    #[test]
    fn text_and_token_inputs_keep_their_variants() {
        let text: EmbeddingRequest =
            serde_json::from_value(serde_json::json!({"model": "m", "input": "hello"})).unwrap();
        assert!(matches!(text.input, EmbeddingInput::Text(_)));

        let texts: EmbeddingRequest =
            serde_json::from_value(serde_json::json!({"model": "m", "input": ["a", "b"]})).unwrap();
        assert!(matches!(texts.input, EmbeddingInput::Texts(ref values) if values.len() == 2));

        let tokens: EmbeddingRequest =
            serde_json::from_value(serde_json::json!({"model": "m", "input": [1, 2, 3]})).unwrap();
        assert!(matches!(tokens.input, EmbeddingInput::TokenIds(ref values) if values.len() == 3));
    }
}
