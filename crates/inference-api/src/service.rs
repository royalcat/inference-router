use std::pin::Pin;
use std::sync::Arc;
use std::task::{Context, Poll};
use std::time::{Duration, Instant};

use async_trait::async_trait;
use futures_core::Stream;
use serde_json::Value;
use tokio::time::timeout;

use crate::engine::{CallContext, ChatStream, Engine};
use crate::error::ApiError;
use crate::stream::aggregate_chat;
use crate::types::{
    Capabilities, ChatEvent, ChatRequest, ChatResponse, DecisionRequest, DecisionResponse,
    EmbeddingRequest, EmbeddingResponse, ModelCard, Usage,
};

/// Transport limits shared by the service and its HTTP adapter.
#[derive(Debug, Clone)]
pub struct Limits {
    pub max_body_bytes: usize,
    /// HTTP body cap for `POST /v1/files`. `0` disables the adapter cap.
    ///
    /// The host's batch storage may still enforce its own file size limit.
    pub files_max_body_bytes: usize,
    pub max_batch_items: usize,
    /// Service-level cap on one inference call. `None` disables it.
    pub request_timeout: Option<Duration>,
    pub stream_idle_timeout: Option<Duration>,
}

impl Default for Limits {
    fn default() -> Self {
        Self {
            max_body_bytes: 32 * 1024 * 1024,
            files_max_body_bytes: 32 * 1024 * 1024,
            max_batch_items: 50_000,
            request_timeout: Some(Duration::from_secs(600)),
            stream_idle_timeout: Some(Duration::from_secs(300)),
        }
    }
}

/// One finished request, as seen by a host observer.
#[derive(Debug, Clone)]
pub struct CallOutcome {
    pub operation: String,
    pub model: String,
    pub status: u16,
    pub usage: Option<Usage>,
    pub error: Option<ApiError>,
    pub latency: Duration,
    pub first_token: Option<Duration>,
    pub cancelled: bool,
    pub bytes_out: u64,
    /// Serialized response body when the host asked for body logging.
    pub response_body: Option<serde_json::Value>,
}

/// Host hook for request logs, metrics and per-token accounting.
///
/// The service calls [`on_start`](Self::on_start) once a request passed
/// validation and is about to reach the engine, then awaits
/// [`on_finish`](Self::on_finish) on non-streaming paths or spawns it when a
/// stream ends so a slow database does not hold the response open.
#[async_trait]
pub trait ApiObserver: Send + Sync {
    /// Called when a request is about to run. Hosts use this to show in-flight
    /// work; keep it quick because the service awaits it before the engine
    /// call.
    async fn on_start(&self, _context: &CallContext, _operation: &str, _model: &str) {}

    async fn on_finish(&self, context: &CallContext, outcome: CallOutcome);
}

/// The transport-free inference path shared by HTTP handlers and batch workers.
#[derive(Clone)]
pub struct InferenceService {
    engine: Arc<dyn Engine>,
    observer: Option<Arc<dyn ApiObserver>>,
    limits: Limits,
}

impl InferenceService {
    pub fn new(engine: Arc<dyn Engine>) -> Self {
        Self {
            engine,
            observer: None,
            limits: Limits::default(),
        }
    }

    pub fn from_engine<E: Engine>(engine: E) -> Self {
        Self::new(Arc::new(engine))
    }

    pub fn with_observer(mut self, observer: Arc<dyn ApiObserver>) -> Self {
        self.observer = Some(observer);
        self
    }

    pub fn with_limits(mut self, limits: Limits) -> Self {
        self.limits = limits;
        self
    }

    pub fn limits(&self) -> &Limits {
        &self.limits
    }

    pub fn engine(&self) -> &Arc<dyn Engine> {
        &self.engine
    }

    pub fn models(&self) -> Vec<ModelCard> {
        self.engine.models()
    }

    pub fn models_for(&self, context: &CallContext) -> Vec<ModelCard> {
        let mut models = self.engine.models();
        if let Some(principal) = &context.principal {
            models.retain(|card| principal.allows_model(&card.id));
        }
        models.sort_by(|left, right| left.id.cmp(&right.id));
        models
    }

    pub fn capabilities(&self, model: &str) -> Option<Capabilities> {
        self.engine.capabilities(model)
    }

