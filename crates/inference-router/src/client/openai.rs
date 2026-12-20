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
use reqwest::header::{CONTENT_DISPOSITION, HeaderMap, HeaderName, HeaderValue};
use serde::Deserialize;
use serde_json::Value;

use crate::catalog::{ProviderConfig, ProviderKind};
use crate::client::ProviderClient;
use crate::client::idle::IdleTimeout;
use crate::client::media::{
    MediaFetchOptions, MediaInliner, ProviderFile, ProviderFiles, filename_from_disposition,
    read_body_limited, validate_file_id,
};

pub struct OpenAiCompatibleClient {
    base_url: String,
    api_key: String,
    headers: HeaderMap,
    http: reqwest::Client,
    include_usage: bool,
    stream_idle: Option<Duration>,
    media: Option<MediaInliner>,
}

impl OpenAiCompatibleClient {
    pub fn new(config: &ProviderConfig) -> Result<Self, ApiError> {
        Self::with_media(config, MediaFetchOptions::default())
    }

    pub fn with_media(
        config: &ProviderConfig,
        media_options: MediaFetchOptions,
    ) -> Result<Self, ApiError> {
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
        let stream_idle = config
            .stream_idle_timeout_ms
            .filter(|value| *value > 0)
            .map(Duration::from_millis);
        let media = if config.inline_media {
            Some(MediaInliner::new(media_options)?)
        } else {
            None
        };
        Ok(Self {
            base_url: config.base_url.trim_end_matches('/').to_string(),
            api_key: config.api_key.clone(),
            headers,
            http,
            include_usage: true,
            stream_idle,
            media,
        })
    }

    pub fn without_usage(mut self) -> Self {
        self.include_usage = false;
        self
    }

    fn url(&self, path: &str) -> String {
        format!("{}/{path}", self.base_url.trim_end_matches('/'))
    }

    fn request(&self, method: reqwest::Method, url: &str) -> reqwest::RequestBuilder {
        let mut request = self.http.request(method, url).headers(self.headers.clone());
        if !self.api_key.is_empty() {
            request = request.bearer_auth(&self.api_key);
        }
        request
    }

    async fn error_from_response(&self, response: reqwest::Response) -> ApiError {
        let status = response.status();
        let text = response.text().await.unwrap_or_default();
        let parsed: Option<Value> = serde_json::from_str(&text).ok();
        let detail = parsed.as_ref().and_then(|value| value.get("detail"));
        let message = parsed
            .as_ref()
            .and_then(|value| {
                value
                    .get("error")
                    .and_then(|error| error.get("message"))
                    .and_then(Value::as_str)
                    .or_else(|| detail.and_then(Value::as_str))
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
        let mut error = ApiError::new(kind, message)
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
            });
        if let Some(detail) = detail.filter(|detail| !detail.is_string()) {
            error = error.with_detail(detail.clone());
        }
        error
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
        if let Some(media) = &self.media {
            media.inline_chat(&mut body, Some(self)).await?;
        }
        if self.include_usage {
            body.stream_options = Some(StreamOptions {
                include_usage: Some(true),
                ..StreamOptions::default()
            });
        }
        let url = self.url("chat/completions");
        let response = self
            .request(reqwest::Method::POST, &url)
            .json(&body)
            .send()
            .await
            .map_err(|error| ApiError::upstream(format!("upstream request failed: {error}")))?;
        if !response.status().is_success() {
            return Err(self.error_from_response(response).await);
        }
        Ok(Box::pin(OpenAiSseStream::new(response, self.stream_idle)))
    }

    async fn embeddings(
        &self,
        upstream_model: &str,
        mut request: EmbeddingRequest,
        _context: CallContext,
    ) -> Result<EmbeddingResponse, ApiError> {
        request.model = upstream_model.to_string();
        if let Some(media) = &self.media {
            media.inline_embeddings(&mut request).await?;
        }
        let url = self.url("embeddings");
        let response = self
            .request(reqwest::Method::POST, &url)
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
        mut request: DecisionRequest,
        _context: CallContext,
    ) -> Result<DecisionResponse, ApiError> {
        if let Some(media) = &self.media {
            media.inline_decision(&mut request).await?;
        }
        let url = self.url("systemone");
        let response = self
            .request(reqwest::Method::POST, &url)
            .json(&request)
            .send()
            .await
            .map_err(|error| ApiError::upstream(format!("upstream request failed: {error}")))?;
        if !response.status().is_success() {
            return Err(self.error_from_response(response).await);
        }
        let value: Value = response
            .json()
            .await
            .map_err(|error| ApiError::upstream(format!("invalid systemone response: {error}")))?;
        decode_decision_response(value)
    }
}

/// Decode a SystemOne response, whose usage is `{input_tokens, output_tokens}`.
fn decode_decision_response(value: Value) -> Result<DecisionResponse, ApiError> {
    let mut response: DecisionResponse = serde_json::from_value(value.clone())
        .map_err(|error| ApiError::upstream(format!("invalid systemone response: {error}")))?;
    if let Some(usage) = value.get("usage")
        && (usage.get("input_tokens").is_some() || usage.get("output_tokens").is_some())
    {
        response.usage = Some(Usage::new(
            usage
                .get("input_tokens")
                .and_then(Value::as_u64)
                .unwrap_or(0) as u32,
            usage
                .get("output_tokens")
                .and_then(Value::as_u64)
                .unwrap_or(0) as u32,
        ));
    }
    if let Some(usage) = &mut response.usage {
        usage.normalise();
    }
    Ok(response)
}

