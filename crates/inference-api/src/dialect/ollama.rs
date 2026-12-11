//! Native Ollama `/api/*` dialect.
//!
//! Ollama's chat, generate and embedding requests are decoded into the
//! canonical OpenAI/OpenRouter-shaped [`ChatRequest`] / [`EmbeddingRequest`],
//! and canonical responses and streams are projected back onto Ollama's
//! newline-delimited JSON wire format.
//!
//! The mapping is intentionally narrow:
//!
//! - `message.images` (raw base64) becomes data-URL image parts, with the MIME
//!   type sniffed from the payload; data URLs already present are kept.
//! - `options` carries the sampling fields that have a canonical equivalent and
//!   `num_ctx`, which becomes [`ChatRequest::num_ctx`] or
//!   [`EmbeddingRequest::num_ctx`] for engines that can size a context window.
//!   Other options (repeat penalty, GPU placement) are accepted and ignored.
//! - `format: "json"` becomes an OpenAI `json_object` response format. A JSON
//!   schema object becomes a `json_schema` response format.
//! - `raw` becomes [`ChatRequest::raw_prompt`]; the engine must not apply its
//!   chat template. As in native Ollama, `raw` cannot be combined with
//!   `template`, `system` or `context`.
//! - `keep_alive`, `template`, `suffix` and `think` are accepted and ignored:
//!   this router does not load models or render Ollama templates.
//!
//! Optional Ollama model metadata lives in [`ModelCard::extra`] under an
//! `"ollama"` object (`name`, `model`, `modified_at`, `size`, `digest`,
//! `details`, `license`, `parameters`, `template`, `model_info`). Flat extra
//! keys with the same names are accepted as a fallback.

use std::collections::{BTreeMap, HashMap};

use base64::Engine as _;
use serde::Deserialize;
use serde_json::{Map, Value, json};

use crate::error::ApiError;
use crate::types::{
    ChatEvent, ChatRequest, ChatResponse, ContentPart, EmbeddingInput, EmbeddingRequest,
    EmbeddingResponse, FinishReason, FunctionCall, FunctionDefinition, ImageUrl, Message,
    MessageContent, ModelCard, ResponseFormat, Role, StopSequences, Tool, ToolCall, Usage,
};

/// The version reported by `GET /api/version`.
pub const VERSION: &str = concat!(env!("CARGO_PKG_VERSION"), "-inference-router");

// ---------------------------------------------------------------------------
// Request decoding
// ---------------------------------------------------------------------------

#[derive(Debug, Deserialize)]
struct ChatBody {
    model: String,
    #[serde(default)]
    messages: Vec<WireMessage>,
    #[serde(default)]
    tools: Option<Vec<WireTool>>,
    #[serde(default)]
    format: Option<Format>,
    #[serde(default)]
    options: Option<Options>,
    #[serde(default)]
    stream: Option<bool>,
    #[serde(default, rename = "keep_alive")]
    _keep_alive: Option<Value>,
}

#[derive(Debug, Deserialize)]
struct GenerateBody {
    model: String,
    #[serde(default)]
    prompt: Option<String>,
    #[serde(default)]
    system: Option<String>,
    #[serde(default)]
    images: Option<Vec<String>>,
    #[serde(default)]
    format: Option<Format>,
    #[serde(default)]
    options: Option<Options>,
    #[serde(default)]
    stream: Option<bool>,
    #[serde(default, rename = "keep_alive")]
    _keep_alive: Option<Value>,
    #[serde(default)]
    suffix: Option<String>,
    #[serde(default)]
    template: Option<String>,
    #[serde(default)]
    raw: Option<bool>,
    #[serde(default)]
    context: Option<Vec<i64>>,
    #[serde(default)]
    think: Option<Value>,
}

#[derive(Debug, Deserialize)]
struct EmbedBody {
    model: String,
    input: EmbeddingInput,
    #[serde(default)]
    truncate: Option<bool>,
    #[serde(default)]
    options: Option<Options>,
    #[serde(default, rename = "keep_alive")]
    _keep_alive: Option<Value>,
}

#[derive(Debug, Deserialize)]
struct LegacyEmbedBody {
    model: String,
    prompt: String,
    #[serde(default)]
    options: Option<Options>,
    #[serde(default, rename = "keep_alive")]
    _keep_alive: Option<Value>,
}

#[derive(Debug, Deserialize)]
struct ShowBody {
    #[serde(default)]
    model: Option<String>,
    #[serde(default)]
    name: Option<String>,
}

#[derive(Debug, Deserialize)]
struct WireMessage {
    role: String,
    #[serde(default)]
    content: Option<String>,
    #[serde(default)]
    images: Option<Vec<String>>,
    #[serde(default)]
    tool_calls: Option<Vec<WireToolCall>>,
    #[serde(default)]
    tool_call_id: Option<String>,
    #[serde(default)]
    tool_name: Option<String>,
    #[serde(default)]
    thinking: Option<String>,
    #[serde(default)]
    name: Option<String>,
}

#[derive(Debug, Deserialize)]
struct WireTool {
    #[serde(rename = "type", default)]
    kind: Option<String>,
    function: FunctionDefinition,
}

#[derive(Debug, Deserialize)]
struct WireToolCall {
    #[serde(default)]
    id: Option<String>,
    function: WireFunctionCall,
}

