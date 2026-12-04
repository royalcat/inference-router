//! Axum routes for the canonical inference API.
//!
//! The router is deliberately transport-only: it authenticates, decodes the
//! wire request, calls [`InferenceService`], and encodes the response. No
//! database, user management or provider logic lives here.

use std::collections::VecDeque;
use std::convert::Infallible;
use std::sync::Arc;
use std::time::Duration;

use async_trait::async_trait;
use axum::body::Bytes;
use axum::extract::{DefaultBodyLimit, Extension, Multipart, Path, State};
use axum::http::{HeaderMap, HeaderValue, StatusCode};
use axum::middleware::{self, Next};
use axum::response::sse::{Event, KeepAlive, Sse};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use axum::{Json, Router};
use futures_util::{StreamExt, stream};
use serde_json::{Value, json};

use inference_api::batch::{BatchService, DisabledBatches};
use inference_api::dialect::{anthropic, openai, systemone};
use inference_api::engine::{CallContext, Principal};
use inference_api::error::{ApiError, ErrorKind};
use inference_api::service::InferenceService;
use inference_api::types::{
    ChatEvent, ChatRequest, ChatResponse, DecisionRequest, EmbeddingRequest,
};

/// Turns request headers into a [`CallContext`]. The server implements this
/// with its Postgres token store; standalone hosts can use [`AnonymousAuth`] or
/// [`StaticTokenAuth`].
#[async_trait]
pub trait Authenticator: Send + Sync {
    async fn authenticate(&self, headers: &HeaderMap) -> Result<CallContext, ApiError>;
}

/// No authentication. Intended for local inference servers and tests.
#[derive(Clone, Default)]
pub struct AnonymousAuth;

#[async_trait]
impl Authenticator for AnonymousAuth {
    async fn authenticate(&self, _headers: &HeaderMap) -> Result<CallContext, ApiError> {
        Ok(CallContext::new())
    }
}

/// A single static bearer token, accepted through either `Authorization:
/// Bearer` or Anthropic's `x-api-key`.
#[derive(Clone)]
pub struct StaticTokenAuth {
    token: String,
    principal: Principal,
}

impl StaticTokenAuth {
    pub fn new(token: impl Into<String>, principal: Principal) -> Self {
        Self {
            token: token.into(),
            principal,
        }
    }

    pub fn new_token(token: impl Into<String>) -> Self {
        let token = token.into();
        let principal = Principal {
            subject: "static".to_string(),
            scopes: vec!["*".to_string()],
            ..Principal::default()
        };
        Self::new(token, principal)
    }
}

#[async_trait]
impl Authenticator for StaticTokenAuth {
    async fn authenticate(&self, headers: &HeaderMap) -> Result<CallContext, ApiError> {
        let bearer = headers
            .get(axum::http::header::AUTHORIZATION)
            .and_then(|value| value.to_str().ok())
            .and_then(|value| value.strip_prefix("Bearer "))
            .map(str::trim);
        let api_key = headers
            .get("x-api-key")
            .and_then(|value| value.to_str().ok())
            .map(str::trim);
        let presented = bearer.or(api_key).unwrap_or_default();
        if presented == self.token {
            Ok(CallContext::new().with_principal(self.principal.clone()))
        } else {
            Err(ApiError::authentication("invalid API token"))
        }
    }
}

/// Shared state for the axum router.
#[derive(Clone)]
pub struct ApiState {
    service: InferenceService,
    authenticator: Arc<dyn Authenticator>,
    batches: Arc<dyn BatchService>,
}

impl ApiState {
    pub fn new(service: InferenceService) -> Self {
        Self {
            service,
            authenticator: Arc::new(AnonymousAuth),
            batches: Arc::new(DisabledBatches),
        }
    }

    pub fn with_authenticator(mut self, authenticator: Arc<dyn Authenticator>) -> Self {
        self.authenticator = authenticator;
        self
    }