#[async_trait]
impl ProviderFiles for OpenAiCompatibleClient {
    async fn file_content(
        &self,
        file_id: &str,
        max_bytes: usize,
    ) -> Result<ProviderFile, ApiError> {
        validate_file_id(file_id)?;
        let url = self.url(&format!("files/{file_id}/content"));
        let response = self
            .request(reqwest::Method::GET, &url)
            .send()
            .await
            .map_err(|error| {
                if error.is_timeout() {
                    ApiError::timeout("provider file download timed out")
                } else {
                    ApiError::upstream("provider file download failed")
                }
            })?;
        let status = response.status();
        if !status.is_success() {
            if status == reqwest::StatusCode::NOT_FOUND {
                return Err(ApiError::invalid_request(format!(
                    "provider file {file_id} was not found"
                ))
                .with_param("file_id"));
            }
            return Err(self.error_from_response(response).await);
        }
        let filename = response
            .headers()
            .get(CONTENT_DISPOSITION)
            .and_then(|value| value.to_str().ok())
            .and_then(filename_from_disposition);
        let bytes = read_body_limited(response, max_bytes).await?;
        Ok(ProviderFile { bytes, filename })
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

/// Normalize provider-specific reasoning field names into canonical `reasoning`.
///
/// OpenAI-compatible servers commonly stream reasoning under `reasoning_content`
/// (DeepSeek, vLLM, SGLang, llama.cpp) while the canonical dialect uses the
/// OpenRouter-normalized `reasoning` string. Other vendor fields such as
/// `reasoning_details` stay in `extra` and are forwarded unchanged.
fn normalize_reasoning_alias(delta: &mut ChatDelta) {
    if delta.reasoning.is_none()
        && let Some(Value::String(text)) = delta.extra.get("reasoning_content")
    {
        delta.reasoning = Some(text.clone());
    }
    if delta.reasoning.is_some() {
        delta.extra.remove("reasoning_content");
    }
}

struct OpenAiSseStream {
    inner: ByteStream,
    idle: IdleTimeout,
    buffer: String,
    pending: VecDeque<ChatEvent>,
    started: bool,
    done: bool,
    id: String,
    model: String,
    created: i64,
}

impl OpenAiSseStream {
    fn new(response: reqwest::Response, stream_idle: Option<Duration>) -> Self {
        Self {
            inner: Box::pin(response.bytes_stream()),
            idle: IdleTimeout::new(stream_idle),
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
        let Ok(mut chunk) = serde_json::from_str::<OpenAiChunk>(data) else {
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
        for choice in &mut chunk.choices {
            normalize_reasoning_alias(&mut choice.delta);
            if choice.delta.content.is_some()
                || choice.delta.reasoning.is_some()
                || choice.delta.refusal.is_some()
                || choice.delta.tool_calls.is_some()
                || choice.delta.role.is_some()
                || !choice.delta.extra.is_empty()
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
                    self.idle.reset();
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
                Poll::Pending => {
                    if self.idle.poll_expired(cx).is_ready() {
                        self.done = true;
                        return Poll::Ready(Some(Err(ApiError::timeout(
                            "upstream chat stream was idle for too long",
                        ))));
                    }
                    return Poll::Pending;
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    #[test]
    fn reasoning_content_is_normalized_to_canonical_reasoning() {
        let mut delta = ChatDelta {
            extra: [
                ("reasoning_content".to_string(), json!("pondering")),
                (
                    "reasoning_details".to_string(),
                    json!([{"type": "reasoning.text"}]),
                ),
            ]
            .into_iter()
            .collect(),
            ..ChatDelta::default()
        };
        normalize_reasoning_alias(&mut delta);
        assert_eq!(delta.reasoning.as_deref(), Some("pondering"));
        assert!(!delta.extra.contains_key("reasoning_content"));
        assert!(delta.extra.contains_key("reasoning_details"));
    }

    #[test]
    fn existing_reasoning_wins_over_reasoning_content() {
        let mut delta = ChatDelta {
            reasoning: Some("canonical".to_string()),
            extra: [("reasoning_content".to_string(), json!("legacy"))]
                .into_iter()
                .collect(),
            ..ChatDelta::default()
        };
        normalize_reasoning_alias(&mut delta);
        assert_eq!(delta.reasoning.as_deref(), Some("canonical"));
        assert!(delta.extra.is_empty());
    }

    #[test]
    fn non_string_reasoning_content_stays_in_extra() {
        let mut delta = ChatDelta {
            extra: [("reasoning_content".to_string(), json!({"parts": ["a"]}))]
                .into_iter()
                .collect(),
            ..ChatDelta::default()
        };
        normalize_reasoning_alias(&mut delta);
        assert!(delta.reasoning.is_none());
        assert_eq!(
            delta.extra.get("reasoning_content"),
            Some(&json!({"parts": ["a"]}))
        );
    }

    #[test]
    fn systemone_usage_is_read_from_input_and_output_tokens() {
        let response = decode_decision_response(json!({
            "model": "m",
            "answers": {"q": {"noul": 1.0}},
            "usage": {"input_tokens": 120, "output_tokens": 12}
        }))
        .unwrap();
        let usage = response.usage.expect("usage");
        assert_eq!(usage.prompt_tokens, 120);
        assert_eq!(usage.completion_tokens, 12);
        assert_eq!(usage.total_tokens, 132);
    }
}
