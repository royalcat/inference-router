use base64::Engine as _;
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
    /// Native Ollama `options.num_ctx`: the context window used when embedding
    /// input is truncated. This is an internal hint: it is never serialized or
    /// forwarded to providers whose API does not define `num_ctx`.
    #[serde(skip)]
    pub num_ctx: Option<u32>,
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
    pub embedding: EmbeddingVector,
    #[serde(flatten)]
    pub extra: Map<String, Value>,
}

/// One embedding vector as returned by an upstream.
///
/// OpenAI clients may ask for `encoding_format: "base64"`, in which case the
/// vector is a base64 string of little-endian f32 values. The router keeps the
/// upstream shape so the client can decode what it asked for.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(untagged)]
pub enum EmbeddingVector {
    Float(Vec<f32>),
    Base64(String),
}

impl Default for EmbeddingVector {
    fn default() -> Self {
        Self::Float(Vec::new())
    }
}

impl From<Vec<f32>> for EmbeddingVector {
    fn from(values: Vec<f32>) -> Self {
        Self::Float(values)
    }
}

impl EmbeddingVector {
    /// Decode to floats; base64 is the OpenAI wire format (little-endian f32).
    pub fn as_floats(&self) -> Option<Vec<f32>> {
        match self {
            Self::Float(values) => Some(values.clone()),
            Self::Base64(encoded) => {
                let bytes = base64::engine::general_purpose::STANDARD
                    .decode(encoded)
                    .ok()?;
                if bytes.len() % 4 != 0 {
                    return None;
                }
                Some(
                    bytes
                        .as_chunks::<4>()
                        .0
                        .iter()
                        .map(|chunk| f32::from_le_bytes(*chunk))
                        .collect(),
                )
            }
        }
    }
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
    fn base64_embeddings_round_trip() {
        use base64::Engine as _;

        let values = vec![1.0f32, 2.0];
        let bytes: Vec<u8> = values
            .iter()
            .flat_map(|value| value.to_le_bytes())
            .collect();
        let encoded = base64::engine::general_purpose::STANDARD.encode(&bytes);
        let body = serde_json::json!({
            "object": "list",
            "data": [{"object": "embedding", "index": 0, "embedding": encoded}],
            "model": "m"
        });
        let response: EmbeddingResponse = serde_json::from_value(body.clone()).unwrap();
        assert!(matches!(
            response.data[0].embedding,
            EmbeddingVector::Base64(_)
        ));
        assert_eq!(response.data[0].embedding.as_floats(), Some(values));
        let encoded_back = serde_json::to_value(&response).unwrap();
        assert_eq!(
            encoded_back["data"][0]["embedding"],
            body["data"][0]["embedding"]
        );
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
