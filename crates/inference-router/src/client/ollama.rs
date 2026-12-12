//! Native Ollama upstream client (`/api/chat`, `/api/embed`, `/api/tags`).
//!
//! Ollama's native API is not OpenAI-compatible: it streams newline-delimited
//! JSON and keeps sampling options in a nested `options` object. This client
//! maps the canonical request onto that shape and back.

use std::collections::VecDeque;
use std::pin::Pin;
use std::task::{Context, Poll};
use std::time::Duration;

use async_trait::async_trait;
use bytes::Bytes;
use futures_util::Stream;
use inference_api::engine::{CallContext, ChatStream};
use inference_api::error::{ApiError, ErrorKind, UpstreamError};
use inference_api::types::{
    Capabilities, ChatDelta, ChatEvent, ChatRequest, ContentPart, EmbeddingInput, EmbeddingObject,
    EmbeddingRequest, EmbeddingResponse, FinishReason, FunctionCallDelta, Message, MessageContent,
    ModelCard, PromptTokensDetails, Role, StopSequences, Tool, ToolCallDelta, Usage, unix_now,
};
use reqwest::header::{HeaderMap, HeaderName, HeaderValue};
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value, json};

use crate::catalog::{ProviderConfig, ProviderKind};
use crate::client::ProviderClient;
use crate::client::idle::IdleTimeout;
use crate::client::media::{MediaFetchOptions, MediaInliner};

/// Upstream client for one native Ollama endpoint.
pub struct OllamaClient {
    base_url: String,
    api_key: String,
    headers: HeaderMap,
    http: reqwest::Client,
    stream_idle: Option<Duration>,
    media: Option<MediaInliner>,
}

impl OllamaClient {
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
            stream_idle,
            media,
        })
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
        // Ollama errors are `{"error":"model ... not found"}`.
        let message = parsed
            .as_ref()
            .and_then(|value| {
                value
                    .get("error")
                    .and_then(|error| {
                        error.as_str().map(str::to_string).or_else(|| {
                            error
                                .get("message")
                                .and_then(Value::as_str)
                                .map(str::to_string)
                        })
                    })
                    .or_else(|| {
                        value
                            .get("message")
                            .and_then(Value::as_str)
                            .map(str::to_string)
                    })
            })
            .unwrap_or_else(|| {
                if text.is_empty() {
                    format!("upstream returned {status}")
                } else {
                    text.chars().take(500).collect()
                }
            });
        let kind = match status.as_u16() {
            401 => ErrorKind::Authentication,
            403 => ErrorKind::PermissionDenied,
            404 => ErrorKind::NotFound,
            408 => ErrorKind::Timeout,
            429 => ErrorKind::RateLimit,
            500..=599 => ErrorKind::Upstream,
            _ => ErrorKind::InvalidRequest,
        };
        ApiError::new(kind, message)
            .with_status(status.as_u16())
            .with_upstream(UpstreamError {
                message: text.chars().take(500).collect(),
                provider: None,
                status: Some(status.as_u16()),
                code: None,
            })
    }
}

#[async_trait]
impl ProviderClient for OllamaClient {
    fn kind(&self) -> ProviderKind {
        ProviderKind::Ollama
    }

    async fn models(&self) -> Result<Vec<ModelCard>, ApiError> {
        let url = self.url("api/tags");
        let response = self
            .request(reqwest::Method::GET, &url)
            .send()
            .await
            .map_err(send_error)?;
        if !response.status().is_success() {
            return Err(self.error_from_response(response).await);
        }
        let tags: TagsResponse = response.json().await.map_err(|error| {
            ApiError::upstream(format!("invalid ollama tags response: {error}"))
        })?;
        Ok(tags.models.into_iter().filter_map(model_card).collect())
    }