#[derive(Debug, Deserialize)]
struct WireFunctionCall {
    name: String,
    #[serde(default)]
    arguments: Value,
}

#[derive(Debug, Default, Deserialize)]
struct Options {
    #[serde(default)]
    temperature: Option<f32>,
    #[serde(default)]
    top_p: Option<f32>,
    #[serde(default)]
    top_k: Option<u32>,
    #[serde(default)]
    num_ctx: Option<i64>,
    #[serde(default)]
    num_predict: Option<i64>,
    #[serde(default)]
    stop: Option<StopSequences>,
    #[serde(default)]
    seed: Option<i64>,
    #[serde(default)]
    presence_penalty: Option<f32>,
    #[serde(default)]
    frequency_penalty: Option<f32>,
}

#[derive(Debug, Deserialize)]
#[serde(untagged)]
enum Format {
    Name(String),
    Schema(Value),
}

/// Decode an Ollama `/api/chat` body into the canonical request.
pub fn decode_chat_request(body: &[u8]) -> Result<ChatRequest, ApiError> {
    let raw: ChatBody = decode_json(body)?;
    let options = raw.options.unwrap_or_default();

    Ok(ChatRequest {
        model: raw.model,
        messages: decode_messages(raw.messages)?,
        max_tokens: positive_u32(options.num_predict),
        num_ctx: positive_u32(options.num_ctx),
        temperature: options.temperature,
        top_p: options.top_p,
        top_k: options.top_k,
        stop: options.stop,
        stream: raw.stream,
        tools: raw.tools.and_then(decode_tools),
        response_format: decode_format(raw.format),
        seed: options.seed.and_then(|seed| u64::try_from(seed).ok()),
        presence_penalty: options.presence_penalty,
        frequency_penalty: options.frequency_penalty,
        ..ChatRequest::default()
    })
}

/// Decode an Ollama `/api/generate` body into the canonical request.
///
/// `system` becomes a system message and `prompt` becomes the user message.
/// A missing `prompt` field is a bad request; an empty prompt is allowed when
/// images are supplied.
pub fn decode_generate_request(body: &[u8]) -> Result<ChatRequest, ApiError> {
    let raw: GenerateBody = decode_json(body)?;
    let raw_mode = raw.raw.unwrap_or(false);
    // Native Ollama refuses raw mode with a template, system prompt or a
    // previous context. `suffix` and `think` have no canonical equivalent, so
    // they are accepted and left to the engine.
    if raw_mode
        && (raw
            .template
            .as_deref()
            .is_some_and(|value| !value.is_empty())
            || raw.system.as_deref().is_some_and(|value| !value.is_empty())
            || raw
                .context
                .as_deref()
                .is_some_and(|value| !value.is_empty()))
    {
        return Err(ApiError::invalid_request(
            "raw mode does not support template, system, or context",
        ));
    }
    let _ = (&raw.suffix, &raw.think);
    let options = raw.options.unwrap_or_default();
    let prompt = raw
        .prompt
        .ok_or_else(|| ApiError::invalid_request("prompt is required").with_param("prompt"))?;

    let mut messages = Vec::with_capacity(2);
    if let Some(system) = raw.system
        && !system.is_empty()
    {
        messages.push(Message::system(system));
    }
    messages.push(Message {
        role: Role::User,
        content: Some(content_with_images(prompt, raw.images.unwrap_or_default())),
        ..Message::default()
    });

    Ok(ChatRequest {
        model: raw.model,
        messages,
        max_tokens: positive_u32(options.num_predict),
        num_ctx: positive_u32(options.num_ctx),
        temperature: options.temperature,
        top_p: options.top_p,
        top_k: options.top_k,
        stop: options.stop,
        stream: raw.stream,
        response_format: decode_format(raw.format),
        seed: options.seed.and_then(|seed| u64::try_from(seed).ok()),
        presence_penalty: options.presence_penalty,
        frequency_penalty: options.frequency_penalty,
        raw_prompt: raw_mode,
        ..ChatRequest::default()
    })
}

/// Decode an Ollama `/api/embed` body into the canonical embeddings request.
pub fn decode_embed_request(body: &[u8]) -> Result<EmbeddingRequest, ApiError> {
    let raw: EmbedBody = decode_json(body)?;
    let _ = raw.truncate;
    Ok(EmbeddingRequest {
        model: raw.model,
        input: raw.input,
        num_ctx: positive_u32(raw.options.unwrap_or_default().num_ctx),
        ..EmbeddingRequest::default()
    })
}

/// Decode the legacy `/api/embeddings` body into the canonical request.
pub fn decode_legacy_embedding_request(body: &[u8]) -> Result<EmbeddingRequest, ApiError> {
    let raw: LegacyEmbedBody = decode_json(body)?;
    Ok(EmbeddingRequest {
        model: raw.model,
        input: EmbeddingInput::Text(raw.prompt),
        num_ctx: positive_u32(raw.options.unwrap_or_default().num_ctx),
        ..EmbeddingRequest::default()
    })
}

/// Decode a `/api/show` (or model-management) body and return the model name.
///
/// Ollama accepts both `model` and the legacy `name` field.
pub fn decode_show_request(body: &[u8]) -> Result<String, ApiError> {
    let raw: ShowBody = decode_json(body)?;
    match raw.model.or(raw.name) {
        Some(name) if !name.trim().is_empty() => Ok(name),
        _ => Err(ApiError::invalid_request("model is required").with_param("model")),
    }
}

