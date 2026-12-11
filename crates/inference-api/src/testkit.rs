//! Small in-process engine used by tests, examples and downstream crates.

use async_trait::async_trait;

use serde_json::{Map, Value};

use crate::engine::{CallContext, ChatStream, Engine};
use crate::error::ApiError;
use crate::types::{
    Capabilities, ChatDelta, ChatEvent, ChatRequest, DecisionRequest, DecisionResponse,
    EmbeddingInput, EmbeddingObject, EmbeddingRequest, EmbeddingResponse, FinishReason,
    MessageContent, ModelCard, Role, Usage,
};

/// A deterministic engine that streams a fixed set of text chunks.
pub struct FakeEngine {
    model: String,
    chunks: Vec<String>,
    capabilities: Capabilities,
    usage: Usage,
    metadata: Map<String, Value>,
}

impl FakeEngine {
    pub fn new(model: impl Into<String>) -> Self {
        Self {
            model: model.into(),
            chunks: vec!["hello".to_string(), " world".to_string()],
            capabilities: Capabilities {
                chat: true,
                embeddings: true,
                decisions: true,
                streaming: true,
                tools: true,
                vision: true,
                video: true,
                audio: true,
                json_mode: true,
                reasoning: true,
            },
            usage: Usage::new(7, 3),
            metadata: Map::new(),
        }
    }

    pub fn with_chunks(mut self, chunks: impl IntoIterator<Item = impl Into<String>>) -> Self {
        self.chunks = chunks.into_iter().map(Into::into).collect();
        self
    }

    pub fn with_capabilities(mut self, capabilities: Capabilities) -> Self {
        self.capabilities = capabilities;
        self
    }

    pub fn with_usage(mut self, usage: Usage) -> Self {
        self.usage = usage;
        self
    }

    pub fn with_metadata(mut self, metadata: Map<String, Value>) -> Self {
        self.metadata = metadata;
        self
    }

    pub fn model(&self) -> &str {
        &self.model
    }
}

#[async_trait]
impl Engine for FakeEngine {
    fn models(&self) -> Vec<ModelCard> {
        vec![
            ModelCard::new(self.model.clone())
                .with_capabilities(self.capabilities)
                .with_context_length(32_768),
        ]
    }

    fn capabilities(&self, model: &str) -> Option<Capabilities> {
        (model == self.model).then_some(self.capabilities)
    }

    fn name(&self) -> &'static str {
        "fake"
    }

    async fn chat(
        &self,
        request: ChatRequest,
        _context: CallContext,
    ) -> Result<ChatStream, ApiError> {
        let id = format!("chatcmpl-{}", uuid::Uuid::now_v7().simple());
        let created = crate::types::unix_now();
        let model = request.model.clone();
        let mut events: Vec<Result<ChatEvent, ApiError>> = vec![Ok(ChatEvent::Start {
            id,
            model,
            created,
            provider: Some("fake".to_string()),
        })];
        for chunk in &self.chunks {
            events.push(Ok(ChatEvent::Delta {
                index: 0,
                delta: ChatDelta {
                    role: None,
                    content: Some(chunk.clone()),
                    ..ChatDelta::default()
                },
            }));
        }
        events.push(Ok(ChatEvent::Usage(self.usage.clone())));
        if !self.metadata.is_empty() {
            events.push(Ok(ChatEvent::Metadata(self.metadata.clone())));
        }
        events.push(Ok(ChatEvent::Finish {
            index: 0,
            reason: FinishReason::Stop,
        }));
        events.push(Ok(ChatEvent::Done));
        Ok(Box::pin(futures_util::stream::iter(events)))
    }

    async fn embeddings(
        &self,
        request: EmbeddingRequest,
        _context: CallContext,
    ) -> Result<EmbeddingResponse, ApiError> {
        let count = request.input.len();
        let data = (0..count)
            .map(|index| EmbeddingObject {
                object: "embedding".to_string(),
                index: index as u32,
                embedding: vec![0.1, 0.2, 0.3, 0.4].into(),
                extra: Default::default(),
            })
            .collect();
        Ok(EmbeddingResponse::new(request.model, data)
            .with_usage(crate::types::Usage::new(4 * count as u32, 0)))
    }

    async fn decide(
        &self,
        request: DecisionRequest,
        _context: CallContext,
    ) -> Result<DecisionResponse, ApiError> {
        let answers = request
            .questions
            .keys()
            .map(|key| (key.clone(), serde_json::json!({"noul": 1.0})))
            .collect();
        Ok(DecisionResponse {
            model: request.model.or_else(|| Some(self.model.clone())),
            answers,
            usage: Some(crate::types::Usage::new(8, 0)),
            extra: Default::default(),
        })
    }
}

impl EmbeddingResponse {
    fn with_usage(mut self, usage: crate::types::Usage) -> Self {
        self.usage = Some(usage);
        self
    }
}

/// A tiny helper for tests that want a one-message assistant response.
pub fn text_response(
    model: impl Into<String>,
    content: impl Into<String>,
) -> crate::types::ChatResponse {
    let model = model.into();
    let content = content.into();
    let mut response = crate::types::ChatResponse::empty(model);
    response.choices.push(crate::types::Choice {
        index: 0,
        message: crate::types::Message {
            role: Role::Assistant,
            content: Some(MessageContent::Text(content)),
            ..Default::default()
        },
        finish_reason: Some(FinishReason::Stop),
        logprobs: None,
        extra: Default::default(),
    });
    response
}

/// Construct an embedding request for tests.
pub fn text_embedding_request(model: impl Into<String>, inputs: Vec<&str>) -> EmbeddingRequest {
    EmbeddingRequest {
        model: model.into(),
        input: if inputs.len() == 1 {
            EmbeddingInput::Text(inputs[0].to_string())
        } else {
            EmbeddingInput::Texts(inputs.into_iter().map(str::to_string).collect())
        },
        ..EmbeddingRequest::default()
    }
}