    async fn chat(
        &self,
        upstream_model: &str,
        request: ChatRequest,
        _context: CallContext,
    ) -> Result<ChatStream, ApiError> {
        let mut request = request;
        if let Some(media) = &self.media {
            media.inline_chat(&mut request, None).await?;
        }
        let keep_alive = request.extra.remove("keep_alive");
        let body = ChatBody {
            model: upstream_model,
            messages: convert_messages(&request.messages)?,
            stream: true,
            tools: request.tools.as_deref().filter(|tools| !tools.is_empty()),
            options: sampling_options(&request),
            format: response_format(&request),
            think: think_value(&request),
            keep_alive,
        };
        let url = self.url("api/chat");
        let response = self
            .request(reqwest::Method::POST, &url)
            .json(&body)
            .send()
            .await
            .map_err(send_error)?;
        if !response.status().is_success() {
            return Err(self.error_from_response(response).await);
        }
        Ok(Box::pin(NdjsonStream::new(response, self.stream_idle)))
    }

    async fn embeddings(
        &self,
        upstream_model: &str,
        request: EmbeddingRequest,
        _context: CallContext,
    ) -> Result<EmbeddingResponse, ApiError> {
        let input = embedding_input(&request.input)?;
        let mut body = json!({
            "model": upstream_model,
            "input": input,
        });
        if let Some(value) = request.num_ctx {
            body["options"] = json!({ "num_ctx": value });
        }
        let url = self.url("api/embed");
        let response = self
            .request(reqwest::Method::POST, &url)
            .json(&body)
            .send()
            .await
            .map_err(send_error)?;
        if !response.status().is_success() {
            return Err(self.error_from_response(response).await);
        }
        let parsed: EmbedResponse = response.json().await.map_err(|error| {
            ApiError::upstream(format!("invalid ollama embeddings response: {error}"))
        })?;
        let data = parsed
            .embeddings
            .into_iter()
            .enumerate()
            .map(|(index, embedding)| EmbeddingObject {
                object: "embedding".to_string(),
                index: index as u32,
                embedding: embedding.into(),
                ..EmbeddingObject::default()
            })
            .collect();
        let model = if parsed.model.is_empty() {
            upstream_model.to_string()
        } else {
            parsed.model
        };
        let mut response = EmbeddingResponse::new(model, data);
        response.usage = parsed.prompt_eval_count.map(|count| Usage::new(count, 0));
        Ok(response)
    }
}

fn send_error(error: reqwest::Error) -> ApiError {
    if error.is_timeout() {
        ApiError::timeout(format!("ollama request timed out: {error}"))
    } else {
        ApiError::upstream(format!("ollama request failed: {error}"))
    }
}

// ---------------------------------------------------------------------------
// Request mapping
// ---------------------------------------------------------------------------

#[derive(Debug, Serialize)]
struct ChatBody<'a> {
    model: &'a str,
    messages: Vec<OllamaMessage>,
    stream: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    tools: Option<&'a [Tool]>,
    #[serde(skip_serializing_if = "Option::is_none")]
    options: Option<Map<String, Value>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    format: Option<Value>,
    #[serde(skip_serializing_if = "Option::is_none")]
    think: Option<Value>,
    #[serde(skip_serializing_if = "Option::is_none")]
    keep_alive: Option<Value>,
}

#[derive(Debug, Serialize)]
struct OllamaMessage {
    role: &'static str,
    content: String,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    images: Vec<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    tool_calls: Option<Vec<OllamaToolCall>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    tool_name: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    thinking: Option<String>,
}

#[derive(Debug, Serialize)]
struct OllamaToolCall {
    function: OllamaFunctionCall,
}

#[derive(Debug, Serialize)]
struct OllamaFunctionCall {
    name: String,
    arguments: Value,
}

fn convert_messages(messages: &[Message]) -> Result<Vec<OllamaMessage>, ApiError> {
    messages
        .iter()
        .enumerate()
        .map(|(index, message)| convert_message(message, index))
        .collect()
}

