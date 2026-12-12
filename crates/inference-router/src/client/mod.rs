//! Upstream provider clients.

mod idle;

pub mod media;
pub mod ollama;
pub mod openai;

use async_trait::async_trait;

use inference_api::engine::{CallContext, ChatStream};
use inference_api::error::ApiError;
use inference_api::types::{
    ChatRequest, DecisionRequest, DecisionResponse, EmbeddingRequest, EmbeddingResponse, ModelCard,
};

use crate::catalog::ProviderKind;

/// One provider transport. The router owns model resolution and policy; a
/// client only knows how to speak one upstream protocol.
#[async_trait]
pub trait ProviderClient: Send + Sync {
    fn kind(&self) -> ProviderKind;

    /// Models the upstream advertises through its own discovery endpoint.
    ///
    /// The default is an empty list: clients that only serve known deployment
    /// ids do not need to implement discovery.
    async fn models(&self) -> Result<Vec<ModelCard>, ApiError> {
        Ok(Vec::new())
    }

    async fn chat(
        &self,
        upstream_model: &str,
        request: ChatRequest,
        context: CallContext,
    ) -> Result<ChatStream, ApiError>;

    async fn embeddings(
        &self,
        upstream_model: &str,
        request: EmbeddingRequest,
        context: CallContext,
    ) -> Result<EmbeddingResponse, ApiError> {
        let _ = (upstream_model, request, context);
        Err(ApiError::unsupported(format!(
            "{:?} provider does not implement embeddings",
            self.kind()
        )))
    }

    async fn decide(
        &self,
        upstream_model: &str,
        request: DecisionRequest,
        context: CallContext,
    ) -> Result<DecisionResponse, ApiError> {
        let _ = (upstream_model, request, context);
        Err(ApiError::unsupported(format!(
            "{:?} provider does not implement decisions",
            self.kind()
        )))
    }
}