    pub fn resolve_model(&self, model: &str, context: &CallContext) -> Result<ModelCard, ApiError> {
        if model.trim().is_empty() {
            return Err(ApiError::invalid_request("model is required").with_param("model"));
        }
        if let Some(principal) = &context.principal
            && !principal.allows_model(model)
        {
            return Err(ApiError::permission_denied(format!(
                "token is not allowed to use model {model}"
            )));
        }
        self.models()
            .into_iter()
            .find(|card| card.id == model)
            .ok_or_else(|| {
                ApiError::not_found(format!("model {model} is not served")).with_param("model")
            })
    }

    fn validate_chat(
        &self,
        request: &ChatRequest,
        context: &CallContext,
    ) -> Result<ModelCard, ApiError> {
        let card = self.resolve_model(&request.model, context)?;
        if request.messages.is_empty() {
            return Err(
                ApiError::invalid_request("messages must not be empty").with_param("messages")
            );
        }
        let required = request.required_capabilities();
        if !card.capabilities.contains(&required) {
            return Err(ApiError::invalid_request(format!(
                "model {} does not support this request",
                request.model
            )));
        }
        Ok(card)
    }

    async fn chat_raw(
        &self,
        request: ChatRequest,
        context: CallContext,
    ) -> Result<ChatStream, ApiError> {
        self.validate_chat(&request, &context)?;
        self.observe_start("chat", &request.model, &context).await;
        self.with_timeout(self.engine.chat(request, context.clone()), &context)
            .await
    }

    /// Returns an observed stream. The observer fires when the stream ends or
    /// when the consumer drops it.
    pub async fn chat(
        &self,
        request: ChatRequest,
        context: CallContext,
    ) -> Result<ChatStream, ApiError> {
        let started = Instant::now();
        let model = request.model.clone();
        match self.chat_raw(request, context.clone()).await {
            Ok(stream) => Ok(self.observe_stream(stream, context, model, started)),
            Err(error) => {
                self.record_error("chat", &model, &context, started, &error)
                    .await;
                Err(error)
            }
        }
    }

    /// Non-streaming chat: runs the same engine path and aggregates the stream.
    pub async fn chat_complete(
        &self,
        request: ChatRequest,
        context: CallContext,
    ) -> Result<ChatResponse, ApiError> {
        let started = Instant::now();
        let model = request.model.clone();
        let stream = match self.chat_raw(request.clone(), context.clone()).await {
            Ok(stream) => stream,
            Err(error) => {
                self.record_error("chat", &model, &context, started, &error)
                    .await;
                return Err(error);
            }
        };
        let first_token = Instant::now().saturating_duration_since(started);
        match aggregate_chat(stream, &request).await {
            Ok(response) => {
                let outcome = CallOutcome {
                    operation: "chat".to_string(),
                    model,
                    status: 200,
                    usage: response.usage.clone(),
                    error: None,
                    latency: started.elapsed(),
                    first_token: Some(first_token),
                    cancelled: false,
                    bytes_out: 0,
                    response_body: serde_json::to_value(&response).ok(),
                };
                self.observe(&context, outcome).await;
                Ok(response)
            }
            Err(error) => {
                self.record_error("chat", &model, &context, started, &error)
                    .await;
                Err(error)
            }
        }
    }

    pub async fn embeddings(
        &self,
        request: EmbeddingRequest,
        context: CallContext,
    ) -> Result<EmbeddingResponse, ApiError> {
        let started = Instant::now();
        let model = request.model.clone();
        let card = self.resolve_model(&model, &context)?;
        if !card.capabilities.embeddings {
            return Err(ApiError::invalid_request(format!(
                "model {model} does not support embeddings"
            )));
        }
        self.observe_start("embeddings", &model, &context).await;
        match self
            .with_timeout(self.engine.embeddings(request, context.clone()), &context)
            .await
        {
            Ok(mut response) => {
                if let Some(usage) = &mut response.usage {
                    usage.normalise();
                }
                let outcome = CallOutcome {
                    operation: "embeddings".to_string(),
                    model,
                    status: 200,
                    usage: response.usage.clone(),
                    error: None,
                    latency: started.elapsed(),
                    first_token: None,
                    cancelled: false,
                    bytes_out: 0,
                    response_body: serde_json::to_value(&response).ok(),
                };
                self.observe(&context, outcome).await;
                Ok(response)
            }
            Err(error) => {
                self.record_error("embeddings", &model, &context, started, &error)
                    .await;
                Err(error)
            }
        }
    }