fn convert_message(message: &Message, index: usize) -> Result<OllamaMessage, ApiError> {
    let mut texts = Vec::new();
    let mut images = Vec::new();
    let mut thinking = Vec::new();

    match &message.content {
        None => {}
        Some(MessageContent::Text(text)) => {
            if !text.is_empty() {
                texts.push(text.clone());
            }
        }
        Some(MessageContent::Parts(parts)) => {
            for part in parts {
                match part {
                    ContentPart::Text { text } => {
                        if !text.is_empty() {
                            texts.push(text.clone());
                        }
                    }
                    ContentPart::ImageUrl { image_url } => {
                        images.push(image_data(&image_url.url)?);
                    }
                    ContentPart::Reasoning { text, .. } => {
                        if !text.is_empty() {
                            thinking.push(text.clone());
                        }
                    }
                    ContentPart::Refusal { refusal } => {
                        if !refusal.is_empty() {
                            texts.push(refusal.clone());
                        }
                    }
                    ContentPart::VideoUrl { .. } => {
                        return Err(unsupported_part(index, "video_url"));
                    }
                    ContentPart::InputAudio { .. } => {
                        return Err(unsupported_part(index, "input_audio"));
                    }
                    ContentPart::File { .. } => {
                        return Err(unsupported_part(index, "file"));
                    }
                }
            }
        }
    }

    if let Some(reasoning) = &message.reasoning
        && !reasoning.is_empty()
    {
        thinking.push(reasoning.clone());
    }
    if let Some(refusal) = &message.refusal
        && !refusal.is_empty()
    {
        texts.push(refusal.clone());
    }

    let tool_calls = message
        .tool_calls
        .as_ref()
        .map(|calls| {
            calls
                .iter()
                .map(|call| OllamaToolCall {
                    function: OllamaFunctionCall {
                        name: call.function.name.clone(),
                        arguments: parse_arguments(&call.function.arguments),
                    },
                })
                .collect::<Vec<_>>()
        })
        .filter(|calls| !calls.is_empty());

    Ok(OllamaMessage {
        role: role_name(message.role),
        content: texts.join("\n\n"),
        images,
        tool_calls,
        tool_name: if message.role == Role::Tool {
            message.name.clone()
        } else {
            None
        },
        thinking: if thinking.is_empty() {
            None
        } else {
            Some(thinking.join("\n\n"))
        },
    })
}

fn role_name(role: Role) -> &'static str {
    match role {
        Role::System | Role::Developer => "system",
        Role::User => "user",
        Role::Assistant => "assistant",
        Role::Tool => "tool",
    }
}

fn unsupported_part(index: usize, kind: &str) -> ApiError {
    ApiError::invalid_request(format!(
        "ollama provider does not support {kind} content in message {index}"
    ))
    .with_param(format!("messages[{index}].content"))
}

/// Ollama takes raw base64 in `images`; data URLs carry that payload after the
/// comma. Remote URLs cannot be fetched by the upstream entrypoint.
fn image_data(url: &str) -> Result<String, ApiError> {
    let Some(rest) = url.strip_prefix("data:") else {
        return Err(ApiError::invalid_request(
            "ollama provider supports only data URL images; remote image URLs are not supported",
        ));
    };
    let Some((metadata, data)) = rest.split_once(',') else {
        return Err(ApiError::invalid_request(
            "image data URL is missing the comma separator",
        ));
    };
    if !metadata.to_ascii_lowercase().contains(";base64") {
        return Err(ApiError::invalid_request(
            "image data URL must be base64 encoded",
        ));
    }
    if data.is_empty() {
        return Err(ApiError::invalid_request("image data URL has no payload"));
    }
    Ok(data.to_string())
}

fn parse_arguments(arguments: &str) -> Value {
    if arguments.trim().is_empty() {
        return json!({});
    }
    serde_json::from_str(arguments).unwrap_or_else(|_| json!({}))
}