fn decode_json<T: for<'de> Deserialize<'de>>(body: &[u8]) -> Result<T, ApiError> {
    serde_json::from_slice(body)
        .map_err(|error| ApiError::invalid_request(format!("invalid JSON body: {error}")))
}

fn positive_u32(value: Option<i64>) -> Option<u32> {
    value
        .and_then(|value| u32::try_from(value).ok())
        .filter(|value| *value > 0)
}

fn decode_format(format: Option<Format>) -> Option<ResponseFormat> {
    match format? {
        Format::Name(name) if name.eq_ignore_ascii_case("json") => Some(ResponseFormat {
            kind: "json_object".to_string(),
            ..ResponseFormat::default()
        }),
        Format::Name(_) => None,
        Format::Schema(schema) => Some(ResponseFormat {
            kind: "json_schema".to_string(),
            json_schema: Some(json!({
                "name": "ollama_response",
                "schema": schema,
            })),
            ..ResponseFormat::default()
        }),
    }
}

fn decode_messages(mut messages: Vec<WireMessage>) -> Result<Vec<Message>, ApiError> {
    let mut decoded = Vec::with_capacity(messages.len());
    for (index, message) in messages.drain(..).enumerate() {
        decoded.push(decode_message(message, index)?);
    }
    link_tool_results(&mut decoded);
    Ok(decoded)
}

fn decode_message(message: WireMessage, index: usize) -> Result<Message, ApiError> {
    let path = format!("messages[{index}].role");
    let role = match message.role.as_str() {
        "system" => Role::System,
        "developer" => Role::Developer,
        "user" => Role::User,
        "assistant" => Role::Assistant,
        "tool" | "function" => Role::Tool,
        other => {
            return Err(ApiError::invalid_request(format!(
                "{path} {other:?} is not a supported Ollama role"
            ))
            .with_param(path));
        }
    };

    let images = message.images.unwrap_or_default();
    let content = match (message.content, images.is_empty()) {
        (None, true) => None,
        (Some(text), true) => Some(MessageContent::Text(text)),
        (text, false) => Some(content_with_images(text.unwrap_or_default(), images)),
    };

    let tool_calls = message
        .tool_calls
        .map(|calls| calls.into_iter().map(decode_tool_call).collect::<Vec<_>>())
        .filter(|calls: &Vec<ToolCall>| !calls.is_empty());

    Ok(Message {
        role,
        content,
        name: message.tool_name.or(message.name),
        tool_calls,
        tool_call_id: message.tool_call_id,
        reasoning: message.thinking,
        ..Message::default()
    })
}

fn content_with_images(text: String, images: Vec<String>) -> MessageContent {
    if images.is_empty() {
        return MessageContent::Text(text);
    }
    let mut parts = Vec::with_capacity(images.len() + 1);
    if !text.is_empty() {
        parts.push(ContentPart::Text { text });
    }
    for image in images {
        parts.push(ContentPart::ImageUrl {
            image_url: ImageUrl {
                url: image_to_data_url(&image),
                detail: None,
            },
        });
    }
    MessageContent::Parts(parts)
}

/// Give tool results a `tool_call_id` by matching their name against the most
/// recent assistant tool call. Ollama clients do not see canonical call ids, so
/// this is the only way a follow-up tool message can correlate upstream.
fn link_tool_results(messages: &mut [Message]) {
    let mut by_name: HashMap<String, String> = HashMap::new();
    for message in messages.iter_mut() {
        match message.role {
            Role::Assistant => {
                for call in message.tool_calls.iter().flatten() {
                    if !call.id.is_empty() && !call.function.name.is_empty() {
                        by_name.insert(call.function.name.clone(), call.id.clone());
                    }
                }
            }
            Role::Tool if message.tool_call_id.is_none() => {
                if let Some(name) = &message.name {
                    message.tool_call_id = by_name.get(name).cloned();
                }
            }
            _ => {}
        }
    }
}

fn decode_tools(tools: Vec<WireTool>) -> Option<Vec<Tool>> {
    let tools: Vec<Tool> = tools
        .into_iter()
        .map(|tool| Tool {
            kind: tool.kind.unwrap_or_else(|| "function".to_string()),
            function: tool.function,
        })
        .collect();
    (!tools.is_empty()).then_some(tools)
}

fn decode_tool_call(call: WireToolCall) -> ToolCall {
    ToolCall {
        id: call
            .id
            .unwrap_or_else(|| format!("call_{}", uuid::Uuid::now_v7().simple())),
        kind: "function".to_string(),
        function: FunctionCall {
            name: call.function.name,
            arguments: match call.function.arguments {
                Value::String(arguments) => arguments,
                Value::Null => "{}".to_string(),
                arguments => serde_json::to_string(&arguments).unwrap_or_else(|_| "{}".to_string()),
            },
            ..FunctionCall::default()
        },
        ..ToolCall::default()
    }
}

// ---------------------------------------------------------------------------
// Images
// ---------------------------------------------------------------------------