    pub async fn decide(
        &self,
        request: DecisionRequest,
        context: CallContext,
    ) -> Result<DecisionResponse, ApiError> {
        let started = Instant::now();
        let model = request.model.clone().unwrap_or_else(|| {
            self.engine
                .models()
                .first()
                .map(|card| card.id.clone())
                .unwrap_or_default()
        });
        let card = self.resolve_model(&model, &context)?;
        if !card.capabilities.decisions {
            return Err(ApiError::invalid_request(format!(
                "model {model} does not support decisions"
            )));
        }
        self.observe_start("decisions", &model, &context).await;
        match self
            .with_timeout(self.engine.decide(request, context.clone()), &context)
            .await
        {
            Ok(mut response) => {
                if response.model.is_none() {
                    response.model = Some(model.clone());
                }
                if let Some(usage) = &mut response.usage {
                    usage.normalise();
                }
                let outcome = CallOutcome {
                    operation: "decisions".to_string(),
                    model,
                    status: 200,
                    usage: response.usage.clone(),
                    error: None,
                    latency: started.elapsed(),
                    first_token: None,
                    cancelled: false,
                    bytes_out: 0,
                    response_body: serde_json::to_value(&response).ok(),
                };
                self.observe(&context, outcome).await;
                Ok(response)
            }
            Err(error) => {
                self.record_error("decisions", &model, &context, started, &error)
                    .await;
                Err(error)
            }
        }
    }

    async fn with_timeout<T>(
        &self,
        future: impl std::future::Future<Output = Result<T, ApiError>>,
        context: &CallContext,
    ) -> Result<T, ApiError> {
        // `None` means no service-level timeout: the host's deadline (if any)
        // is the only limit. `Limits::default` carries the 600 s default.
        let Some(limit) = context.remaining().or(self.limits.request_timeout) else {
            return future.await;
        };
        match timeout(limit, future).await {
            Ok(result) => result,
            Err(_) => Err(ApiError::timeout("inference request timed out")),
        }
    }

    async fn record_error(
        &self,
        operation: &str,
        model: &str,
        context: &CallContext,
        started: Instant,
        error: &ApiError,
    ) {
        let outcome = CallOutcome {
            operation: operation.to_string(),
            model: model.to_string(),
            status: error.status,
            usage: None,
            error: Some(error.clone()),
            latency: started.elapsed(),
            first_token: None,
            cancelled: error.kind == crate::error::ErrorKind::Cancelled,
            bytes_out: 0,
            response_body: None,
        };
        self.observe(context, outcome).await;
    }

    async fn observe_start(&self, operation: &str, model: &str, context: &CallContext) {
        if let Some(observer) = &self.observer {
            observer.on_start(context, operation, model).await;
        }
    }

    async fn observe(&self, context: &CallContext, outcome: CallOutcome) {
        if let Some(observer) = &self.observer {
            observer.on_finish(context, outcome).await;
        }
    }

    fn observe_stream(
        &self,
        inner: ChatStream,
        context: CallContext,
        model: String,
        started: Instant,
    ) -> ChatStream {
        Box::pin(ObservedStream {
            inner,
            observer: self.observer.clone(),
            context,
            model,
            started,
            first_token: None,
            usage: None,
            status: 200,
            error: None,
            bytes_out: 0,
            response_text: String::new(),
            finished: false,
        })
    }
}

struct ObservedStream {
    inner: ChatStream,
    observer: Option<Arc<dyn ApiObserver>>,
    context: CallContext,
    model: String,
    started: Instant,
    first_token: Option<Duration>,
    usage: Option<Usage>,
    status: u16,
    error: Option<ApiError>,
    bytes_out: u64,
    response_text: String,
    finished: bool,
}

impl ObservedStream {
    fn finish(&mut self, cancelled: bool) {
        if self.finished {
            return;
        }
        self.finished = true;
        let Some(observer) = self.observer.take() else {
            return;
        };
        let status = self
            .error
            .as_ref()
            .map(|error| error.status)
            .unwrap_or(if cancelled { 499 } else { self.status });
        let outcome = CallOutcome {
            operation: "chat".to_string(),
            model: std::mem::take(&mut self.model),
            status,
            usage: self.usage.take(),
            error: self.error.take(),
            latency: self.started.elapsed(),
            first_token: self.first_token,
            cancelled,
            bytes_out: self.bytes_out,
            response_body: (!self.response_text.is_empty())
                .then(|| serde_json::json!({"content": std::mem::take(&mut self.response_text)})),
        };
        let context = self.context.clone();
        tokio::spawn(async move {
            observer.on_finish(&context, outcome).await;
        });
    }
}