fn sampling_options(request: &ChatRequest) -> Option<Map<String, Value>> {
    let mut options = Map::new();
    if let Some(value) = request.temperature {
        options.insert("temperature".to_string(), json!(value));
    }
    if let Some(value) = request.top_p {
        options.insert("top_p".to_string(), json!(value));
    }
    if let Some(value) = request.top_k {
        options.insert("top_k".to_string(), json!(value));
    }
    if let Some(value) = request.output_limit() {
        options.insert("num_predict".to_string(), json!(value));
    }
    if let Some(value) = request.num_ctx {
        options.insert("num_ctx".to_string(), json!(value));
    }
    if let Some(stop) = &request.stop {
        options.insert(
            "stop".to_string(),
            match stop {
                StopSequences::One(value) => json!(value),
                StopSequences::Many(values) => json!(values),
            },
        );
    }
    if let Some(value) = request.seed {
        options.insert("seed".to_string(), json!(value));
    }
    if let Some(value) = request.presence_penalty {
        options.insert("presence_penalty".to_string(), json!(value));
    }
    if let Some(value) = request.frequency_penalty {
        options.insert("frequency_penalty".to_string(), json!(value));
    }
    if options.is_empty() {
        None
    } else {
        Some(options)
    }
}

fn response_format(request: &ChatRequest) -> Option<Value> {
    let format = request.response_format.as_ref()?;
    match format.kind.as_str() {
        "json_object" => Some(json!("json")),
        "json_schema" => format.json_schema.as_ref().map(|schema| {
            schema
                .get("schema")
                .cloned()
                .unwrap_or_else(|| schema.clone())
        }),
        _ => None,
    }
}

fn think_value(request: &ChatRequest) -> Option<Value> {
    let reasoning = request.reasoning.as_ref()?;
    if reasoning.enabled == Some(false) {
        return Some(json!(false));
    }
    if let Some(effort) = &reasoning.effort {
        let effort = effort.to_ascii_lowercase();
        return Some(match effort.as_str() {
            "low" | "medium" | "high" => json!(effort),
            _ => json!(true),
        });
    }
    Some(json!(true))
}

fn embedding_input(input: &EmbeddingInput) -> Result<Value, ApiError> {
    match input {
        EmbeddingInput::Text(text) => Ok(json!(text)),
        EmbeddingInput::Texts(values) => Ok(json!(values)),
        EmbeddingInput::TokenIds(_) | EmbeddingInput::TokenIdBatches(_) => Err(
            ApiError::invalid_request("ollama provider does not support token id embedding inputs")
                .with_param("input"),
        ),
        EmbeddingInput::Content(_) => Err(ApiError::invalid_request(
            "ollama provider does not support multimodal embedding inputs",
        )
        .with_param("input")),
    }
}

// ---------------------------------------------------------------------------
// Model discovery
// ---------------------------------------------------------------------------

#[derive(Debug, Deserialize)]
struct TagsResponse {
    #[serde(default)]
    models: Vec<TagModel>,
}

#[derive(Debug, Deserialize)]
struct TagModel {
    #[serde(default)]
    name: String,
    #[serde(default)]
    model: String,
    #[serde(default)]
    modified_at: Option<String>,
    #[serde(default)]
    size: Option<u64>,
    #[serde(default)]
    digest: Option<String>,
    #[serde(default)]
    details: Option<Value>,
}

fn model_card(model: TagModel) -> Option<ModelCard> {
    let TagModel {
        name,
        model,
        modified_at,
        size,
        digest,
        details,
    } = model;
    let id = if name.is_empty() {
        model.clone()
    } else {
        name.clone()
    };
    if id.is_empty() {
        return None;
    }
    let created = modified_at
        .as_deref()
        .and_then(parse_rfc3339_seconds)
        .unwrap_or_default();

    let mut ollama = Map::new();
    ollama.insert("name".to_string(), json!(name));
    ollama.insert("model".to_string(), json!(model));
    if let Some(value) = modified_at {
        ollama.insert("modified_at".to_string(), json!(value));
    }
    if let Some(value) = size {
        ollama.insert("size".to_string(), json!(value));
    }
    if let Some(value) = digest {
        ollama.insert("digest".to_string(), json!(value));
    }
    if let Some(value) = details {
        ollama.insert("details".to_string(), value);
    }
    let mut extra = Map::new();
    extra.insert("ollama".to_string(), Value::Object(ollama));

    Some(ModelCard {
        id: id.clone(),
        name: id,
        created,
        capabilities: Capabilities {
            chat: true,
            streaming: true,
            ..Capabilities::new()
        },
        extra,
        ..ModelCard::default()
    })
}