/// Convert Ollama's raw base64 image string into a canonical data URL.
///
/// The MIME type is sniffed from the payload; unknown payloads default to
/// `image/png`. A value that already is a data URL is returned unchanged.
pub fn image_to_data_url(image: &str) -> String {
    let image = image.trim();
    if image.starts_with("data:") {
        return image.to_string();
    }
    format!("data:{};base64,{}", sniff_image_mime(image), image)
}

/// Extract the base64 payload from a canonical image data URL.
///
/// Ollama only accepts raw base64 images, so a remote URL cannot be represented
/// and is rejected with a clear invalid-request error.
pub fn image_url_to_base64(url: &str) -> Result<String, ApiError> {
    let url = url.trim();
    let Some(rest) = url.strip_prefix("data:") else {
        return Err(ApiError::invalid_request(
            "Ollama images must be data URLs with base64 content; remote image URLs are not supported",
        )
        .with_param("image_url"));
    };
    let Some((metadata, data)) = rest.split_once(',') else {
        return Err(
            ApiError::invalid_request("image data URL is missing its payload")
                .with_param("image_url"),
        );
    };
    let is_base64 = metadata
        .split(';')
        .skip(1)
        .any(|part| part.eq_ignore_ascii_case("base64"));
    if !is_base64 {
        return Err(
            ApiError::invalid_request("Ollama images must use base64 data URLs")
                .with_param("image_url"),
        );
    }
    Ok(data.to_string())
}

fn sniff_image_mime(image: &str) -> &'static str {
    // Decode only a short prefix; base64 input must be a multiple of four.
    let take = image.len().min(48) & !3;
    let prefix = base64::engine::general_purpose::STANDARD
        .decode(&image[..take])
        .unwrap_or_default();
    if prefix.starts_with(b"\x89PNG\r\n\x1a\n") {
        "image/png"
    } else if prefix.starts_with(&[0xFF, 0xD8, 0xFF]) {
        "image/jpeg"
    } else if prefix.starts_with(b"GIF8") {
        "image/gif"
    } else if prefix.len() >= 12 && &prefix[0..4] == b"RIFF" && &prefix[8..12] == b"WEBP" {
        "image/webp"
    } else if prefix.starts_with(b"BM") {
        "image/bmp"
    } else {
        "image/png"
    }
}

// ---------------------------------------------------------------------------
// Model projections
// ---------------------------------------------------------------------------

/// `GET /api/version`.
pub fn version() -> Value {
    json!({"version": VERSION})
}

/// `GET /api/tags`.
pub fn model_list(models: &[ModelCard]) -> Value {
    let models: Vec<Value> = models.iter().map(tag_entry).collect();
    json!({"models": models})
}

fn tag_entry(card: &ModelCard) -> Value {
    let name = extra_str(card, "name").unwrap_or(&card.id);
    let model = extra_str(card, "model").unwrap_or(name);
    let modified_at = extra_str(card, "modified_at")
        .map(str::to_string)
        .unwrap_or_else(|| timestamp(default_created(card.created)));
    json!({
        "name": name,
        "model": model,
        "modified_at": modified_at,
        "size": extra_u64(card, "size").unwrap_or(0),
        "digest": extra_str(card, "digest").unwrap_or(""),
        "details": details_value(card),
    })
}

/// `POST /api/show`.
pub fn show(card: &ModelCard) -> Value {
    let mut object = Map::new();
    object.insert("details".to_string(), details_value(card));
    object.insert("capabilities".to_string(), capabilities(card));
    object.insert(
        "modified_at".to_string(),
        Value::String(
            extra_str(card, "modified_at")
                .map(str::to_string)
                .unwrap_or_else(|| timestamp(default_created(card.created))),
        ),
    );
    for key in [
        "license",
        "modelfile",
        "parameters",
        "template",
        "model_info",
    ] {
        if let Some(value) = extra_value(card, key) {
            object.insert(key.to_string(), value.clone());
        }
    }
    Value::Object(object)
}

fn capabilities(card: &ModelCard) -> Value {
    let capabilities = card.capabilities;
    let mut names = Vec::new();
    if capabilities.chat {
        names.push("completion");
    }
    if capabilities.embeddings {
        names.push("embedding");
    }
    if capabilities.tools {
        names.push("tools");
    }
    if capabilities.vision {
        names.push("vision");
    }
    if capabilities.reasoning {
        names.push("thinking");
    }
    json!(names)
}

fn details_value(card: &ModelCard) -> Value {
    let details = extra_value(card, "details").and_then(Value::as_object);
    let text = |key: &str| {
        details
            .and_then(|details| details.get(key))
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_string()
    };
    let families = details
        .and_then(|details| details.get("families"))
        .and_then(Value::as_array)
        .map(|values| {
            values
                .iter()
                .filter_map(Value::as_str)
                .map(str::to_string)
                .collect::<Vec<_>>()
        })
        .unwrap_or_default();
    json!({
        "parent_model": text("parent_model"),
        "format": text("format"),
        "family": text("family"),
        "families": families,
        "parameter_size": text("parameter_size"),
        "quantization_level": text("quantization_level"),
    })
}

fn extra_value<'a>(card: &'a ModelCard, key: &str) -> Option<&'a Value> {
    card.extra
        .get("ollama")
        .and_then(Value::as_object)
        .and_then(|ollama| ollama.get(key))
        .or_else(|| card.extra.get(key))
}