impl Stream for ObservedStream {
    type Item = Result<ChatEvent, ApiError>;

    fn poll_next(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Option<Self::Item>> {
        match self.inner.as_mut().poll_next(cx) {
            Poll::Ready(Some(Ok(event))) => {
                if self.first_token.is_none() {
                    self.first_token = Some(self.started.elapsed());
                }
                match &event {
                    ChatEvent::Usage(usage) => {
                        self.usage.get_or_insert_with(Default::default).merge(usage);
                    }
                    ChatEvent::Delta { delta, .. } => {
                        if let Some(content) = &delta.content {
                            self.bytes_out = self.bytes_out.saturating_add(content.len() as u64);
                            self.response_text.push_str(content);
                        }
                    }
                    _ => {}
                }
                Poll::Ready(Some(Ok(event)))
            }
            Poll::Ready(Some(Err(error))) => {
                self.status = error.status;
                self.error = Some(error.clone());
                self.finish(false);
                Poll::Ready(Some(Err(error)))
            }
            Poll::Ready(None) => {
                self.finish(false);
                Poll::Ready(None)
            }
            Poll::Pending => Poll::Pending,
        }
    }
}

impl Drop for ObservedStream {
    fn drop(&mut self) {
        if !self.finished {
            self.finish(true);
        }
    }
}

/// A helper for hosts that only need to record into a tracing span.
pub fn attribute_bool(context: &CallContext, key: &str) -> Option<bool> {
    context.attributes.get(key).and_then(Value::as_bool)
}

#[cfg(test)]
mod tests {
    use async_trait::async_trait;
    use futures_util::stream;

    use super::*;
    use crate::types::{Message, ModelCard};

    struct SlowEngine {
        delay: Duration,
    }

    #[async_trait]
    impl Engine for SlowEngine {
        fn models(&self) -> Vec<ModelCard> {
            vec![ModelCard::new("slow").with_capabilities(Capabilities {
                chat: true,
                ..Capabilities::new()
            })]
        }

        async fn chat(
            &self,
            _request: ChatRequest,
            _context: CallContext,
        ) -> Result<ChatStream, ApiError> {
            tokio::time::sleep(self.delay).await;
            Ok(Box::pin(stream::iter(vec![
                Ok(ChatEvent::Start {
                    id: "chatcmpl-test".to_string(),
                    model: "slow".to_string(),
                    created: 0,
                    provider: None,
                }),
                Ok(ChatEvent::Done),
            ])))
        }
    }

    fn slow_service(delay: Duration, request_timeout: Option<Duration>) -> InferenceService {
        InferenceService::from_engine(SlowEngine { delay }).with_limits(Limits {
            request_timeout,
            ..Limits::default()
        })
    }

    fn slow_request() -> ChatRequest {
        ChatRequest {
            model: "slow".to_string(),
            messages: vec![Message::user("hi")],
            ..ChatRequest::default()
        }
    }

    #[tokio::test(start_paused = true)]
    async fn disabled_request_timeout_does_not_fall_back_to_the_default() {
        let service = slow_service(Duration::from_secs(700), None);
        let handle =
            tokio::spawn(async move { service.chat(slow_request(), CallContext::new()).await });
        tokio::task::yield_now().await;
        tokio::time::advance(Duration::from_secs(701)).await;
        let stream = handle.await.expect("task").expect("request");
        drop(stream);
    }

    #[tokio::test(start_paused = true)]
    async fn configured_request_timeout_still_fires() {
        let service = slow_service(Duration::from_secs(700), Some(Duration::from_secs(5)));
        let handle =
            tokio::spawn(async move { service.chat(slow_request(), CallContext::new()).await });
        tokio::task::yield_now().await;
        tokio::time::advance(Duration::from_secs(6)).await;
        let error = match handle.await.expect("task") {
            Ok(_) => panic!("expected a timeout"),
            Err(error) => error,
        };
        assert_eq!(error.kind, crate::error::ErrorKind::Timeout);
    }
}