/// Parse the RFC 3339 timestamps Ollama uses for `created_at`/`modified_at`
/// without pulling a date-time dependency into the router.
fn parse_rfc3339_seconds(value: &str) -> Option<i64> {
    let bytes = value.as_bytes();
    if bytes.len() < 20
        || bytes[4] != b'-'
        || bytes[7] != b'-'
        || !matches!(bytes[10], b'T' | b't' | b' ')
        || bytes[13] != b':'
        || bytes[16] != b':'
    {
        return None;
    }
    let year: i64 = value.get(0..4)?.parse().ok()?;
    let month: u32 = value.get(5..7)?.parse().ok()?;
    let day: u32 = value.get(8..10)?.parse().ok()?;
    let hour: i64 = value.get(11..13)?.parse().ok()?;
    let minute: i64 = value.get(14..16)?.parse().ok()?;
    let second: i64 = value.get(17..19)?.parse().ok()?;
    if !(1..=12).contains(&month)
        || !(1..=31).contains(&day)
        || hour > 23
        || minute > 59
        || second > 60
    {
        return None;
    }

    let mut rest = value.get(19..)?;
    if let Some(fraction) = rest.strip_prefix('.') {
        let digits = fraction.bytes().take_while(u8::is_ascii_digit).count();
        if digits == 0 {
            return None;
        }
        rest = &fraction[digits..];
    }
    let offset = if rest.is_empty() || rest == "Z" || rest == "z" {
        0
    } else {
        let sign = match rest.as_bytes().first()? {
            b'+' => 1,
            b'-' => -1,
            _ => return None,
        };
        let (hours, minutes) = rest.get(1..)?.split_once(':')?;
        let hours: i64 = hours.parse().ok()?;
        let minutes: i64 = minutes.parse().ok()?;
        sign * (hours * 3_600 + minutes * 60)
    };

    Some(days_from_civil(year, month, day) * 86_400 + hour * 3_600 + minute * 60 + second - offset)
}

/// Days since 1970-01-01 (Howard Hinnant's civil-date algorithm).
fn days_from_civil(year: i64, month: u32, day: u32) -> i64 {
    let year = if month <= 2 { year - 1 } else { year };
    let era = if year >= 0 { year } else { year - 399 } / 400;
    let year_of_era = year - era * 400;
    let month_prime = (i64::from(month) + 9) % 12;
    let day_of_year = (153 * month_prime + 2) / 5 + i64::from(day) - 1;
    let day_of_era = year_of_era * 365 + year_of_era / 4 - year_of_era / 100 + day_of_year;
    era * 146_097 + day_of_era - 719_468
}

// ---------------------------------------------------------------------------
// NDJSON stream mapping
// ---------------------------------------------------------------------------

#[derive(Debug, Deserialize)]
struct ChatChunk {
    #[serde(default)]
    model: String,
    #[serde(default)]
    created_at: Option<String>,
    #[serde(default)]
    message: Option<ChatMessageChunk>,
    #[serde(default)]
    done: bool,
    #[serde(default)]
    done_reason: Option<String>,
    #[serde(default)]
    prompt_eval_count: Option<u32>,
    #[serde(default)]
    prompt_eval_cached_count: Option<u32>,
    #[serde(default)]
    eval_count: Option<u32>,
    #[serde(default)]
    total_duration: Option<u64>,
    #[serde(default)]
    load_duration: Option<u64>,
    #[serde(default)]
    prompt_eval_duration: Option<u64>,
    #[serde(default)]
    eval_duration: Option<u64>,
}