fn extra_str<'a>(card: &'a ModelCard, key: &str) -> Option<&'a str> {
    extra_value(card, key).and_then(Value::as_str)
}

fn extra_u64(card: &ModelCard, key: &str) -> Option<u64> {
    extra_value(card, key).and_then(Value::as_u64)
}

// ---------------------------------------------------------------------------
// Response encoding
// ---------------------------------------------------------------------------

/// Encode a canonical non-streaming chat response.
pub fn chat_response(response: &ChatResponse) -> Value {
    let choice = response.choices.first();
    let (prompt_eval_count, eval_count) = usage_counts(response.usage.as_ref());

    let mut message = Map::new();
    message.insert("role".to_string(), json!("assistant"));
    message.insert(
        "content".to_string(),
        json!(
            choice
                .map(|choice| message_text(&choice.message))
                .unwrap_or_default()
        ),
    );
    if let Some(choice) = choice {
        if let Some(thinking) = choice
            .message
            .reasoning
            .as_deref()
            .filter(|thinking| !thinking.is_empty())
        {
            message.insert("thinking".to_string(), json!(thinking));
        }
        if let Some(tool_calls) = choice
            .message
            .tool_calls
            .as_deref()
            .filter(|calls| !calls.is_empty())
        {
            message.insert("tool_calls".to_string(), tool_calls_value(tool_calls));
        }
    }

    let mut object = json!({
        "model": response.model,
        "created_at": timestamp(default_created(response.created)),
        "message": Value::Object(message),
        "done": true,
        "done_reason": done_reason(choice.and_then(|choice| choice.finish_reason)),
        "prompt_eval_count": prompt_eval_count,
        "eval_count": eval_count,
    });
    if let Some(object) = object.as_object_mut() {
        insert_metrics(object, response.usage.as_ref());
    }
    object
}

/// Encode a canonical non-streaming generate response.
///
/// `raw` suppresses `context`, matching native Ollama: raw mode cannot carry a
/// previous context and does not return one.
pub fn generate_response(response: &ChatResponse, raw: bool) -> Value {
    let choice = response.choices.first();
    let (prompt_eval_count, eval_count) = usage_counts(response.usage.as_ref());
    let mut object = Map::new();
    object.insert("model".to_string(), json!(response.model));
    object.insert(
        "created_at".to_string(),
        json!(timestamp(default_created(response.created))),
    );
    object.insert(
        "response".to_string(),
        json!(
            choice
                .map(|choice| message_text(&choice.message))
                .unwrap_or_default()
        ),
    );
    if let Some(thinking) = choice
        .and_then(|choice| choice.message.reasoning.as_deref())
        .filter(|thinking| !thinking.is_empty())
    {
        object.insert("thinking".to_string(), json!(thinking));
    }
    object.insert("done".to_string(), json!(true));
    object.insert(
        "done_reason".to_string(),
        json!(done_reason(choice.and_then(|choice| choice.finish_reason))),
    );
    object.insert("prompt_eval_count".to_string(), json!(prompt_eval_count));
    object.insert("eval_count".to_string(), json!(eval_count));
    if !raw && let Some(context) = ollama_context(&response.metadata) {
        object.insert("context".to_string(), context);
    }
    insert_metrics(&mut object, response.usage.as_ref());
    Value::Object(object)
}

/// Encode a canonical embeddings response as `POST /api/embed`.
pub fn embed_response(response: &EmbeddingResponse) -> Value {
    let embeddings: Vec<Vec<f32>> = response
        .data
        .iter()
        .map(|item| item.embedding.as_floats().unwrap_or_default())
        .collect();
    let (prompt_eval_count, _) = usage_counts(response.usage.as_ref());
    json!({
        "model": response.model,
        "embeddings": embeddings,
        "prompt_eval_count": prompt_eval_count,
    })
}

/// Encode the first embedding as the legacy `POST /api/embeddings` response.
pub fn legacy_embedding_response(response: &EmbeddingResponse) -> Value {
    let embedding = response
        .data
        .first()
        .and_then(|item| item.embedding.as_floats())
        .unwrap_or_default();
    json!({"embedding": embedding})
}

/// Ollama errors are a single `error` string.
pub fn error_json(error: &ApiError) -> Value {
    json!({"error": error.message})
}

/// Stateful encoder from canonical chat events to Ollama chat NDJSON lines.
pub struct ChatStreamEncoder {
    model: String,
    created: i64,
    usage: Usage,
    finish_reason: Option<FinishReason>,
    tool_calls: BTreeMap<u32, ToolCall>,
    done: bool,
}

impl ChatStreamEncoder {
    pub fn new(model: impl Into<String>) -> Self {
        Self {
            model: model.into(),
            created: default_created(0),
            usage: Usage::default(),
            finish_reason: None,
            tool_calls: BTreeMap::new(),
            done: false,
        }
    }

