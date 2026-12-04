use serde::{Deserialize, Serialize};

/// What an engine can do for a given model.
///
/// Capabilities are descriptive, not a promise: the router uses them to choose
/// a deployment before the request reaches an engine. `streaming` means the
/// engine produces incremental events; `chat` and `embeddings` are the primary
/// surfaces.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct Capabilities {
    #[serde(default)]
    pub chat: bool,
    #[serde(default)]
    pub embeddings: bool,
    #[serde(default)]
    pub decisions: bool,
    #[serde(default)]
    pub streaming: bool,
    #[serde(default)]
    pub tools: bool,
    #[serde(default)]
    pub vision: bool,
    #[serde(default)]
    pub video: bool,
    #[serde(default)]
    pub audio: bool,
    #[serde(default)]
    pub json_mode: bool,
    #[serde(default)]
    pub reasoning: bool,
}

impl Capabilities {
    pub const fn chat_only() -> Self {
        Self {
            chat: true,
            streaming: true,
            ..Self::new()
        }
    }

    pub const fn embedding_only() -> Self {
        Self {
            embeddings: true,
            ..Self::new()
        }
    }

    pub const fn decision_only() -> Self {
        Self {
            decisions: true,
            ..Self::new()
        }
    }

    pub const fn new() -> Self {
        Self {
            chat: false,
            embeddings: false,
            decisions: false,
            streaming: false,
            tools: false,
            vision: false,
            video: false,
            audio: false,
            json_mode: false,
            reasoning: false,
        }
    }

    /// True when this capability set can serve `other`.
    pub const fn contains(&self, other: &Self) -> bool {
        (!other.chat || self.chat)
            && (!other.embeddings || self.embeddings)
            && (!other.decisions || self.decisions)
            && (!other.streaming || self.streaming)
            && (!other.tools || self.tools)
            && (!other.vision || self.vision)
            && (!other.video || self.video)
            && (!other.audio || self.audio)
            && (!other.json_mode || self.json_mode)
            && (!other.reasoning || self.reasoning)
    }
}

/// Pricing in USD per unit, matching OpenRouter's model-card shape.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct Pricing {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub prompt: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub completion: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub request: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub image: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub web_search: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub internal_reasoning: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub input_cache_read: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub input_cache_write: Option<f64>,
    #[serde(flatten)]
    pub extra: serde_json::Map<String, serde_json::Value>,
}

/// OpenRouter-style architecture metadata.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct ModelArchitecture {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub modality: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub input_modalities: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub output_modalities: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tokenizer: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub instruct_type: Option<String>,
    #[serde(flatten)]
    pub extra: serde_json::Map<String, serde_json::Value>,
}

/// The public description of one served model.
///
/// This is the rich OpenRouter-shaped record. The OpenAI `/v1/models`
/// projection keeps only id, creation time and owner.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct ModelCard {
    pub id: String,
    #[serde(default)]
    pub name: String,
    #[serde(default)]
    pub created: i64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub context_length: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_completion_tokens: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub canonical_slug: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub architecture: Option<ModelArchitecture>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pricing: Option<Pricing>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub supported_parameters: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub provider: Option<String>,
    #[serde(default)]
    pub capabilities: Capabilities,
    #[serde(flatten)]
    pub extra: serde_json::Map<String, serde_json::Value>,
}

impl ModelCard {
    pub fn new(id: impl Into<String>) -> Self {
        let id = id.into();
        Self {
            name: id.clone(),
            id,
            ..Self::default()
        }
    }

    pub fn with_capabilities(mut self, capabilities: Capabilities) -> Self {
        self.capabilities = capabilities;
        self
    }

    pub fn with_context_length(mut self, context_length: u32) -> Self {
        self.context_length = Some(context_length);
        self
    }
}

/// OpenAI's minimal model object.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct OpenAiModel {
    pub id: String,
    pub object: String,
    pub created: i64,
    pub owned_by: String,
}

impl From<&ModelCard> for OpenAiModel {
    fn from(card: &ModelCard) -> Self {
        Self {
            id: card.id.clone(),
            object: "model".to_string(),
            created: card.created,
            owned_by: card
                .provider
                .clone()
                .unwrap_or_else(|| "inference-router".into()),
        }
    }
}