#[derive(Debug, Deserialize)]
struct ChatMessageChunk {
    #[serde(default)]
    content: Option<String>,
    #[serde(default)]
    thinking: Option<String>,
    #[serde(default)]
    tool_calls: Option<Vec<RawToolCall>>,
}

#[derive(Debug, Deserialize)]
struct RawToolCall {
    function: RawFunctionCall,
}

#[derive(Debug, Deserialize)]
struct RawFunctionCall {
    #[serde(default)]
    name: String,
    #[serde(default)]
    arguments: Value,
}

#[derive(Debug, Deserialize)]
struct EmbedResponse {
    #[serde(default)]
    model: String,
    #[serde(default)]
    embeddings: Vec<Vec<f32>>,
    #[serde(default)]
    prompt_eval_count: Option<u32>,
}

type ByteStream = Pin<Box<dyn Stream<Item = Result<Bytes, reqwest::Error>> + Send>>;

struct NdjsonStream {
    inner: ByteStream,
    idle: IdleTimeout,
    buffer: String,
    pending: VecDeque<ChatEvent>,
    started: bool,
    sent_role: bool,
    tool_calls_seen: bool,
    next_tool_index: u32,
    done: bool,
}

impl NdjsonStream {
    fn new(response: reqwest::Response, stream_idle: Option<Duration>) -> Self {
        Self {
            inner: Box::pin(response.bytes_stream()),
            idle: IdleTimeout::new(stream_idle),
            buffer: String::new(),
            pending: VecDeque::new(),
            started: false,
            sent_role: false,
            tool_calls_seen: false,
            next_tool_index: 0,
            done: false,
        }
    }