    pub fn with_batches(mut self, batches: Arc<dyn BatchService>) -> Self {
        self.batches = batches;
        self
    }

    pub fn service(&self) -> &InferenceService {
        &self.service
    }
}

/// Build the axum router. Mount it at the root of the host application (or
/// behind a prefix-preserving adapter).
pub fn router(state: ApiState) -> Router {
    let body_limit = state.service.limits().max_body_bytes;
    Router::new()
        .route("/health", get(health))
        .route("/v1/models", get(list_models))
        .route("/api/v1/models", get(list_models_openrouter))
        .route("/v1/chat/completions", post(chat_completions))
        .route("/api/v1/chat/completions", post(chat_completions))
        .route("/v1/messages", post(messages))
        .route("/v1/embeddings", post(embeddings))
        .route("/api/v1/embeddings", post(embeddings))
        .route("/v1/systemone", post(decisions))
        .route("/api/v1/systemone", post(decisions))
        .route("/v1/files", post(create_file))
        .route("/v1/files/{id}", get(get_file))
        .route("/v1/files/{id}/content", get(get_file_content))
        .route("/v1/batches", post(create_batch).get(list_batches))
        .route("/v1/batches/{id}", get(get_batch))
        .route("/v1/batches/{id}/cancel", post(cancel_batch))
        .layer(DefaultBodyLimit::max(body_limit))
        .layer(middleware::from_fn_with_state(state.clone(), authenticate))
        .with_state(state)
}

async fn authenticate(
    State(state): State<ApiState>,
    headers: HeaderMap,
    request: axum::http::Request<axum::body::Body>,
    next: Next,
) -> Response {
    let path = request.uri().path().to_string();
    match state.authenticator.authenticate(&headers).await {
        Ok(mut context) => {
            context.request_id = headers
                .get("x-request-id")
                .and_then(|value| value.to_str().ok())
                .map(str::to_string)
                .unwrap_or(context.request_id);
            let mut request = request;
            request.extensions_mut().insert(context);
            next.run(request).await
        }
        Err(error) => with_request_id(error_response(&path, &error), &error),
    }
}

fn with_request_id(mut response: Response, _error: &ApiError) -> Response {
    response
        .headers_mut()
        .insert("x-request-id", HeaderValue::from_static("req-error"));
    response
}

async fn health() -> Json<Value> {
    Json(json!({"status": "ok"}))
}

async fn list_models(
    State(state): State<ApiState>,
    Extension(context): Extension<CallContext>,
) -> Response {
    let models = state.service.models_for(&context);
    (StatusCode::OK, Json(openai::model_list(&models))).into_response()
}

async fn list_models_openrouter(
    State(state): State<ApiState>,
    Extension(context): Extension<CallContext>,
) -> Response {
    let models = state.service.models_for(&context);
    (StatusCode::OK, Json(openai::openrouter_model_list(&models))).into_response()
}

async fn chat_completions(
    State(state): State<ApiState>,
    Extension(context): Extension<CallContext>,
    body: Bytes,
) -> Response {
    let request: ChatRequest = match serde_json::from_slice(&body) {
        Ok(request) => request,
        Err(error) => {
            return error_response(
                "/v1/chat/completions",
                &ApiError::invalid_request(format!("invalid JSON body: {error}")),
            );
        }
    };

    let mut context = context;
    context.attributes.insert(
        "request_body".to_string(),
        serde_json::to_value(&request).unwrap_or_default(),
    );
    if request.is_streaming() {
        stream_chat(state, context, request).await
    } else {
        match state.service.chat_complete(request, context).await {
            Ok(response) => (StatusCode::OK, Json(response)).into_response(),
            Err(error) => error_response("/v1/chat/completions", &error),
        }
    }
}