    /// Encode one canonical event into zero or more NDJSON values.
    pub fn encode(&mut self, event: &ChatEvent) -> Vec<Value> {
        match event {
            ChatEvent::Start { model, created, .. } => {
                self.model = model.clone();
                self.created = default_created(*created);
                Vec::new()
            }
            ChatEvent::Delta { delta, .. } => {
                self.absorb_tool_calls(delta);
                if delta
                    .content
                    .as_deref()
                    .is_some_and(|content| !content.is_empty())
                    || delta
                        .reasoning
                        .as_deref()
                        .is_some_and(|thinking| !thinking.is_empty())
                {
                    vec![chat_line(
                        &self.model,
                        self.created,
                        delta.content.as_deref().unwrap_or(""),
                        delta.reasoning.as_deref(),
                        None,
                    )]
                } else {
                    Vec::new()
                }
            }
            ChatEvent::Usage(usage) => {
                self.usage.merge(usage);
                Vec::new()
            }
            ChatEvent::Finish { reason, .. } => {
                self.finish_reason = Some(*reason);
                if *reason == FinishReason::ToolCalls {
                    self.pending_tool_line().into_iter().collect()
                } else {
                    Vec::new()
                }
            }
            ChatEvent::Metadata(_) => Vec::new(),
            ChatEvent::Done => {
                let mut lines = Vec::new();
                if let Some(line) = self.pending_tool_line() {
                    lines.push(line);
                }
                lines.push(self.final_line());
                self.done = true;
                lines
            }
        }
    }

    /// Emit the closing line when the stream ended without `ChatEvent::Done`.
    pub fn finish(&mut self) -> Vec<Value> {
        if self.done {
            return Vec::new();
        }
        let mut lines = Vec::new();
        if let Some(line) = self.pending_tool_line() {
            lines.push(line);
        }
        lines.push(self.final_line());
        self.done = true;
        lines
    }

    fn absorb_tool_calls(&mut self, delta: &crate::types::ChatDelta) {
        for delta in delta.tool_calls.iter().flatten() {
            let entry = self.tool_calls.entry(delta.index).or_default();
            if let Some(id) = &delta.id {
                entry.id = id.clone();
            }
            if let Some(kind) = &delta.kind {
                entry.kind = kind.clone();
            }
            if let Some(function) = &delta.function {
                if let Some(name) = &function.name {
                    entry.function.name.push_str(name);
                }
                if let Some(arguments) = &function.arguments {
                    entry.function.arguments.push_str(arguments);
                }
            }
        }
    }

    fn pending_tool_line(&mut self) -> Option<Value> {
        let calls: Vec<ToolCall> = self
            .tool_calls
            .values()
            .filter(|call| !call.function.name.is_empty() || !call.id.is_empty())
            .cloned()
            .collect();
        if calls.is_empty() {
            self.tool_calls.clear();
            return None;
        }
        self.tool_calls.clear();
        Some(chat_line(
            &self.model,
            self.created,
            "",
            None,
            Some(tool_calls_value(&calls)),
        ))
    }

    fn final_line(&self) -> Value {
        let (prompt_eval_count, eval_count) = usage_counts(Some(&self.usage));
        let mut object = json!({
            "model": self.model,
            "created_at": timestamp(self.created),
            "message": {"role": "assistant", "content": ""},
            "done": true,
            "done_reason": done_reason(self.finish_reason),
            "prompt_eval_count": prompt_eval_count,
            "eval_count": eval_count,
        });
        if let Some(object) = object.as_object_mut() {
            insert_metrics(object, Some(&self.usage));
        }
        object
    }
}

/// Stateful encoder from canonical chat events to Ollama generate NDJSON lines.
pub struct GenerateStreamEncoder {
    model: String,
    created: i64,
    usage: Usage,
    finish_reason: Option<FinishReason>,
    metadata: Map<String, Value>,
    raw: bool,
    done: bool,
}

impl GenerateStreamEncoder {
    pub fn new(model: impl Into<String>, raw: bool) -> Self {
        Self {
            model: model.into(),
            created: default_created(0),
            usage: Usage::default(),
            finish_reason: None,
            metadata: Map::new(),
            raw,
            done: false,
        }
    }

    /// Encode one canonical event into zero or more NDJSON values.
    pub fn encode(&mut self, event: &ChatEvent) -> Vec<Value> {
        match event {
            ChatEvent::Start { model, created, .. } => {
                self.model = model.clone();
                self.created = default_created(*created);
                Vec::new()
            }
            ChatEvent::Delta { delta, .. } => {
                let content = delta.content.as_deref().unwrap_or("");
                let thinking = delta.reasoning.as_deref().unwrap_or("");
                if content.is_empty() && thinking.is_empty() {
                    return Vec::new();
                }
                vec![generate_line(&self.model, self.created, content, thinking)]
            }
            ChatEvent::Usage(usage) => {
                self.usage.merge(usage);
                Vec::new()
            }
            ChatEvent::Finish { reason, .. } => {
                self.finish_reason = Some(*reason);
                Vec::new()
            }
            ChatEvent::Metadata(metadata) => {
                self.metadata.extend(metadata.clone());
                Vec::new()
            }
            ChatEvent::Done => {
                self.done = true;
                vec![self.final_line()]
            }
        }
    }

    /// Emit the closing line when the stream ended without `ChatEvent::Done`.
    pub fn finish(&mut self) -> Vec<Value> {
        if self.done {
            return Vec::new();
        }
        self.done = true;
        vec![self.final_line()]
    }

