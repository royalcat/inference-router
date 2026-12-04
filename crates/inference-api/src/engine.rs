use std::pin::Pin;
use std::sync::Arc;
use std::time::{Duration, Instant};

use async_trait::async_trait;
use futures_core::Stream;
use serde_json::{Map, Value};
use tokio_util::sync::CancellationToken;

use crate::error::ApiError;
use crate::types::{
    Capabilities, ChatEvent, ChatRequest, DecisionRequest, DecisionResponse, EmbeddingRequest,
    EmbeddingResponse, ModelCard,
};

/// The stream an engine returns for a chat request.
pub type ChatStream = Pin<Box<dyn Stream<Item = Result<ChatEvent, ApiError>> + Send>>;

/// The authenticated caller, when the host has one.
#[derive(Debug, Clone, Default)]
pub struct Principal {
    /// Stable subject, usually `<issuer>|<sub>` or a local user id.
    pub subject: String,
    pub user_id: Option<String>,
    pub token_id: Option<String>,
    pub scopes: Vec<String>,
    /// `None` means every model is allowed.
    pub allowed_models: Option<Vec<String>>,
    pub attributes: Map<String, Value>,
}

impl Principal {
    pub fn allows_model(&self, model: &str) -> bool {
        match &self.allowed_models {
            None => true,
            Some(models) => models
                .iter()
                .any(|allowed| allowed == model || allowed == "*"),
        }
    }

    pub fn has_scope(&self, scope: &str) -> bool {
        self.scopes
            .iter()
            .any(|value| value == scope || value == "*")
    }
}

/// Per-request context passed through the service and into engines.
#[derive(Debug, Clone)]
pub struct CallContext {
    pub request_id: String,
    pub principal: Option<Principal>,
    pub deadline: Option<Instant>,
    pub cancellation: CancellationToken,
    /// Host-defined attributes: logging policy, route tags, trace ids.
    pub attributes: Map<String, Value>,
}

impl Default for CallContext {
    fn default() -> Self {
        Self::new()
    }
}

impl CallContext {
    pub fn new() -> Self {
        Self {
            request_id: format!("req-{}", uuid::Uuid::now_v7().simple()),
            principal: None,
            deadline: None,
            cancellation: CancellationToken::new(),
            attributes: Map::new(),
        }
    }

    pub fn with_principal(mut self, principal: Principal) -> Self {
        self.principal = Some(principal);
        self
    }

    pub fn with_timeout(mut self, timeout: Duration) -> Self {
        self.deadline = Instant::now().checked_add(timeout);
        self
    }

    pub fn with_attribute(mut self, key: impl Into<String>, value: Value) -> Self {
        self.attributes.insert(key.into(), value);
        self
    }

    pub fn is_cancelled(&self) -> bool {
        self.cancellation.is_cancelled()
    }

    pub fn remaining(&self) -> Option<Duration> {
        self.deadline
            .map(|deadline| deadline.saturating_duration_since(Instant::now()))
    }

    pub fn is_expired(&self) -> bool {
        self.remaining()
            .is_some_and(|remaining| remaining.is_zero())
    }
}

/// One inference implementation.
///
/// Engines are object-safe and shared behind an `Arc`. `chat` is always a
/// stream, even for non-streaming clients; the service layer aggregates it.
#[async_trait]
pub trait Engine: Send + Sync + 'static {
    /// Public model cards this engine serves.
    fn models(&self) -> Vec<ModelCard>;

    /// Capabilities for one public model id.
    fn capabilities(&self, model: &str) -> Option<Capabilities> {
        self.models()
            .into_iter()
            .find(|card| card.id == model)
            .map(|card| card.capabilities)
    }

    /// A short name for logs and routing diagnostics.
    fn name(&self) -> &'static str {
        "engine"
    }

    /// Run one chat request. Implementations may return an error immediately or
    /// yield [`ChatEvent::Done`] at the end; both are accepted.
    async fn chat(
        &self,
        request: ChatRequest,
        context: CallContext,
    ) -> Result<ChatStream, ApiError>;

    /// Run one embeddings request.
    async fn embeddings(
        &self,
        request: EmbeddingRequest,
        context: CallContext,
    ) -> Result<EmbeddingResponse, ApiError> {
        let _ = (request, context);
        Err(ApiError::unsupported(format!(
            "{} does not implement embeddings",
            self.name()
        )))
    }

    /// Run one SystemOne decision request.
    async fn decide(
        &self,
        request: DecisionRequest,
        context: CallContext,
    ) -> Result<DecisionResponse, ApiError> {
        let _ = (request, context);
        Err(ApiError::unsupported(format!(
            "{} does not implement decisions",
            self.name()
        )))
    }
}

/// A convenience for engines that only produce a single response: yield one
/// start event, one delta, a finish event, and a done marker.
pub fn single_response_stream(response: ModelCard, content: String) -> ChatStream {
    let start = ChatEvent::Start {
        id: format!("chatcmpl-{}", uuid::Uuid::now_v7().simple()),
        model: response.id,
        created: crate::types::unix_now(),
        provider: None,
    };
    let events = vec![
        Ok(start),
        Ok(ChatEvent::Delta {
            index: 0,
            delta: crate::types::ChatDelta {
                role: Some(crate::types::Role::Assistant),
                content: Some(content),
                ..Default::default()
            },
        }),
        Ok(ChatEvent::Finish {
            index: 0,
            reason: crate::types::FinishReason::Stop,
        }),
        Ok(ChatEvent::Done),
    ];
    Box::pin(futures_util::stream::iter(events))
}

/// Shared engine handle used by the service layer and deployments.
pub type SharedEngine = Arc<dyn Engine>;
