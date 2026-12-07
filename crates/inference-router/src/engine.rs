use std::collections::HashMap;
use std::pin::Pin;
use std::sync::Arc;
use std::task::{Context, Poll};

use async_trait::async_trait;
use futures_util::Stream;
use inference_api::engine::{CallContext, ChatStream, Engine};
use inference_api::error::ApiError;
use inference_api::types::{
    Capabilities, ChatEvent, ChatRequest, DecisionRequest, DecisionResponse, EmbeddingRequest,
    EmbeddingResponse, ModelCard,
};

use crate::catalog::{Catalog, ProviderKind};
use crate::client::ProviderClient;
use crate::client::media::MediaFetchOptions;
use crate::client::ollama::OllamaClient;
use crate::client::openai::OpenAiCompatibleClient;
use crate::policy::{RoutePlan, should_fallback};

/// Provider clients keyed by provider id.
pub struct ProviderRegistry {
    clients: HashMap<String, Arc<dyn ProviderClient>>,
}

impl ProviderRegistry {
    pub fn from_catalog(catalog: &Catalog) -> Result<Self, ApiError> {
        Self::with_media(catalog, &MediaFetchOptions::default())
    }

    pub fn with_media(catalog: &Catalog, media: &MediaFetchOptions) -> Result<Self, ApiError> {
        let mut clients: HashMap<String, Arc<dyn ProviderClient>> = HashMap::new();
        for provider in catalog.providers.values() {
            let client: Arc<dyn ProviderClient> = match provider.kind {
                ProviderKind::OpenAi | ProviderKind::SystemOne => {
                    Arc::new(OpenAiCompatibleClient::with_media(provider, media.clone())?)
                }
                ProviderKind::Ollama => {
                    Arc::new(OllamaClient::with_media(provider, media.clone())?)
                }
                ProviderKind::Anthropic => {
                    return Err(ApiError::unsupported(format!(
                        "anthropic provider {} is not wired yet",
                        provider.id
                    )));
                }
            };
            clients.insert(provider.id.clone(), client);
        }
        Ok(Self { clients })
    }

    pub fn insert(&mut self, id: impl Into<String>, client: Arc<dyn ProviderClient>) {
        self.clients.insert(id.into(), client);
    }

    pub fn get(&self, id: &str) -> Result<Arc<dyn ProviderClient>, ApiError> {
        self.clients
            .get(id)
            .cloned()
            .ok_or_else(|| ApiError::internal(format!("provider {id} has no client")))
    }
}

/// The routing engine: implements the same [`Engine`] contract as an in-process
/// model, but fans out to deployments and applies the model's policy.
pub struct RouterEngine {
    catalog: Arc<Catalog>,
    providers: ProviderRegistry,
}

impl RouterEngine {
    pub fn new(catalog: Catalog) -> Result<Self, ApiError> {
        Self::with_media_options(catalog, MediaFetchOptions::default())
    }

    pub fn with_media_options(
        catalog: Catalog,
        media: MediaFetchOptions,
    ) -> Result<Self, ApiError> {
        catalog.validate().map_err(ApiError::invalid_request)?;
        let providers = ProviderRegistry::with_media(&catalog, &media)?;
        Ok(Self {
            catalog: Arc::new(catalog),
            providers,
        })
    }

    pub fn with_providers(catalog: Catalog, providers: ProviderRegistry) -> Result<Self, ApiError> {
        catalog.validate().map_err(ApiError::invalid_request)?;
        Ok(Self {
            catalog: Arc::new(catalog),
            providers,
        })
    }

    pub fn catalog(&self) -> &Catalog {
        &self.catalog
    }

    fn plan(&self, model: &str, required: &Capabilities) -> Result<RoutePlan, ApiError> {
        let resolved = self.catalog.resolve(model).ok_or_else(|| {
            ApiError::not_found(format!("model {model} is not served")).with_param("model")
        })?;
        let plan = RoutePlan::new(resolved, required);
        if plan.is_empty() {
            return Err(ApiError::invalid_request(format!(
                "model {model} has no deployment that supports this request"
            )));
        }
        Ok(plan)
    }