async fn stream_chat(state: ApiState, context: CallContext, request: ChatRequest) -> Response {
    let stream = match state.service.chat(request.clone(), context).await {
        Ok(stream) => stream,
        Err(error) => return error_response("/v1/chat/completions", &error),
    };
    let response = ChatResponse::empty(&request.model);
    let state = (stream, response, request);
    let events = stream::unfold(state, |(mut stream, mut response, request)| async move {
        loop {
            let event = stream.next().await?;
            match event {
                Ok(ChatEvent::Start {
                    ref id,
                    ref model,
                    created,
                    ref provider,
                }) => {
                    response.id = id.clone();
                    response.model = model.clone();
                    response.created = created;
                    response.provider = provider.clone();
                }
                Ok(ChatEvent::Done) => return None,
                Ok(event) => {
                    if let Some(chunk) = openai::chat_chunk(&request, &response, &event) {
                        let data = chunk.to_string();
                        return Some((
                            Ok::<_, Infallible>(Event::default().data(data)),
                            (stream, response, request),
                        ));
                    }
                    continue;
                }
                Err(error) => {
                    let data = json!({"error": error_json(&error)}).to_string();
                    return Some((Ok(Event::default().data(data)), (stream, response, request)));
                }
            }
        }
    });
    let events = events.chain(stream::once(async {
        Ok::<_, Infallible>(Event::default().data("[DONE]"))
    }));
    let sse = Sse::new(events).keep_alive(
        KeepAlive::new()
            .interval(Duration::from_secs(15))
            .text("keep-alive"),
    );
    sse.into_response()
}

async fn messages(
    State(state): State<ApiState>,
    Extension(context): Extension<CallContext>,
    body: Bytes,
) -> Response {
    let request = match anthropic::decode_request(&body) {
        Ok(request) => request,
        Err(error) => return anthropic_error_response(&error),
    };

    let mut context = context;
    context.attributes.insert(
        "request_body".to_string(),
        serde_json::to_value(&request).unwrap_or_default(),
    );
    if request.is_streaming() {
        stream_messages(state, context, request).await
    } else {
        match state.service.chat_complete(request, context).await {
            Ok(response) => {
                (StatusCode::OK, Json(anthropic::response_json(&response))).into_response()
            }
            Err(error) => anthropic_error_response(&error),
        }
    }
}

async fn stream_messages(state: ApiState, context: CallContext, request: ChatRequest) -> Response {
    let stream = match state.service.chat(request.clone(), context).await {
        Ok(stream) => stream,
        Err(error) => return anthropic_error_response(&error),
    };
    let encoder = anthropic::StreamEncoder::new(request.model);
    let state = (
        stream,
        encoder,
        VecDeque::<anthropic::SseEvent>::new(),
        false,
    );
    let events = stream::unfold(
        state,
        |(mut stream, mut encoder, mut queue, mut ended)| async move {
            loop {
                if let Some(event) = queue.pop_front() {
                    let sse = Event::default()
                        .event(event.name)
                        .data(event.data.to_string());
                    return Some((Ok::<_, Infallible>(sse), (stream, encoder, queue, ended)));
                }
                if ended {
                    return None;
                }
                match stream.next().await {
                    Some(Ok(ChatEvent::Done)) => {
                        queue.extend(encoder.finish());
                        ended = true;
                    }
                    Some(Ok(event)) => {
                        queue.extend(encoder.encode(&event));
                    }
                    Some(Err(error)) => {
                        let sse = Event::default()
                            .event("error")
                            .data(anthropic::error_json(&error).to_string());
                        ended = true;
                        return Some((Ok::<_, Infallible>(sse), (stream, encoder, queue, ended)));
                    }
                    None => {
                        queue.extend(encoder.finish());
                        ended = true;
                    }
                }
            }
        },
    );
    let sse = Sse::new(events).keep_alive(
        KeepAlive::new()
            .interval(Duration::from_secs(15))
            .text("keep-alive"),
    );
    sse.into_response()
}

