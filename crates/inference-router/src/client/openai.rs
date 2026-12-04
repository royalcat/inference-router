//! OpenAI-compatible upstream client (OpenAI, OpenRouter, llama.cpp, vLLM,
//! Ollama's `/v1`, rocket-inference).

use std::collections::VecDeque;
use std::pin::Pin;
use std::task::{Context, Poll};
use std::time::Duration;

use async_trait::async_trait;
use bytes::Bytes;
use futures_util::Stream;
use inference_api::engine::{CallContext, ChatStream};
use inference_api::error::{ApiError, UpstreamError};
use inference_api::types::{
    ChatDelta, ChatEvent, ChatRequest, DecisionRequest, DecisionResponse, EmbeddingRequest,
    EmbeddingResponse, FinishReason, StreamOptions, Usage,
};
use reqwest::header::{HeaderMap, HeaderName, HeaderValue};
use serde::Deserialize;
use serde_json::Value;

use crate::catalog::{ProviderConfig, ProviderKind};
use crate::client::ProviderClient;

pub struct OpenAiCompatibleClient {
    base_url: String,
    api_key: String,
    headers: HeaderMap,
    http: reqwest::Client,
    include_usage: bool,
}

impl OpenAiCompatibleClient {
    pub fn new(config: &ProviderConfig) -> Result<Self, ApiError> {
        let mut headers = HeaderMap::new();
        for (name, value) in &config.headers {
            let name = HeaderName::from_bytes(name.as_bytes()).map_err(|error| {
                ApiError::internal(format!("invalid provider header name: {error}"))
            })?;
            let value = HeaderValue::from_str(value).map_err(|error| {
                ApiError::internal(format!("invalid provider header value: {error}"))
            })?;
            headers.insert(name, value);
        }
        let timeout = Duration::from_millis(config.timeout_ms.unwrap_or(600_000));
        let http = reqwest::Client::builder()
            .timeout(timeout)
            .build()
            .map_err(|error| {
                ApiError::internal(format!("could not build upstream client: {error}"))
            })?;
        Ok(Self {
            base_url: config.base_url.trim_end_matches('/').to_string(),
            api_key: config.api_key.clone(),
            headers,
            http,
            include_usage: true,
        })
    }

    pub fn without_usage(mut self) -> Self {
        self.include_usage = false;
        self
    }

    fn url(&self, path: &str) -> String {
        format!("{}/{path}", self.base_url.trim_end_matches('/'))
    }

    fn request(&self, url: &str) -> reqwest::RequestBuilder {
        let mut request = self.http.post(url).headers(self.headers.clone());
        if !self.api_key.is_empty() {
            request = request.bearer_auth(&self.api_key);
        }
        request
    }

    async fn error_from_response(&self, response: reqwest::Response) -> ApiError {
        let status = response.status();
        let text = response.text().await.unwrap_or_default();
        let parsed: Option<Value> = serde_json::from_str(&text).ok();
        let message = parsed
            .as_ref()
            .and_then(|value| {
                value
                    .get("error")
                    .and_then(|error| error.get("message"))
                    .and_then(Value::as_str)
                    .or_else(|| value.get("detail").and_then(Value::as_str))
                    .or_else(|| value.get("message").and_then(Value::as_str))
            })
            .map(str::to_string)
            .unwrap_or_else(|| {
                if text.is_empty() {
                    format!("upstream returned {status}")
                } else {
                    text.chars().take(500).collect()
                }
            });
        let kind = match status.as_u16() {
            401 => inference_api::ErrorKind::Authentication,
            403 => inference_api::ErrorKind::PermissionDenied,
            404 => inference_api::ErrorKind::NotFound,
            408 => inference_api::ErrorKind::Timeout,
            429 => inference_api::ErrorKind::RateLimit,
            500..=599 => inference_api::ErrorKind::Upstream,
            _ => inference_api::ErrorKind::InvalidRequest,
        };
        ApiError::new(kind, message)
            .with_status(status.as_u16())
            .with_upstream(UpstreamError {
                message: text.chars().take(500).collect(),
                provider: None,
                status: Some(status.as_u16()),
                code: parsed
                    .as_ref()
                    .and_then(|value| value.get("error").and_then(|error| error.get("code")))
                    .and_then(Value::as_str)
                    .map(str::to_string),
            })
    }
}

#[async_trait]
impl ProviderClient for OpenAiCompatibleClient {
    fn kind(&self) -> ProviderKind {
        ProviderKind::OpenAi
    }

    async fn chat(
        &self,
        upstream_model: &str,
        request: ChatRequest,
        _context: CallContext,
    ) -> Result<ChatStream, ApiError> {
        let mut body = request;
        body.model = upstream_model.to_string();
        body.stream = Some(true);
        if self.include_usage {
            body.stream_options = Some(StreamOptions {
                include_usage: Some(true),
                ..StreamOptions::default()
            });
        }
        let url = self.url("chat/completions");
        let response = self
            .request(&url)
            .json(&body)
            .send()
            .await
            .map_err(|error| ApiError::upstream(format!("upstream request failed: {error}")))?;
        if !response.status().is_success() {
            return Err(self.error_from_response(response).await);
        }
        Ok(Box::pin(OpenAiSseStream::new(response)))
    }