    fn final_line(&self) -> Value {
        let (prompt_eval_count, eval_count) = usage_counts(Some(&self.usage));
        let mut object = json!({
            "model": self.model,
            "created_at": timestamp(self.created),
            "response": "",
            "done": true,
            "done_reason": done_reason(self.finish_reason),
            "prompt_eval_count": prompt_eval_count,
            "eval_count": eval_count,
        });
        if let Some(object) = object.as_object_mut() {
            if !self.raw
                && let Some(context) = ollama_context(&self.metadata)
            {
                object.insert("context".to_string(), context);
            }
            insert_metrics(object, Some(&self.usage));
        }
        object
    }
}

fn chat_line(
    model: &str,
    created: i64,
    content: &str,
    thinking: Option<&str>,
    tool_calls: Option<Value>,
) -> Value {
    let mut message = Map::new();
    message.insert("role".to_string(), json!("assistant"));
    message.insert("content".to_string(), json!(content));
    if let Some(thinking) = thinking.filter(|thinking| !thinking.is_empty()) {
        message.insert("thinking".to_string(), json!(thinking));
    }
    if let Some(tool_calls) = tool_calls {
        message.insert("tool_calls".to_string(), tool_calls);
    }
    json!({
        "model": model,
        "created_at": timestamp(created),
        "message": Value::Object(message),
        "done": false,
    })
}

fn generate_line(model: &str, created: i64, content: &str, thinking: &str) -> Value {
    let mut object = Map::new();
    object.insert("model".to_string(), json!(model));
    object.insert("created_at".to_string(), json!(timestamp(created)));
    object.insert("response".to_string(), json!(content));
    if !thinking.is_empty() {
        object.insert("thinking".to_string(), json!(thinking));
    }
    object.insert("done".to_string(), json!(false));
    Value::Object(object)
}

fn tool_calls_value(calls: &[ToolCall]) -> Value {
    Value::Array(
        calls
            .iter()
            .map(|call| {
                json!({
                    "function": {
                        "name": call.function.name,
                        "arguments": parse_arguments(&call.function.arguments),
                    }
                })
            })
            .collect(),
    )
}

fn parse_arguments(arguments: &str) -> Value {
    if arguments.trim().is_empty() {
        return json!({});
    }
    serde_json::from_str(arguments).unwrap_or_else(|_| json!({}))
}

fn message_text(message: &Message) -> String {
    match &message.content {
        Some(MessageContent::Text(text)) => text.clone(),
        Some(MessageContent::Parts(parts)) => parts
            .iter()
            .filter_map(|part| match part {
                ContentPart::Text { text } => Some(text.as_str()),
                _ => None,
            })
            .collect(),
        None => String::new(),
    }
}

fn done_reason(reason: Option<FinishReason>) -> &'static str {
    match reason {
        Some(FinishReason::Length) => "length",
        Some(FinishReason::Stop)
        | Some(FinishReason::ToolCalls)
        | Some(FinishReason::ContentFilter)
        | Some(FinishReason::Error)
        | None => "stop",
    }
}

fn usage_counts(usage: Option<&Usage>) -> (u32, u32) {
    usage
        .map(|usage| (usage.prompt_tokens, usage.completion_tokens))
        .unwrap_or((0, 0))
}

/// Copy the Ollama metrics an engine reported through `Usage::extra["ollama"]`
/// and `prompt_tokens_details.cached_tokens` onto a wire object.
fn insert_metrics(object: &mut Map<String, Value>, usage: Option<&Usage>) {
    let Some(usage) = usage else {
        return;
    };
    if let Some(ollama) = usage.extra.get("ollama").and_then(Value::as_object) {
        for key in [
            "total_duration",
            "load_duration",
            "prompt_eval_duration",
            "eval_duration",
        ] {
            if let Some(value) = ollama.get(key) {
                object.insert(key.to_string(), value.clone());
            }
        }
    }
    if let Some(cached) = usage
        .prompt_tokens_details
        .as_ref()
        .and_then(|details| details.cached_tokens)
    {
        object.insert("prompt_eval_cached_count".to_string(), json!(cached));
    }
}

/// The `context` token ids an engine reported under `metadata["ollama"]`.
fn ollama_context(metadata: &Map<String, Value>) -> Option<Value> {
    metadata
        .get("ollama")
        .and_then(Value::as_object)
        .and_then(|ollama| ollama.get("context"))
        .cloned()
}

fn default_created(created: i64) -> i64 {
    if created > 0 {
        created
    } else {
        crate::types::unix_now()
    }
}

/// Format a Unix timestamp as a UTC RFC 3339 string.
fn timestamp(seconds: i64) -> String {
    let days = seconds.div_euclid(86_400);
    let seconds_of_day = seconds.rem_euclid(86_400);
    let (year, month, day) = civil_from_days(days);
    let hour = seconds_of_day / 3_600;
    let minute = (seconds_of_day % 3_600) / 60;
    let second = seconds_of_day % 60;
    format!("{year:04}-{month:02}-{day:02}T{hour:02}:{minute:02}:{second:02}Z")
}