    fn parse_line(&mut self, line: &str) {
        let line = line.trim();
        if line.is_empty() {
            return;
        }
        let Ok(chunk) = serde_json::from_str::<ChatChunk>(line) else {
            return;
        };

        if !self.started {
            self.started = true;
            let created = chunk
                .created_at
                .as_deref()
                .and_then(parse_rfc3339_seconds)
                .unwrap_or_else(unix_now);
            self.pending.push_back(ChatEvent::Start {
                id: format!("chatcmpl-{}", uuid::Uuid::now_v7().simple()),
                model: chunk.model.clone(),
                created,
                provider: None,
            });
        }

        if let Some(message) = &chunk.message {
            let mut delta = ChatDelta::default();
            let mut has_delta = false;
            if let Some(content) = message.content.as_deref().filter(|value| !value.is_empty()) {
                delta.content = Some(content.to_string());
                has_delta = true;
            }
            if let Some(thinking) = message
                .thinking
                .as_deref()
                .filter(|value| !value.is_empty())
            {
                delta.reasoning = Some(thinking.to_string());
                has_delta = true;
            }
            if let Some(calls) = message
                .tool_calls
                .as_ref()
                .filter(|calls| !calls.is_empty())
            {
                let mut deltas = Vec::with_capacity(calls.len());
                for call in calls {
                    deltas.push(ToolCallDelta {
                        index: self.next_tool_index,
                        id: Some(format!("call_{}", uuid::Uuid::now_v7().simple())),
                        kind: Some("function".to_string()),
                        function: Some(FunctionCallDelta {
                            name: Some(call.function.name.clone()),
                            arguments: Some(json_arguments(&call.function.arguments)),
                            ..FunctionCallDelta::default()
                        }),
                        ..ToolCallDelta::default()
                    });
                    self.next_tool_index += 1;
                }
                delta.tool_calls = Some(deltas);
                self.tool_calls_seen = true;
                has_delta = true;
            }
            if has_delta {
                if !self.sent_role {
                    delta.role = Some(Role::Assistant);
                    self.sent_role = true;
                }
                self.pending.push_back(ChatEvent::Delta { index: 0, delta });
            }
        }

        if chunk.done && !self.done {
            let mut usage = Usage::new(
                chunk.prompt_eval_count.unwrap_or_default(),
                chunk.eval_count.unwrap_or_default(),
            );
            if let Some(cached) = chunk.prompt_eval_cached_count {
                usage.prompt_tokens_details = Some(PromptTokensDetails {
                    cached_tokens: Some(cached),
                    ..PromptTokensDetails::default()
                });
            }
            let mut ollama = Map::new();
            for (key, value) in [
                ("total_duration", chunk.total_duration),
                ("load_duration", chunk.load_duration),
                ("prompt_eval_duration", chunk.prompt_eval_duration),
                ("eval_duration", chunk.eval_duration),
            ] {
                if let Some(value) = value {
                    ollama.insert(key.to_string(), json!(value));
                }
            }
            if !ollama.is_empty() {
                usage
                    .extra
                    .insert("ollama".to_string(), Value::Object(ollama));
            }
            usage.normalise();
            self.pending.push_back(ChatEvent::Usage(usage));
            self.pending.push_back(ChatEvent::Finish {
                index: 0,
                reason: finish_reason(chunk.done_reason.as_deref(), self.tool_calls_seen),
            });
            self.pending.push_back(ChatEvent::Done);
            self.done = true;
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

fn json_arguments(value: &Value) -> String {
    match value {
        Value::String(text) => text.clone(),
        Value::Null => "{}".to_string(),
        other => serde_json::to_string(other).unwrap_or_else(|_| "{}".to_string()),
    }
}

fn finish_reason(reason: Option<&str>, tool_calls: bool) -> FinishReason {
    match reason {
        Some("length") => FinishReason::Length,
        Some("content_filter") => FinishReason::ContentFilter,
        Some("error") => FinishReason::Error,
        Some("tool_calls" | "tool_call") => FinishReason::ToolCalls,
        _ if tool_calls => FinishReason::ToolCalls,
        _ => FinishReason::Stop,
    }
}

impl Stream for NdjsonStream {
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
                        "ollama stream failed: {error}"
                    )))));
                }
                Poll::Ready(None) => {
                    // The last line may not end in a newline.
                    if !self.buffer.is_empty() {
                        let line = std::mem::take(&mut self.buffer);
                        self.parse_line(&line);
                    }
                    if !self.done {
                        // Upstream closed without a final `done: true` line.
                        let reason = if self.tool_calls_seen {
                            FinishReason::ToolCalls
                        } else {
                            FinishReason::Stop
                        };
                        self.pending
                            .push_back(ChatEvent::Finish { index: 0, reason });
                        self.pending.push_back(ChatEvent::Done);
                        self.done = true;
                    }
                }
                Poll::Pending => {
                    if self.idle.poll_expired(cx).is_ready() {
                        self.done = true;
                        return Poll::Ready(Some(Err(ApiError::timeout(
                            "upstream Ollama stream was idle for too long",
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
    use super::*;

    #[test]
    fn parses_rfc3339_timestamps() {
        assert_eq!(parse_rfc3339_seconds("1970-01-01T00:00:00Z"), Some(0));
        assert_eq!(
            parse_rfc3339_seconds("2024-01-01T00:00:00Z"),
            Some(1_704_067_200)
        );
        assert_eq!(
            parse_rfc3339_seconds("2024-01-01T01:00:00+01:00"),
            Some(1_704_067_200)
        );
        assert_eq!(
            parse_rfc3339_seconds("2024-01-01T00:00:00.123456789Z"),
            Some(1_704_067_200)
        );
        assert_eq!(parse_rfc3339_seconds("not-a-date"), None);
    }

    #[test]
    fn strips_data_url_prefix_and_rejects_remote_images() {
        assert_eq!(image_data("data:image/png;base64,AAAA").unwrap(), "AAAA");
        assert!(image_data("https://example.com/cat.png").is_err());
        assert!(image_data("data:image/png,AAAA").is_err());
        assert!(image_data("data:image/png;base64,").is_err());
    }
}