async fn embeddings(
    State(state): State<ApiState>,
    Extension(context): Extension<CallContext>,
    body: Bytes,
) -> Response {
    let request: EmbeddingRequest = match serde_json::from_slice(&body) {
        Ok(request) => request,
        Err(error) => {
            return error_response(
                "/v1/embeddings",
                &ApiError::invalid_request(format!("invalid JSON body: {error}")),
            );
        }
    };
    let mut context = context;
    context.attributes.insert(
        "request_body".to_string(),
        serde_json::to_value(&request).unwrap_or_default(),
    );
    match state.service.embeddings(request, context).await {
        Ok(response) => (StatusCode::OK, Json(response)).into_response(),
        Err(error) => error_response("/v1/embeddings", &error),
    }
}

async fn decisions(
    State(state): State<ApiState>,
    Extension(context): Extension<CallContext>,
    body: Bytes,
) -> Response {
    let request: DecisionRequest = match serde_json::from_slice(&body) {
        Ok(request) => request,
        Err(error) => {
            return systemone_error(
                StatusCode::UNPROCESSABLE_ENTITY,
                json!(format!("could not read the body as JSON ({error})")),
            );
        }
    };
    let mut context = context;
    context.attributes.insert(
        "request_body".to_string(),
        serde_json::to_value(&request).unwrap_or_default(),
    );
    match state.service.decide(request, context).await {
        Ok(response) => (StatusCode::OK, Json(systemone::response_json(&response))).into_response(),
        Err(error) => systemone_error(
            StatusCode::from_u16(error.status).unwrap_or(StatusCode::INTERNAL_SERVER_ERROR),
            json!(error.message),
        ),
    }
}

async fn create_file(
    State(state): State<ApiState>,
    Extension(context): Extension<CallContext>,
    mut multipart: Multipart,
) -> Response {
    let mut filename = "batch.jsonl".to_string();
    let mut purpose = "batch".to_string();
    let mut content: Option<Bytes> = None;
    loop {
        match multipart.next_field().await {
            Ok(Some(field)) => {
                let name = field.name().unwrap_or_default().to_string();
                match name.as_str() {
                    "file" => {
                        if let Some(value) = field.file_name() {
                            filename = value.to_string();
                        }
                        match field.bytes().await {
                            Ok(bytes) => content = Some(bytes),
                            Err(error) => {
                                return error_response(
                                    "/v1/files",
                                    &ApiError::invalid_request(format!(
                                        "could not read file field: {error}"
                                    )),
                                );
                            }
                        }
                    }
                    "purpose" => {
                        if let Ok(value) = field.text().await {
                            purpose = value;
                        }
                    }
                    _ => {}
                }
            }
            Ok(None) => break,
            Err(error) => {
                return error_response(
                    "/v1/files",
                    &ApiError::invalid_request(format!("invalid multipart body: {error}")),
                );
            }
        }
    }
    let Some(content) = content else {
        return error_response(
            "/v1/files",
            &ApiError::invalid_request("multipart body needs a file field"),
        );
    };
    match state
        .batches
        .create_file(&context, filename, purpose, content)
        .await
    {
        Ok(file) => (StatusCode::OK, Json(file)).into_response(),
        Err(error) => error_response("/v1/files", &error),
    }
}

async fn get_file(
    State(state): State<ApiState>,
    Extension(context): Extension<CallContext>,
    Path(id): Path<String>,
) -> Response {
    match state.batches.get_file(&context, &id).await {
        Ok(file) => (StatusCode::OK, Json(file)).into_response(),
        Err(error) => error_response("/v1/files", &error),
    }
}

async fn get_file_content(
    State(state): State<ApiState>,
    Extension(context): Extension<CallContext>,
    Path(id): Path<String>,
) -> Response {
    match state.batches.file_content(&context, &id).await {
        Ok(content) => (
            StatusCode::OK,
            [(axum::http::header::CONTENT_TYPE, "application/jsonl")],
            content,
        )
            .into_response(),
        Err(error) => error_response("/v1/files", &error),
    }
}