/// Howard Hinnant's `civil_from_days`, with day zero at 1970-01-01.
fn civil_from_days(days: i64) -> (i64, u32, u32) {
    let z = days + 719_468;
    let era = if z >= 0 { z } else { z - 146_096 } / 146_097;
    let day_of_era = (z - era * 146_097) as u64;
    let year_of_era =
        (day_of_era - day_of_era / 1_460 + day_of_era / 36_524 - day_of_era / 146_096) / 365;
    let year = year_of_era as i64 + era * 400;
    let day_of_year = day_of_era - (365 * year_of_era + year_of_era / 4 - year_of_era / 100);
    let month_prime = (5 * day_of_year + 2) / 153;
    let day = (day_of_year - (153 * month_prime + 2) / 5 + 1) as u32;
    let month = if month_prime < 10 {
        month_prime + 3
    } else {
        month_prime - 9
    } as u32;
    (if month <= 2 { year + 1 } else { year }, month, day)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn timestamps_are_rfc3339() {
        assert_eq!(timestamp(0), "1970-01-01T00:00:00Z");
        assert_eq!(timestamp(1_767_225_600), "2026-01-01T00:00:00Z");
    }

    #[test]
    fn data_urls_round_trip_to_base64() {
        let base64 = image_url_to_base64("data:image/png;base64,aGVsbG8=").unwrap();
        assert_eq!(base64, "aGVsbG8=");
        assert_eq!(image_to_data_url(&base64), "data:image/png;base64,aGVsbG8=");
    }

    #[test]
    fn remote_image_urls_are_rejected() {
        let error = image_url_to_base64("https://example.com/cat.png").unwrap_err();
        assert_eq!(error.status, 400);
        assert!(error.message.contains("remote image URLs"));
    }

    #[test]
    fn generate_raw_is_carried_and_conflicts_are_rejected() {
        let request =
            decode_generate_request(br#"{"model":"m","prompt":"[INST] hi [/INST]","raw":true}"#)
                .unwrap();
        assert!(request.raw_prompt);
        assert_eq!(request.messages.len(), 1);

        for body in [
            br#"{"model":"m","prompt":"hi","raw":true,"system":"s"}"#.as_slice(),
            br#"{"model":"m","prompt":"hi","raw":true,"template":"t"}"#.as_slice(),
            br#"{"model":"m","prompt":"hi","raw":true,"context":[1]}"#.as_slice(),
        ] {
            let error = decode_generate_request(body).unwrap_err();
            assert_eq!(error.status, 400);
            assert!(error.message.contains("raw mode"));
        }
    }

    #[test]
    fn options_num_ctx_is_carried_for_chat_generate_and_embeddings() {
        let chat =
            decode_chat_request(br#"{"model":"m","messages":[],"options":{"num_ctx":8192}}"#)
                .unwrap();
        assert_eq!(chat.num_ctx, Some(8192));

        let generate =
            decode_generate_request(br#"{"model":"m","prompt":"hi","options":{"num_ctx":4096}}"#)
                .unwrap();
        assert_eq!(generate.num_ctx, Some(4096));

        let embed =
            decode_embed_request(br#"{"model":"m","input":"hi","options":{"num_ctx":2048}}"#)
                .unwrap();
        assert_eq!(embed.num_ctx, Some(2048));

        let legacy = decode_legacy_embedding_request(
            br#"{"model":"m","prompt":"hi","options":{"num_ctx":1024}}"#,
        )
        .unwrap();
        assert_eq!(legacy.num_ctx, Some(1024));
    }

    #[test]
    fn non_positive_num_ctx_is_ignored() {
        for value in ["0", "-1"] {
            let body = format!(r#"{{"model":"m","messages":[],"options":{{"num_ctx":{value}}}}}"#);
            let request = decode_chat_request(body.as_bytes()).unwrap();
            assert_eq!(request.num_ctx, None);
        }
    }

    #[test]
    fn num_ctx_is_not_serialized() {
        let request = ChatRequest {
            num_ctx: Some(8192),
            ..ChatRequest::default()
        };
        let value = serde_json::to_value(&request).unwrap();
        assert!(value.get("num_ctx").is_none());

        let request = EmbeddingRequest {
            num_ctx: Some(8192),
            ..EmbeddingRequest::default()
        };
        let value = serde_json::to_value(&request).unwrap();
        assert!(value.get("num_ctx").is_none());
    }

    #[test]
    fn tags_and_show_read_ollama_metadata_from_extras() {
        let mut card = ModelCard::new("llama3");
        card.extra.insert(
            "ollama".to_string(),
            json!({
                "name": "llama3:latest",
                "model": "llama3:latest",
                "modified_at": "2026-01-01T00:00:00Z",
                "size": 4_000_000_000_u64,
                "digest": "sha256:abc",
                "details": {
                    "family": "llama",
                    "families": ["llama"],
                    "parameter_size": "8B",
                    "quantization_level": "Q4_0"
                }
            }),
        );

        let list = model_list(std::slice::from_ref(&card));
        let model = &list["models"][0];
        assert_eq!(model["name"], "llama3:latest");
        assert_eq!(model["model"], "llama3:latest");
        assert_eq!(model["size"], 4_000_000_000_u64);
        assert_eq!(model["digest"], "sha256:abc");
        assert_eq!(model["details"]["family"], "llama");
        assert_eq!(model["details"]["families"], json!(["llama"]));
        assert_eq!(model["details"]["parameter_size"], "8B");
        assert_eq!(model["details"]["quantization_level"], "Q4_0");

        let show = show(&card);
        assert_eq!(show["details"]["family"], "llama");
        assert_eq!(show["modified_at"], "2026-01-01T00:00:00Z");
    }
}
