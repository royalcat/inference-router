use std::sync::{Arc, RwLock};

use async_trait::async_trait;
use axum::Router;
use axum::http::HeaderMap;
use inference_api::engine::{CallContext, ChatStream, Engine};
use inference_api::error::ApiError;
use inference_api::service::{InferenceService, Limits};
use inference_api::types::{
    Capabilities, ChatRequest, DecisionRequest, DecisionResponse, EmbeddingRequest,
    EmbeddingResponse, ModelCard,
};
use inference_api_axum::router::{ApiState, Authenticator, router};
use inference_router::client::media::MediaFetchOptions;
use inference_router::engine::RouterEngine;
use tower_http::trace::TraceLayer;

use crate::batch::Batches;
use crate::catalog_loader::load_catalog;
use crate::crypto::MasterKey;
use crate::live::LiveRequests;
use crate::observer::DbObserver;
use crate::store::Store;
use crate::tokens::TokenStore;

#[derive(Clone)]
pub struct DbAuthenticator {
    tokens: TokenStore,
}

impl DbAuthenticator {
    pub fn new(store: Arc<dyn Store>) -> Self {
        Self {
            tokens: TokenStore::new(store),
        }
    }
}

#[async_trait]
impl Authenticator for DbAuthenticator {
    async fn authenticate(&self, headers: &HeaderMap) -> Result<CallContext, ApiError> {
        self.tokens.authenticate(headers).await
    }
}

/// An engine whose provider/model graph can be rebuilt from the database
/// without restarting the process.
pub struct ReloadableEngine {
    store: Arc<dyn Store>,
    master_key: MasterKey,
    media: MediaFetchOptions,
    default_stream_idle_ms: Option<u64>,
    current: RwLock<Arc<RouterEngine>>,
}

impl ReloadableEngine {
    pub async fn load(store: Arc<dyn Store>, master_key: MasterKey) -> Result<Arc<Self>, ApiError> {
        Self::load_with_media(store, master_key, MediaFetchOptions::default(), None).await
    }

    pub async fn load_with_media(
        store: Arc<dyn Store>,
        master_key: MasterKey,
        media: MediaFetchOptions,
        default_stream_idle_ms: Option<u64>,
    ) -> Result<Arc<Self>, ApiError> {
        let catalog = load_catalog(&store, &master_key, default_stream_idle_ms).await?;
        let engine = RouterEngine::with_media_options(catalog, media.clone())?;
        Ok(Arc::new(Self {
            store,
            master_key,
            media,
            default_stream_idle_ms,
            current: RwLock::new(Arc::new(engine)),
        }))
    }

    pub async fn reload(&self) -> Result<(), ApiError> {
        let catalog =
            load_catalog(&self.store, &self.master_key, self.default_stream_idle_ms).await?;
        let engine = RouterEngine::with_media_options(catalog, self.media.clone())?;
        *self
            .current
            .write()
            .unwrap_or_else(|poisoned| poisoned.into_inner()) = Arc::new(engine);
        Ok(())
    }

    fn snapshot(&self) -> Arc<RouterEngine> {
        self.current
            .read()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .clone()
    }
}

#[async_trait]
impl Engine for ReloadableEngine {
    fn models(&self) -> Vec<ModelCard> {
        self.snapshot().models()
    }

    fn capabilities(&self, model: &str) -> Option<Capabilities> {
        self.snapshot().capabilities(model)
    }

    fn name(&self) -> &'static str {
        "reloadable-router"
    }

    async fn chat(
        &self,
        request: ChatRequest,
        context: CallContext,
    ) -> Result<ChatStream, ApiError> {
        self.snapshot().chat(request, context).await
    }

    async fn embeddings(
        &self,
        request: EmbeddingRequest,
        context: CallContext,
    ) -> Result<EmbeddingResponse, ApiError> {
        self.snapshot().embeddings(request, context).await
    }

    async fn decide(
        &self,
        request: DecisionRequest,
        context: CallContext,
    ) -> Result<DecisionResponse, ApiError> {
        self.snapshot().decide(request, context).await
    }
}

/// Build the inference API router backed by the selected database, with the
/// library's default execution limits.
pub async fn build_api(
    store: Arc<dyn Store>,
    master_key: &MasterKey,
) -> Result<(Router, Arc<ReloadableEngine>, InferenceService), ApiError> {
    build_api_with_limits(store, master_key, Limits::default()).await
}

/// Build the inference API router backed by the selected database.
pub async fn build_api_with_limits(
    store: Arc<dyn Store>,
    master_key: &MasterKey,
    limits: Limits,
) -> Result<(Router, Arc<ReloadableEngine>, InferenceService), ApiError> {
    build_api_with_options(store, master_key, limits, MediaFetchOptions::default()).await
}

/// Build the inference API router with explicit execution and media limits.
pub async fn build_api_with_options(
    store: Arc<dyn Store>,
    master_key: &MasterKey,
    limits: Limits,
    media: MediaFetchOptions,
) -> Result<(Router, Arc<ReloadableEngine>, InferenceService), ApiError> {
    build_api_with_live(
        store,
        master_key,
        limits,
        media,
        Arc::new(LiveRequests::new()),
    )
    .await
}

/// Build the inference API router with a shared live-request registry, so the
/// web UI can show requests while they run.
pub async fn build_api_with_live(
    store: Arc<dyn Store>,
    master_key: &MasterKey,
    limits: Limits,
    media: MediaFetchOptions,
    live: Arc<LiveRequests>,
) -> Result<(Router, Arc<ReloadableEngine>, InferenceService), ApiError> {
    let default_stream_idle_ms = limits
        .stream_idle_timeout
        .and_then(|duration| u64::try_from(duration.as_millis()).ok());
    let engine = ReloadableEngine::load_with_media(
        store.clone(),
        master_key.clone(),
        media,
        default_stream_idle_ms,
    )
    .await?;
    let service = InferenceService::new(engine.clone() as Arc<dyn Engine>)
        .with_limits(limits)
        .with_observer(Arc::new(DbObserver::new(store.clone(), live)));
    let state = ApiState::new(service.clone())
        .with_authenticator(Arc::new(DbAuthenticator::new(store.clone())))
        .with_batches(Arc::new(Batches::new(store)));
    Ok((
        router(state).layer(TraceLayer::new_for_http()),
        engine,
        service,
    ))
}