    async fn embeddings(
        &self,
        upstream_model: &str,
        mut request: EmbeddingRequest,
        _context: CallContext,
    ) -> Result<EmbeddingResponse, ApiError> {
        request.model = upstream_model.to_string();
        let url = self.url("embeddings");
        let response = self
            .request(&url)
            .json(&request)
            .send()
            .await
            .map_err(|error| ApiError::upstream(format!("upstream request failed: {error}")))?;
        if !response.status().is_success() {
            return Err(self.error_from_response(response).await);
        }
        let mut response: EmbeddingResponse = response
            .json()
            .await
            .map_err(|error| ApiError::upstream(format!("invalid embeddings response: {error}")))?;
        if let Some(usage) = &mut response.usage {
            usage.normalise();
        }
        Ok(response)
    }

    async fn decide(
        &self,
        _upstream_model: &str,
        request: DecisionRequest,
        _context: CallContext,
    ) -> Result<DecisionResponse, ApiError> {
        let url = self.url("systemone");
        let response = self
            .request(&url)
            .json(&request)
            .send()
            .await
            .map_err(|error| ApiError::upstream(format!("upstream request failed: {error}")))?;
        if !response.status().is_success() {
            return Err(self.error_from_response(response).await);
        }
        let mut response: DecisionResponse = response
            .json()
            .await
            .map_err(|error| ApiError::upstream(format!("invalid systemone response: {error}")))?;
        if let Some(usage) = &mut response.usage {
            usage.normalise();
        }
        Ok(response)
    }
}

#[derive(Debug, Deserialize)]
struct OpenAiChunk {
    #[serde(default)]
    id: String,
    #[serde(default)]
    model: String,
    #[serde(default)]
    created: i64,
    #[serde(default)]
    choices: Vec<OpenAiChunkChoice>,
    #[serde(default)]
    usage: Option<Usage>,
    #[serde(default)]
    provider: Option<String>,
}

#[derive(Debug, Deserialize)]
struct OpenAiChunkChoice {
    #[serde(default)]
    index: u32,
    #[serde(default)]
    delta: ChatDelta,
    #[serde(default)]
    finish_reason: Option<FinishReason>,
}

type ByteStream = Pin<Box<dyn Stream<Item = Result<Bytes, reqwest::Error>> + Send>>;

struct OpenAiSseStream {
    inner: ByteStream,
    buffer: String,
    pending: VecDeque<ChatEvent>,
    started: bool,
    done: bool,
    id: String,
    model: String,
    created: i64,
}

impl OpenAiSseStream {
    fn new(response: reqwest::Response) -> Self {
        Self {
            inner: Box::pin(response.bytes_stream()),
            buffer: String::new(),
            pending: VecDeque::new(),
            started: false,
            done: false,
            id: String::new(),
            model: String::new(),
            created: 0,
        }
    }

    fn parse_line(&mut self, line: &str) {
        let line = line.trim_end_matches('\r');
        let Some(data) = line.strip_prefix("data:") else {
            return;
        };
        let data = data.trim();
        if data.is_empty() {
            return;
        }
        if data == "[DONE]" {
            self.done = true;
            self.pending.push_back(ChatEvent::Done);
            return;
        }
        let Ok(chunk) = serde_json::from_str::<OpenAiChunk>(data) else {
            return;
        };
        if !self.started {
            self.started = true;
            self.id = chunk.id.clone();
            self.model = chunk.model.clone();
            self.created = chunk.created;
            self.pending.push_back(ChatEvent::Start {
                id: chunk.id.clone(),
                model: chunk.model.clone(),
                created: chunk.created,
                provider: chunk.provider.clone(),
            });
        }
        for choice in &chunk.choices {
            if choice.delta.content.is_some()
                || choice.delta.reasoning.is_some()
                || choice.delta.refusal.is_some()
                || choice.delta.tool_calls.is_some()
                || choice.delta.role.is_some()
            {
                self.pending.push_back(ChatEvent::Delta {
                    index: choice.index,
                    delta: choice.delta.clone(),
                });
            }
            if let Some(reason) = choice.finish_reason {
                self.pending.push_back(ChatEvent::Finish {
                    index: choice.index,
                    reason,
                });
            }
        }
        if let Some(usage) = chunk.usage {
            self.pending.push_back(ChatEvent::Usage(usage));
        }
    }

    fn drain_lines(&mut self) {
        while let Some(position) = self.buffer.find('\n') {
            let line = self.buffer[..position].to_string();
            self.buffer.drain(..=position);
            self.parse_line(&line);
        }
    }
}

impl Stream for OpenAiSseStream {
    type Item = Result<ChatEvent, ApiError>;

    fn poll_next(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Option<Self::Item>> {
        loop {
            if let Some(event) = self.pending.pop_front() {
                return Poll::Ready(Some(Ok(event)));
            }
            if self.done {
                return Poll::Ready(None);
            }
            match self.inner.as_mut().poll_next(cx) {
                Poll::Ready(Some(Ok(bytes))) => {
                    self.buffer.push_str(&String::from_utf8_lossy(&bytes));
                    self.drain_lines();
                }
                Poll::Ready(Some(Err(error))) => {
                    self.done = true;
                    return Poll::Ready(Some(Err(ApiError::upstream(format!(
                        "upstream stream failed: {error}"
                    )))));
                }
                Poll::Ready(None) => {
                    if !self.buffer.is_empty() {
                        let line = std::mem::take(&mut self.buffer);
                        self.parse_line(&line);
                    }
                    self.done = true;
                    if self.pending.is_empty() {
                        self.pending.push_back(ChatEvent::Done);
                    }
                }
                Poll::Pending => return Poll::Pending,
            }
        }
    }
}
