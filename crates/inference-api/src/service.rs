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
use crate::stream::{ResponseAccumulator, aggregate_chat};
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
/// validation and is about to reach the engine, then [`on_finish`](Self::on_finish)
/// on every path. A cancellation-safe guard reports a `499` finish when the
/// caller is dropped, and streams spawn the finish when they end or are
/// dropped so a slow database does not hold the response open.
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
        started: Instant,
    ) -> Result<(ChatStream, CallGuard), ApiError> {
        let model = request.model.clone();
        if let Err(error) = self.validate_chat(&request, &context) {
            self.record_error("chat", &model, &context, started, &error)
                .await;
            return Err(error);
        }
        let guard = CallGuard::new(self.observer.clone(), &context, "chat", &model, started);
        self.observe_start("chat", &model, &context).await;
        match self
            .with_timeout(self.engine.chat(request, context.clone()), &context)
            .await
        {
            Ok(stream) => Ok((stream, guard)),
            Err(error) => {
                guard.finish_error(&error).await;
                Err(error)
            }
        }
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
        match self.chat_raw(request, context.clone(), started).await {
            Ok((stream, guard)) => {
                // The observed stream owns the finish from here; without the
                // hand-off its guard would report a cancellation on drop.
                guard.disarm();
                Ok(self.observe_stream(stream, context, model, started))
            }
            // `chat_raw` already reported the failure through the observer.
            Err(error) => Err(error),
        }
    }

    /// Non-streaming chat: runs the same engine path and aggregates the stream.
    pub async fn chat_complete(
        &self,
        request: ChatRequest,
        context: CallContext,
    ) -> Result<ChatResponse, ApiError> {
        let started = Instant::now();
        let (stream, guard) = match self
            .chat_raw(request.clone(), context.clone(), started)
            .await
        {
            Ok(started_call) => started_call,
            Err(error) => return Err(error),
        };
        let first_token = Instant::now().saturating_duration_since(started);
        match aggregate_chat(stream, &request).await {
            Ok(response) => {
                guard
                    .finish(Finish {
                        usage: response.usage.clone(),
                        first_token: Some(first_token),
                        response_body: serde_json::to_value(&response).ok(),
                        ..Finish::default()
                    })
                    .await;
                Ok(response)
            }
            Err(error) => {
                guard.finish_error(&error).await;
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
        let guard = CallGuard::new(
            self.observer.clone(),
            &context,
            "embeddings",
            &model,
            started,
        );
        self.observe_start("embeddings", &model, &context).await;
        match self
            .with_timeout(self.engine.embeddings(request, context.clone()), &context)
            .await
        {
            Ok(mut response) => {
                if let Some(usage) = &mut response.usage {
                    usage.normalise();
                }
                guard
                    .finish(Finish {
                        usage: response.usage.clone(),
                        response_body: serde_json::to_value(&response).ok(),
                        ..Finish::default()
                    })
                    .await;
                Ok(response)
            }
            Err(error) => {
                guard.finish_error(&error).await;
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
        let guard = CallGuard::new(
            self.observer.clone(),
            &context,
            "decisions",
            &model,
            started,
        );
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
                guard
                    .finish(Finish {
                        usage: response.usage.clone(),
                        response_body: serde_json::to_value(&response).ok(),
                        ..Finish::default()
                    })
                    .await;
                Ok(response)
            }
            Err(error) => {
                guard.finish_error(&error).await;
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
        let accumulator = ResponseAccumulator::new(&model);
        Box::pin(ObservedStream {
            inner,
            observer: self.observer.clone(),
            context,
            model,
            started,
            first_token: None,
            status: 200,
            error: None,
            bytes_out: 0,
            accumulator,
            finished: false,
        })
    }
}

/// One finished request's non-identity fields.
///
/// The guard supplies operation, model and latency; the caller only describes
/// how the call ended.
struct Finish {
    status: u16,
    usage: Option<Usage>,
    error: Option<ApiError>,
    first_token: Option<Duration>,
    cancelled: bool,
    bytes_out: u64,
    response_body: Option<Value>,
}

impl Default for Finish {
    fn default() -> Self {
        Self {
            status: 200,
            usage: None,
            error: None,
            first_token: None,
            cancelled: false,
            bytes_out: 0,
            response_body: None,
        }
    }
}

/// A started call whose finish has not been reported yet.
///
/// Non-streaming handlers and the pre-stream phase of a chat call hold this
/// guard across their awaits. If the caller is dropped — a client disconnect,
/// an aborted request, a cancelled task — `Drop` reports a cancelled finish in
/// the background, so the observer's in-flight entry and accounting cannot
/// leak until the next restart. Streaming hands the finish to
/// [`ObservedStream`] and disarms the guard.
struct CallGuard {
    observer: Option<Arc<dyn ApiObserver>>,
    context: CallContext,
    operation: &'static str,
    model: String,
    started: Instant,
    finished: bool,
}

impl CallGuard {
    fn new(
        observer: Option<Arc<dyn ApiObserver>>,
        context: &CallContext,
        operation: &'static str,
        model: &str,
        started: Instant,
    ) -> Self {
        Self {
            observer,
            context: context.clone(),
            operation,
            model: model.to_string(),
            started,
            finished: false,
        }
    }

    /// Reports the final outcome. The guard is marked done before the observer
    /// is awaited, so cancelling the database write cannot also report a
    /// cancelled finish.
    async fn finish(mut self, finish: Finish) {
        self.finished = true;
        let Some(observer) = self.observer.take() else {
            return;
        };
        let outcome = self.outcome(finish);
        observer.on_finish(&self.context, outcome).await;
    }

    async fn finish_error(self, error: &ApiError) {
        let finish = Finish {
            status: error.status,
            error: Some(error.clone()),
            cancelled: error.kind == crate::error::ErrorKind::Cancelled,
            ..Finish::default()
        };
        self.finish(finish).await;
    }

    /// Stops tracking without reporting; another owner reports the finish.
    fn disarm(mut self) {
        self.finished = true;
    }

    fn outcome(&self, finish: Finish) -> CallOutcome {
        CallOutcome {
            operation: self.operation.to_string(),
            model: self.model.clone(),
            status: finish.status,
            usage: finish.usage,
            error: finish.error,
            latency: self.started.elapsed(),
            first_token: finish.first_token,
            cancelled: finish.cancelled,
            bytes_out: finish.bytes_out,
            response_body: finish.response_body,
        }
    }
}

impl Drop for CallGuard {
    fn drop(&mut self) {
        if self.finished {
            return;
        }
        self.finished = true;
        let Some(observer) = self.observer.take() else {
            return;
        };
        let outcome = self.outcome(Finish {
            status: 499,
            cancelled: true,
            ..Finish::default()
        });
        let context = self.context.clone();
        let Ok(handle) = tokio::runtime::Handle::try_current() else {
            return;
        };
        handle.spawn(async move {
            observer.on_finish(&context, outcome).await;
        });
    }
}

struct ObservedStream {
    inner: ChatStream,
    observer: Option<Arc<dyn ApiObserver>>,
    context: CallContext,
    model: String,
    started: Instant,
    first_token: Option<Duration>,
    status: u16,
    error: Option<ApiError>,
    bytes_out: u64,
    accumulator: ResponseAccumulator,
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
        let response = self
            .accumulator
            .is_captured()
            .then(|| std::mem::take(&mut self.accumulator).into_response());
        let usage = response
            .as_ref()
            .and_then(|response| response.usage.clone());
        let response_body = response
            .as_ref()
            .and_then(|response| serde_json::to_value(response).ok());
        let outcome = CallOutcome {
            operation: "chat".to_string(),
            model: std::mem::take(&mut self.model),
            status,
            usage,
            error: self.error.take(),
            latency: self.started.elapsed(),
            first_token: self.first_token,
            cancelled,
            bytes_out: self.bytes_out,
            response_body,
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
                self.accumulator.apply(&event);
                if let ChatEvent::Delta { delta, .. } = &event
                    && let Some(content) = &delta.content
                {
                    self.bytes_out = self.bytes_out.saturating_add(content.len() as u64);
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
    use std::sync::Arc;

    use async_trait::async_trait;
    use futures_util::{StreamExt, stream};
    use tokio::sync::mpsc::{UnboundedReceiver, UnboundedSender, unbounded_channel};

    use super::*;
    use crate::types::{ChatDelta, FunctionCallDelta, Message, ModelCard, ToolCallDelta};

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

    struct RecordingObserver {
        finished: UnboundedSender<CallOutcome>,
        started: Option<UnboundedSender<()>>,
    }

    #[async_trait]
    impl ApiObserver for RecordingObserver {
        async fn on_start(&self, _context: &CallContext, _operation: &str, _model: &str) {
            if let Some(started) = &self.started {
                let _ = started.send(());
            }
        }

        async fn on_finish(&self, _context: &CallContext, outcome: CallOutcome) {
            let _ = self.finished.send(outcome);
        }
    }

    fn recording_service(
        delay: Duration,
    ) -> (
        InferenceService,
        UnboundedReceiver<CallOutcome>,
        UnboundedReceiver<()>,
    ) {
        let (finished, outcomes) = unbounded_channel();
        let (started, starts) = unbounded_channel();
        let observer = RecordingObserver {
            finished,
            started: Some(started),
        };
        (
            slow_service(delay, None).with_observer(Arc::new(observer)),
            outcomes,
            starts,
        )
    }

    #[tokio::test]
    async fn aborting_chat_complete_reports_a_cancelled_finish() {
        let (service, mut outcomes, mut starts) = recording_service(Duration::from_secs(30));
        let handle = tokio::spawn(async move {
            service
                .chat_complete(slow_request(), CallContext::new())
                .await
        });
        starts.recv().await.expect("request should start");
        handle.abort();
        let _ = handle.await;
        let outcome = tokio::time::timeout(Duration::from_secs(1), outcomes.recv())
            .await
            .expect("finish should be reported")
            .expect("outcome");
        assert_eq!(outcome.status, 499);
        assert!(outcome.cancelled);
        assert!(outcomes.try_recv().is_err());
    }

    #[tokio::test]
    async fn completed_chat_reports_one_success() {
        let (service, mut outcomes, _starts) = recording_service(Duration::ZERO);
        let response = service
            .chat_complete(slow_request(), CallContext::new())
            .await
            .expect("request");
        assert_eq!(response.model, "slow");
        let outcome = outcomes.recv().await.expect("outcome");
        assert_eq!(outcome.status, 200);
        assert!(!outcome.cancelled);
        assert!(outcomes.try_recv().is_err());
    }

    #[tokio::test]
    async fn dropping_a_chat_stream_reports_one_cancelled_finish() {
        let (service, mut outcomes, _starts) = recording_service(Duration::ZERO);
        let stream = service
            .chat(slow_request(), CallContext::new())
            .await
            .expect("stream");
        drop(stream);
        let outcome = tokio::time::timeout(Duration::from_secs(1), outcomes.recv())
            .await
            .expect("finish should be reported")
            .expect("outcome");
        assert_eq!(outcome.status, 499);
        assert!(outcome.cancelled);
        assert!(outcomes.try_recv().is_err());
    }

    #[tokio::test]
    async fn validation_failures_are_recorded_once() {
        let (service, mut outcomes, _starts) = recording_service(Duration::ZERO);
        let mut request = slow_request();
        request.model = "missing".to_string();
        assert!(
            service
                .chat_complete(request, CallContext::new())
                .await
                .is_err()
        );
        let outcome = outcomes.recv().await.expect("outcome");
        assert_eq!(outcome.status, 404);
        assert!(outcomes.try_recv().is_err());
    }

    struct RichStreamEngine;

    #[async_trait]
    impl Engine for RichStreamEngine {
        fn models(&self) -> Vec<ModelCard> {
            vec![ModelCard::new("rich").with_capabilities(Capabilities {
                chat: true,
                streaming: true,
                reasoning: true,
                ..Capabilities::new()
            })]
        }

        fn capabilities(&self, model: &str) -> Option<Capabilities> {
            (model == "rich").then(|| Capabilities {
                chat: true,
                streaming: true,
                reasoning: true,
                ..Capabilities::new()
            })
        }

        async fn chat(
            &self,
            _request: ChatRequest,
            _context: CallContext,
        ) -> Result<ChatStream, ApiError> {
            Ok(Box::pin(stream::iter(vec![
                Ok(ChatEvent::Start {
                    id: "chatcmpl-rich".to_string(),
                    model: "rich".to_string(),
                    created: 1,
                    provider: Some("test".to_string()),
                }),
                Ok(ChatEvent::Delta {
                    index: 0,
                    delta: ChatDelta {
                        reasoning: Some("plan".to_string()),
                        ..ChatDelta::default()
                    },
                }),
                Ok(ChatEvent::Delta {
                    index: 0,
                    delta: ChatDelta {
                        tool_calls: Some(vec![ToolCallDelta {
                            index: 0,
                            id: Some("call_1".to_string()),
                            kind: Some("function".to_string()),
                            function: Some(FunctionCallDelta {
                                name: Some("weather".to_string()),
                                arguments: Some("{\"city\":\"Paris\"}".to_string()),
                                ..FunctionCallDelta::default()
                            }),
                            ..ToolCallDelta::default()
                        }]),
                        ..ChatDelta::default()
                    },
                }),
                Ok(ChatEvent::Delta {
                    index: 0,
                    delta: ChatDelta {
                        content: Some("answer".to_string()),
                        ..ChatDelta::default()
                    },
                }),
                Ok(ChatEvent::Usage(Usage::new(4, 2))),
                Ok(ChatEvent::Finish {
                    index: 0,
                    reason: crate::types::FinishReason::ToolCalls,
                }),
                Ok(ChatEvent::Done),
            ])))
        }
    }

    #[tokio::test]
    async fn observed_stream_captures_content_reasoning_and_tool_calls() {
        let (finished, mut outcomes) = unbounded_channel();
        let observer = RecordingObserver {
            finished,
            started: None,
        };
        let service =
            InferenceService::from_engine(RichStreamEngine).with_observer(Arc::new(observer));
        let request = ChatRequest {
            model: "rich".to_string(),
            messages: vec![Message::user("hi")],
            stream: Some(true),
            ..ChatRequest::default()
        };
        let mut stream = service
            .chat(request, CallContext::new())
            .await
            .expect("stream");
        while let Some(event) = stream.next().await {
            event.expect("event");
        }
        let outcome = tokio::time::timeout(Duration::from_secs(1), outcomes.recv())
            .await
            .expect("finish should be reported")
            .expect("outcome");
        assert_eq!(outcome.status, 200);
        assert_eq!(
            outcome.usage.as_ref().map(|usage| usage.total_tokens),
            Some(6)
        );
        let body = outcome.response_body.expect("response body");
        assert_eq!(body["choices"][0]["message"]["content"], "answer");
        assert_eq!(body["choices"][0]["message"]["reasoning"], "plan");
        assert_eq!(
            body["choices"][0]["message"]["tool_calls"][0]["function"]["name"],
            "weather"
        );
        assert_eq!(body["choices"][0]["finish_reason"], "tool_calls");
        assert_eq!(body["usage"]["total_tokens"], 6);
    }

    #[tokio::test]
    async fn observed_stream_captures_a_reasoning_only_body() {
        struct ReasoningOnlyEngine;

        #[async_trait]
        impl Engine for ReasoningOnlyEngine {
            fn models(&self) -> Vec<ModelCard> {
                vec![ModelCard::new("rich").with_capabilities(Capabilities {
                    chat: true,
                    streaming: true,
                    reasoning: true,
                    ..Capabilities::new()
                })]
            }

            fn capabilities(&self, model: &str) -> Option<Capabilities> {
                (model == "rich").then(|| Capabilities {
                    chat: true,
                    streaming: true,
                    reasoning: true,
                    ..Capabilities::new()
                })
            }

            async fn chat(
                &self,
                _request: ChatRequest,
                _context: CallContext,
            ) -> Result<ChatStream, ApiError> {
                Ok(Box::pin(stream::iter(vec![
                    Ok(ChatEvent::Delta {
                        index: 0,
                        delta: ChatDelta {
                            reasoning: Some("only reasoning".to_string()),
                            ..ChatDelta::default()
                        },
                    }),
                    Ok(ChatEvent::Done),
                ])))
            }
        }

        let (finished, mut outcomes) = unbounded_channel();
        let observer = RecordingObserver {
            finished,
            started: None,
        };
        let service =
            InferenceService::from_engine(ReasoningOnlyEngine).with_observer(Arc::new(observer));
        let request = ChatRequest {
            model: "rich".to_string(),
            messages: vec![Message::user("hi")],
            ..ChatRequest::default()
        };
        let mut stream = service
            .chat(request, CallContext::new())
            .await
            .expect("stream");
        while let Some(event) = stream.next().await {
            event.expect("event");
        }
        let outcome = tokio::time::timeout(Duration::from_secs(1), outcomes.recv())
            .await
            .expect("finish should be reported")
            .expect("outcome");
        let body = outcome.response_body.expect("reasoning-only body");
        assert_eq!(body["choices"][0]["message"]["reasoning"], "only reasoning");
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