    async fn route_chat(
        &self,
        request: ChatRequest,
        context: CallContext,
    ) -> Result<ChatStream, ApiError> {
        let plan = self.plan(&request.model, &request.required_capabilities())?;
        let mut last_error: Option<ApiError> = None;
        let candidates = plan.candidates.len();
        for (attempt, deployment) in plan.candidates.iter().enumerate() {
            let client = self.providers.get(&deployment.provider_id)?;
            match client
                .chat(&deployment.upstream_model, request.clone(), context.clone())
                .await
            {
                Ok(stream) => {
                    return Ok(Box::pin(RewriteStart {
                        inner: stream,
                        public_model: request.model.clone(),
                        provider: deployment.provider_id.clone(),
                    }));
                }
                Err(error) => {
                    if should_fallback(plan.policy(), &error, attempt as u32 + 1, candidates) {
                        last_error = Some(error);
                        continue;
                    }
                    return Err(error.with_upstream(inference_api::UpstreamError {
                        message: format!("deployment {} failed", deployment.id),
                        provider: Some(deployment.provider_id.clone()),
                        status: None,
                        code: None,
                    }));
                }
            }
        }
        Err(last_error.unwrap_or_else(|| {
            ApiError::overloaded(format!("model {} has no healthy deployment", request.model))
        }))
    }

    async fn route_embeddings(
        &self,
        request: EmbeddingRequest,
        context: CallContext,
    ) -> Result<EmbeddingResponse, ApiError> {
        let required = Capabilities {
            embeddings: true,
            ..Capabilities::new()
        };
        let plan = self.plan(&request.model, &required)?;
        let mut last_error: Option<ApiError> = None;
        let candidates = plan.candidates.len();
        for (attempt, deployment) in plan.candidates.iter().enumerate() {
            let client = self.providers.get(&deployment.provider_id)?;
            match client
                .embeddings(&deployment.upstream_model, request.clone(), context.clone())
                .await
            {
                Ok(mut response) => {
                    response.model = request.model.clone();
                    return Ok(response);
                }
                Err(error) => {
                    if should_fallback(plan.policy(), &error, attempt as u32 + 1, candidates) {
                        last_error = Some(error);
                        continue;
                    }
                    return Err(error);
                }
            }
        }
        Err(last_error.unwrap_or_else(|| {
            ApiError::overloaded(format!("model {} has no healthy deployment", request.model))
        }))
    }

    async fn route_decisions(
        &self,
        request: DecisionRequest,
        context: CallContext,
    ) -> Result<DecisionResponse, ApiError> {
        let model = request
            .model
            .clone()
            .or_else(|| self.catalog.cards().first().map(|card| card.id.clone()))
            .ok_or_else(|| ApiError::invalid_request("model is required"))?;
        let required = Capabilities {
            decisions: true,
            ..Capabilities::new()
        };
        let plan = self.plan(&model, &required)?;
        let mut last_error: Option<ApiError> = None;
        let candidates = plan.candidates.len();
        for (attempt, deployment) in plan.candidates.iter().enumerate() {
            let client = self.providers.get(&deployment.provider_id)?;
            match client
                .decide(&deployment.upstream_model, request.clone(), context.clone())
                .await
            {
                Ok(mut response) => {
                    response.model = Some(model.clone());
                    return Ok(response);
                }
                Err(error) => {
                    if should_fallback(plan.policy(), &error, attempt as u32 + 1, candidates) {
                        last_error = Some(error);
                        continue;
                    }
                    return Err(error);
                }
            }
        }
        Err(last_error.unwrap_or_else(|| {
            ApiError::overloaded(format!("model {model} has no healthy deployment"))
        }))
    }
}

#[async_trait]
impl Engine for RouterEngine {
    fn models(&self) -> Vec<ModelCard> {
        self.catalog.cards()
    }

    fn capabilities(&self, model: &str) -> Option<Capabilities> {
        self.catalog
            .model(model)
            .map(|model| model.card.capabilities)
    }

    fn name(&self) -> &'static str {
        "router"
    }

    async fn chat(
        &self,
        request: ChatRequest,
        context: CallContext,
    ) -> Result<ChatStream, ApiError> {
        self.route_chat(request, context).await
    }

    async fn embeddings(
        &self,
        request: EmbeddingRequest,
        context: CallContext,
    ) -> Result<EmbeddingResponse, ApiError> {
        self.route_embeddings(request, context).await
    }

    async fn decide(
        &self,
        request: DecisionRequest,
        context: CallContext,
    ) -> Result<DecisionResponse, ApiError> {
        self.route_decisions(request, context).await
    }
}

/// Rewrite the upstream `Start` event so clients see the public model alias and
/// the deployment provider.
struct RewriteStart {
    inner: ChatStream,
    public_model: String,
    provider: String,
}

impl Stream for RewriteStart {
    type Item = Result<ChatEvent, ApiError>;

    fn poll_next(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Option<Self::Item>> {
        match self.inner.as_mut().poll_next(cx) {
            Poll::Ready(Some(Ok(ChatEvent::Start { id, created, .. }))) => {
                let event = ChatEvent::Start {
                    id,
                    model: self.public_model.clone(),
                    created,
                    provider: Some(self.provider.clone()),
                };
                Poll::Ready(Some(Ok(event)))
            }
            other => other,
        }
    }
}