async fn create_batch(
    State(state): State<ApiState>,
    Extension(context): Extension<CallContext>,
    body: Bytes,
) -> Response {
    let request: inference_api::batch::CreateBatchRequest = match serde_json::from_slice(&body) {
        Ok(request) => request,
        Err(error) => {
            return error_response(
                "/v1/batches",
                &ApiError::invalid_request(format!("invalid JSON body: {error}")),
            );
        }
    };
    match state.batches.create_batch(&context, request).await {
        Ok(batch) => (StatusCode::OK, Json(batch)).into_response(),
        Err(error) => error_response("/v1/batches", &error),
    }
}

async fn get_batch(
    State(state): State<ApiState>,
    Extension(context): Extension<CallContext>,
    Path(id): Path<String>,
) -> Response {
    match state.batches.get_batch(&context, &id).await {
        Ok(batch) => (StatusCode::OK, Json(batch)).into_response(),
        Err(error) => error_response("/v1/batches", &error),
    }
}

async fn list_batches(
    State(state): State<ApiState>,
    Extension(context): Extension<CallContext>,
) -> Response {
    match state.batches.list_batches(&context).await {
        Ok(batches) => (
            StatusCode::OK,
            Json(json!({"object": "list", "data": batches})),
        )
            .into_response(),
        Err(error) => error_response("/v1/batches", &error),
    }
}

async fn cancel_batch(
    State(state): State<ApiState>,
    Extension(context): Extension<CallContext>,
    Path(id): Path<String>,
) -> Response {
    match state.batches.cancel_batch(&context, &id).await {
        Ok(batch) => (StatusCode::OK, Json(batch)).into_response(),
        Err(error) => error_response("/v1/batches", &error),
    }
}

fn error_response(path: &str, error: &ApiError) -> Response {
    if path.ends_with("/systemone") {
        return systemone_error(
            StatusCode::from_u16(error.status).unwrap_or(StatusCode::INTERNAL_SERVER_ERROR),
            json!(error.message),
        );
    }
    if path.ends_with("/v1/messages") {
        return anthropic_error_response(error);
    }
    let status = StatusCode::from_u16(error.status).unwrap_or(StatusCode::INTERNAL_SERVER_ERROR);
    let mut response = (status, Json(json!({"error": error_json(error)}))).into_response();
    if let Some(seconds) = error.retry_after_s
        && let Ok(value) = HeaderValue::from_str(&seconds.to_string())
    {
        response.headers_mut().insert("retry-after", value);
    }
    response
}

fn anthropic_error_response(error: &ApiError) -> Response {
    let status = StatusCode::from_u16(error.status).unwrap_or(StatusCode::INTERNAL_SERVER_ERROR);
    let mut response = (status, Json(anthropic::error_json(error))).into_response();
    if let Some(seconds) = error.retry_after_s
        && let Ok(value) = HeaderValue::from_str(&seconds.to_string())
    {
        response.headers_mut().insert("retry-after", value);
    }
    response
}

fn error_json(error: &ApiError) -> Value {
    json!({
        "message": error.message,
        "type": error_type(error.kind),
        "param": error.param,
        "code": error.code,
    })
}

fn error_type(kind: ErrorKind) -> &'static str {
    match kind {
        ErrorKind::InvalidRequest => "invalid_request_error",
        ErrorKind::Authentication => "authentication_error",
        ErrorKind::PermissionDenied => "permission_error",
        ErrorKind::NotFound => "not_found_error",
        ErrorKind::RateLimit => "rate_limit_error",
        ErrorKind::Timeout => "timeout_error",
        ErrorKind::Upstream => "upstream_error",
        ErrorKind::Overloaded => "overloaded_error",
        ErrorKind::Unsupported => "unsupported_error",
        ErrorKind::Cancelled => "cancelled",
        ErrorKind::Internal => "server_error",
    }
}

fn systemone_error(status: StatusCode, detail: Value) -> Response {
    (status, Json(json!({"detail": detail}))).into_response()
}
