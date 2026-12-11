//! Anthropic Messages dialect.
//!
//! Anthropic requests are decoded into the canonical OpenAI/OpenRouter-shaped
//! [`ChatRequest`], and canonical responses and streams are projected back onto
//! the Anthropic Messages wire format.
//!
//! The mapping is intentionally lossy only where the canonical model has no
//! equivalent: base64 images become data URLs, tool blocks move onto message
//! fields, and unknown top-level request fields are kept in
//! [`ChatRequest::extra`] for passthrough.

use base64::Engine as _;
use serde::Deserialize;
use serde_json::{Map, Value, json};

use crate::error::{ApiError, ErrorKind};
use crate::types::{
    ChatEvent, ChatRequest, ChatResponse, ContentPart, FilePart, FinishReason, FunctionCall,
    FunctionDefinition, ImageUrl, Message, MessageContent, Role, StopSequences, Tool, ToolCall,
    ToolCallDelta, ToolChoice, ToolChoiceFunction, ToolChoiceFunctionName, Usage,
};

// ---------------------------------------------------------------------------
// Request decoding
// ---------------------------------------------------------------------------

#[derive(Debug, Deserialize)]
struct MessagesRequest {
    model: String,
    #[serde(default)]
    max_tokens: Option<u32>,
    #[serde(default)]
    messages: Vec<AnthropicMessage>,
    #[serde(default)]
    system: Option<SystemPrompt>,
    #[serde(default)]
    temperature: Option<f32>,
    #[serde(default)]
    top_p: Option<f32>,
    #[serde(default)]
    top_k: Option<u32>,
    #[serde(default)]
    stop_sequences: Option<Vec<String>>,
    #[serde(default)]
    stream: Option<bool>,
    #[serde(default)]
    metadata: Option<Value>,
    #[serde(default)]
    tools: Option<Vec<AnthropicTool>>,
    #[serde(default)]
    tool_choice: Option<AnthropicToolChoice>,
    #[serde(flatten)]
    extra: Map<String, Value>,
}

#[derive(Debug, Deserialize)]
#[serde(untagged)]
enum SystemPrompt {
    Text(String),
    Blocks(Vec<SystemBlock>),
}

#[derive(Debug, Deserialize)]
struct SystemBlock {
    #[serde(rename = "type")]
    kind: String,
    #[serde(default)]
    text: Option<String>,
}

#[derive(Debug, Deserialize)]
struct AnthropicMessage {
    role: String,
    #[serde(default)]
    content: Option<AnthropicContent>,
}

#[derive(Debug, Deserialize)]
#[serde(untagged)]
enum AnthropicContent {
    Text(String),
    Blocks(Vec<Value>),
}

#[derive(Debug, Deserialize)]
struct AnthropicTool {
    #[serde(rename = "type", default)]
    kind: Option<String>,
    name: String,
    #[serde(default)]
    description: Option<String>,
    #[serde(default)]
    input_schema: Option<Value>,
    #[serde(flatten)]
    extra: Map<String, Value>,
}

#[derive(Debug, Deserialize)]
struct AnthropicToolChoice {
    #[serde(rename = "type")]
    kind: String,
    #[serde(default)]
    name: Option<String>,
    #[serde(default)]
    disable_parallel_tool_use: Option<bool>,
}

/// Decode an Anthropic Messages request body into the canonical request.
pub fn decode_request(body: &[u8]) -> Result<ChatRequest, ApiError> {
    let raw: MessagesRequest = serde_json::from_slice(body)
        .map_err(|error| ApiError::invalid_request(format!("invalid JSON body: {error}")))?;

    let max_tokens = raw.max_tokens.ok_or_else(|| {
        ApiError::invalid_request("max_tokens is required").with_param("max_tokens")
    })?;

    let mut messages = Vec::with_capacity(raw.messages.len() + 1);
    if let Some(system) = raw.system {
        messages.push(system_message(system)?);
    }
    for (index, message) in raw.messages.into_iter().enumerate() {
        messages.extend(decode_message(message, index)?);
    }

    let tools = raw.tools.and_then(|tools| {
        let tools: Vec<Tool> = tools.into_iter().map(decode_tool).collect();
        (!tools.is_empty()).then_some(tools)
    });
    let (tool_choice, parallel_tool_calls) = decode_tool_choice(raw.tool_choice)?;

    Ok(ChatRequest {
        model: raw.model,
        messages,
        max_tokens: Some(max_tokens),
        temperature: raw.temperature,
        top_p: raw.top_p,
        top_k: raw.top_k,
        stop: decode_stop(raw.stop_sequences),
        stream: raw.stream,
        tools,
        tool_choice,
        parallel_tool_calls,
        metadata: raw.metadata,
        extra: raw.extra,
        ..ChatRequest::default()
    })
}

fn decode_stop(sequences: Option<Vec<String>>) -> Option<StopSequences> {
    let mut sequences = sequences?;
    match sequences.len() {
        0 => None,
        1 => Some(StopSequences::One(sequences.remove(0))),
        _ => Some(StopSequences::Many(sequences)),
    }
}

fn system_message(prompt: SystemPrompt) -> Result<Message, ApiError> {
    match prompt {
        SystemPrompt::Text(text) => Ok(Message::system(text)),
        SystemPrompt::Blocks(blocks) => {
            let mut texts = Vec::with_capacity(blocks.len());
            for (index, block) in blocks.into_iter().enumerate() {
                let path = format!("system[{index}]");
                if block.kind != "text" {
                    return Err(ApiError::invalid_request(format!(
                        "{path}.type {kind:?} is not supported in a system prompt",
                        kind = block.kind
                    ))
                    .with_param(format!("{path}.type")));
                }
                let text = block.text.ok_or_else(|| {
                    ApiError::invalid_request(format!("{path}.text is required"))
                        .with_param(format!("{path}.text"))
                })?;
                texts.push(text);
            }
            Ok(Message::system(texts.join("\n\n")))
        }
    }
}

fn decode_message(message: AnthropicMessage, index: usize) -> Result<Vec<Message>, ApiError> {
    let path = format!("messages[{index}]");
    let role = match message.role.as_str() {
        "user" => Role::User,
        "assistant" => Role::Assistant,
        other => {
            return Err(ApiError::invalid_request(format!(
                "{path}.role must be \"user\" or \"assistant\", got {other:?}"
            ))
            .with_param(format!("{path}.role")));
        }
    };

    let Some(content) = message.content else {
        return Ok(vec![Message {
            role,
            content: None,
            ..Message::default()
        }]);
    };

    match content {
        AnthropicContent::Text(text) => Ok(vec![Message::new(role, text)]),
        AnthropicContent::Blocks(blocks) => match role {
            Role::Assistant => Ok(vec![decode_assistant_blocks(blocks, &path)?]),
            Role::User => decode_user_blocks(blocks, &path),
            _ => unreachable!("message roles are limited to user and assistant"),
        },
    }
}

fn decode_assistant_blocks(blocks: Vec<Value>, path: &str) -> Result<Message, ApiError> {
    let mut parts = Vec::new();
    let mut tool_calls = Vec::new();
    for (index, block) in blocks.iter().enumerate() {
        let block_path = format!("{path}.content[{index}]");
        if block_type(block, &block_path)? == "tool_use" {
            tool_calls.push(decode_tool_use(block, &block_path)?);
        } else {
            parts.push(decode_part(block, &block_path)?);
        }
    }

    Ok(Message {
        role: Role::Assistant,
        content: parts_to_content(parts),
        tool_calls: (!tool_calls.is_empty()).then_some(tool_calls),
        ..Message::default()
    })
}

fn decode_user_blocks(blocks: Vec<Value>, path: &str) -> Result<Vec<Message>, ApiError> {
    let mut messages = Vec::new();
    let mut pending = Vec::new();
    for (index, block) in blocks.iter().enumerate() {
        let block_path = format!("{path}.content[{index}]");
        if block_type(block, &block_path)? == "tool_result" {
            flush_user_parts(&mut messages, &mut pending);
            messages.push(decode_tool_result(block, &block_path)?);
        } else {
            pending.push(decode_part(block, &block_path)?);
        }
    }
    flush_user_parts(&mut messages, &mut pending);
    if messages.is_empty() {
        messages.push(Message {
            role: Role::User,
            content: None,
            ..Message::default()
        });
    }
    Ok(messages)
}

fn flush_user_parts(messages: &mut Vec<Message>, parts: &mut Vec<ContentPart>) {
    if parts.is_empty() {
        return;
    }
    messages.push(Message {
        role: Role::User,
        content: parts_to_content(std::mem::take(parts)),
        ..Message::default()
    });
}

fn parts_to_content(parts: Vec<ContentPart>) -> Option<MessageContent> {
    if parts.is_empty() {
        return None;
    }
    if let [ContentPart::Text { text }] = parts.as_slice() {
        return Some(MessageContent::Text(text.clone()));
    }
    Some(MessageContent::Parts(parts))
}

fn decode_part(block: &Value, path: &str) -> Result<ContentPart, ApiError> {
    match block_type(block, path)? {
        "text" => Ok(ContentPart::Text {
            text: required_str(block, "text", path)?.to_string(),
        }),
        "image" => decode_image(block, path),
        "document" => decode_document(block, path),
        "thinking" => Ok(ContentPart::Reasoning {
            text: required_str(block, "thinking", path)?.to_string(),
            signature: block
                .get("signature")
                .and_then(Value::as_str)
                .map(str::to_string),
        }),
        "redacted_thinking" => Ok(ContentPart::Reasoning {
            text: String::new(),
            signature: Some(required_str(block, "data", path)?.to_string()),
        }),
        other => Err(unsupported_block(path, other)),
    }
}

fn decode_image(block: &Value, path: &str) -> Result<ContentPart, ApiError> {
    let source = block.get("source").ok_or_else(|| missing(path, "source"))?;
    let source_path = format!("{path}.source");
    let url = match required_str(source, "type", &source_path)? {
        "base64" => {
            let media_type = required_str(source, "media_type", &source_path)?;
            let data = required_str(source, "data", &source_path)?;
            format!("data:{media_type};base64,{data}")
        }
        "url" => required_str(source, "url", &source_path)?.to_string(),
        other => {
            return Err(ApiError::invalid_request(format!(
                "{source_path}.type {other:?} is not a supported image source"
            ))
            .with_param(format!("{source_path}.type")));
        }
    };
    Ok(ContentPart::ImageUrl {
        image_url: ImageUrl { url, detail: None },
    })
}

fn decode_document(block: &Value, path: &str) -> Result<ContentPart, ApiError> {
    let source = block.get("source").ok_or_else(|| missing(path, "source"))?;
    let source_path = format!("{path}.source");
    let title = block
        .get("title")
        .and_then(Value::as_str)
        .map(str::to_string);

    let (file_id, filename, file_data) = match required_str(source, "type", &source_path)? {
        "base64" => {
            let media_type = required_str(source, "media_type", &source_path)?;
            let data = required_str(source, "data", &source_path)?;
            (
                None,
                Some(title.unwrap_or_else(|| "document".to_string())),
                Some(format!("data:{media_type};base64,{data}")),
            )
        }
        "text" => {
            let data = required_str(source, "data", &source_path)?;
            let media_type = source
                .get("media_type")
                .and_then(Value::as_str)
                .unwrap_or("text/plain");
            let encoded = base64::engine::general_purpose::STANDARD.encode(data);
            (
                None,
                Some(title.unwrap_or_else(|| "document.txt".to_string())),
                Some(format!("data:{media_type};base64,{encoded}")),
            )
        }
        "url" => (
            Some(required_str(source, "url", &source_path)?.to_string()),
            title,
            None,
        ),
        "file" => (
            Some(required_str(source, "file_id", &source_path)?.to_string()),
            title,
            None,
        ),
        other => {
            return Err(ApiError::invalid_request(format!(
                "{source_path}.type {other:?} is not a supported document source"
            ))
            .with_param(format!("{source_path}.type")));
        }
    };

    Ok(ContentPart::File {
        file: FilePart {
            file_id,
            filename,
            file_data,
        },
    })
}

fn decode_tool_use(block: &Value, path: &str) -> Result<ToolCall, ApiError> {
    let id = required_str(block, "id", path)?.to_string();
    let name = required_str(block, "name", path)?.to_string();
    let input = block.get("input").cloned().unwrap_or_else(|| json!({}));
    let arguments = serde_json::to_string(&input).map_err(|error| {
        ApiError::invalid_request(format!("{path}.input is not valid JSON: {error}"))
            .with_param(format!("{path}.input"))
    })?;
    Ok(ToolCall {
        id,
        kind: "function".to_string(),
        function: FunctionCall {
            name,
            arguments,
            extra: Map::new(),
        },
        extra: Map::new(),
    })
}

fn decode_tool_result(block: &Value, path: &str) -> Result<Message, ApiError> {
    let tool_call_id = required_str(block, "tool_use_id", path)?.to_string();
    let content = match block.get("content") {
        None | Some(Value::Null) => None,
        Some(Value::String(text)) => Some(MessageContent::Text(text.clone())),
        Some(Value::Array(blocks)) => {
            let mut parts = Vec::with_capacity(blocks.len());
            for (index, nested) in blocks.iter().enumerate() {
                parts.push(decode_part(nested, &format!("{path}.content[{index}]"))?);
            }
            parts_to_content(parts)
        }
        Some(_) => {
            return Err(ApiError::invalid_request(format!(
                "{path}.content must be a string or an array of blocks"
            ))
            .with_param(format!("{path}.content")));
        }
    };

    let mut message = Message {
        role: Role::Tool,
        content,
        tool_call_id: Some(tool_call_id),
        ..Message::default()
    };
    if let Some(is_error) = block.get("is_error").and_then(Value::as_bool) {
        message
            .extra
            .insert("is_error".to_string(), Value::Bool(is_error));
    }
    Ok(message)
}

fn decode_tool(tool: AnthropicTool) -> Tool {
    let mut extra = tool.extra;
    // Server tools declare a concrete type instead of `custom`; keep that
    // marker so a same-dialect passthrough does not lose it.
    if let Some(kind) = tool.kind
        && kind != "custom"
    {
        extra.insert("type".to_string(), Value::String(kind));
    }
    Tool {
        kind: "function".to_string(),
        function: FunctionDefinition {
            name: tool.name,
            description: tool.description,
            parameters: tool.input_schema,
            strict: None,
            extra,
        },
    }
}

fn decode_tool_choice(
    choice: Option<AnthropicToolChoice>,
) -> Result<(Option<ToolChoice>, Option<bool>), ApiError> {
    let Some(choice) = choice else {
        return Ok((None, None));
    };
    let parallel_tool_calls = choice.disable_parallel_tool_use.map(|disabled| !disabled);
    let choice = match choice.kind.as_str() {
        "auto" => ToolChoice::Mode("auto".to_string()),
        "any" => ToolChoice::Mode("required".to_string()),
        "none" => ToolChoice::Mode("none".to_string()),
        "tool" => {
            let name = choice.name.ok_or_else(|| {
                ApiError::invalid_request("tool_choice.name is required for type \"tool\"")
                    .with_param("tool_choice.name")
            })?;
            ToolChoice::Function(ToolChoiceFunction {
                kind: "function".to_string(),
                function: ToolChoiceFunctionName { name },
            })
        }
        other => {
            return Err(ApiError::invalid_request(format!(
                "unsupported tool_choice.type {other:?}"
            ))
            .with_param("tool_choice.type"));
        }
    };
    Ok((Some(choice), parallel_tool_calls))
}

fn block_type<'a>(block: &'a Value, path: &str) -> Result<&'a str, ApiError> {
    block
        .get("type")
        .and_then(Value::as_str)
        .ok_or_else(|| missing(path, "type"))
}

fn required_str<'a>(value: &'a Value, field: &str, path: &str) -> Result<&'a str, ApiError> {
    match value.get(field) {
        Some(Value::String(text)) => Ok(text),
        Some(_) => Err(
            ApiError::invalid_request(format!("{path}.{field} must be a string"))
                .with_param(format!("{path}.{field}")),
        ),
        None => Err(missing(path, field)),
    }
}

fn missing(path: &str, field: &str) -> ApiError {
    ApiError::invalid_request(format!("{path}.{field} is required"))
        .with_param(format!("{path}.{field}"))
}

fn unsupported_block(path: &str, kind: &str) -> ApiError {
    ApiError::invalid_request(format!("{path}.type {kind:?} is not supported"))
        .with_param(format!("{path}.type"))
}

// ---------------------------------------------------------------------------
// Response encoding
// ---------------------------------------------------------------------------

/// Encode a canonical response as an Anthropic Messages response.
pub fn response_json(response: &ChatResponse) -> Value {
    let mut content = Vec::new();
    let mut stop_reason = Value::Null;

    if let Some(choice) = response.choices.first() {
        if let Some(message_content) = &choice.message.content {
            match message_content {
                MessageContent::Text(text) => content.push(json!({
                    "type": "text",
                    "text": text,
                })),
                MessageContent::Parts(parts) => {
                    for part in parts {
                        if let ContentPart::Text { text } = part {
                            content.push(json!({
                                "type": "text",
                                "text": text,
                            }));
                        }
                    }
                }
            }
        }
        if let Some(tool_calls) = &choice.message.tool_calls {
            for call in tool_calls {
                content.push(json!({
                    "type": "tool_use",
                    "id": call.id,
                    "name": call.function.name,
                    "input": tool_input(&call.function.arguments),
                }));
            }
        }
        stop_reason = choice
            .finish_reason
            .map(|reason| json!(stop_reason_name(reason)))
            .unwrap_or(Value::Null);
    }

    let usage = response.usage.as_ref();
    json!({
        "id": response.id,
        "type": "message",
        "role": "assistant",
        "model": response.model,
        "content": content,
        "stop_reason": stop_reason,
        "stop_sequence": Value::Null,
        "usage": {
            "input_tokens": usage.map(|usage| usage.prompt_tokens).unwrap_or(0),
            "output_tokens": usage.map(|usage| usage.completion_tokens).unwrap_or(0),
        },
    })
}

fn stop_reason_name(reason: FinishReason) -> &'static str {
    match reason {
        FinishReason::Stop => "end_turn",
        FinishReason::Length => "max_tokens",
        FinishReason::ToolCalls => "tool_use",
        FinishReason::ContentFilter => "refusal",
        FinishReason::Error => "end_turn",
    }
}

fn tool_input(arguments: &str) -> Value {
    if arguments.trim().is_empty() {
        return json!({});
    }
    serde_json::from_str(arguments).unwrap_or_else(|_| Value::String(arguments.to_string()))
}

/// Encode an error as an Anthropic error envelope.
pub fn error_json(error: &ApiError) -> Value {
    json!({
        "type": "error",
        "error": {
            "type": error_type(error.kind),
            "message": error.message,
        },
    })
}

fn error_type(kind: ErrorKind) -> &'static str {
    match kind {
        ErrorKind::InvalidRequest => "invalid_request_error",
        ErrorKind::Authentication => "authentication_error",
        ErrorKind::PermissionDenied => "permission_error",
        ErrorKind::NotFound => "not_found_error",
        ErrorKind::RateLimit => "rate_limit_error",
        ErrorKind::Overloaded => "overloaded_error",
        ErrorKind::Timeout
        | ErrorKind::Upstream
        | ErrorKind::Unsupported
        | ErrorKind::Cancelled
        | ErrorKind::Internal => "api_error",
    }
}

// ---------------------------------------------------------------------------
// Streaming encoding
// ---------------------------------------------------------------------------

/// One Anthropic SSE frame.
#[derive(Debug, Clone)]
pub struct SseEvent {
    pub name: &'static str,
    pub data: Value,
}

impl SseEvent {
    fn new(name: &'static str, data: Value) -> Self {
        Self { name, data }
    }
}

#[derive(Clone, Copy)]
enum OpenBlock {
    Text { index: u32 },
    Tool { call_index: u32, index: u32 },
}

/// Stateful encoder from canonical chat events to Anthropic SSE events.
///
/// Text is emitted incrementally. Tool calls are emitted as `tool_use` blocks
/// with `input_json_delta` fragments; a tool block is closed when the next
/// block starts, so a text stream is never corrupted by tool bookkeeping.
pub struct StreamEncoder {
    model: String,
    message_id: Option<String>,
    started: bool,
    stopped: bool,
    next_index: u32,
    open: Option<OpenBlock>,
    usage: Usage,
    finish_reason: Option<FinishReason>,
}

impl StreamEncoder {
    pub fn new(model: impl Into<String>) -> Self {
        Self {
            model: model.into(),
            message_id: None,
            started: false,
            stopped: false,
            next_index: 0,
            open: None,
            usage: Usage::default(),
            finish_reason: None,
        }
    }

    /// Encode one canonical event into zero or more Anthropic SSE frames.
    pub fn encode(&mut self, event: &ChatEvent) -> Vec<SseEvent> {
        let mut out = Vec::new();
        match event {
            ChatEvent::Start { id, model, .. } => {
                self.start(&mut out, Some(id), Some(model));
            }
            ChatEvent::Delta { delta, .. } => {
                self.start(&mut out, None, None);
                if let Some(content) = &delta.content
                    && !content.is_empty()
                {
                    let index = self.start_text(&mut out);
                    out.push(SseEvent::new(
                        "content_block_delta",
                        json!({
                            "type": "content_block_delta",
                            "index": index,
                            "delta": {
                                "type": "text_delta",
                                "text": content,
                            },
                        }),
                    ));
                }
                if let Some(tool_calls) = &delta.tool_calls {
                    for call in tool_calls {
                        self.tool_delta(call, &mut out);
                    }
                }
            }
            ChatEvent::Usage(usage) => self.usage.merge(usage),
            ChatEvent::Finish { reason, .. } => {
                self.start(&mut out, None, None);
                self.close_open(&mut out);
                self.finish_reason = Some(*reason);
            }
            ChatEvent::Metadata(_) => {}
            ChatEvent::Done => out.extend(self.finish()),
        }
        out
    }

    /// Emit the closing frames if the stream ended without a `Done` event.
    pub fn finish(&mut self) -> Vec<SseEvent> {
        let mut out = Vec::new();
        if self.stopped {
            return out;
        }
        self.start(&mut out, None, None);
        self.close_open(&mut out);
        self.stopped = true;
        self.usage.normalise();
        let stop_reason = self
            .finish_reason
            .map(stop_reason_name)
            .unwrap_or("end_turn");
        out.push(SseEvent::new(
            "message_delta",
            json!({
                "type": "message_delta",
                "delta": {
                    "stop_reason": stop_reason,
                    "stop_sequence": null,
                },
                "usage": {
                    "output_tokens": self.usage.completion_tokens,
                },
            }),
        ));
        out.push(SseEvent::new(
            "message_stop",
            json!({"type": "message_stop"}),
        ));
        out
    }

    fn start(&mut self, out: &mut Vec<SseEvent>, id: Option<&str>, model: Option<&str>) {
        if self.started {
            return;
        }
        if let Some(id) = id {
            self.message_id = Some(id.to_string());
        }
        if let Some(model) = model {
            self.model = model.to_string();
        }
        self.started = true;
        let id = self
            .message_id
            .clone()
            .unwrap_or_else(|| format!("msg_{}", uuid::Uuid::now_v7().simple()));
        self.message_id = Some(id.clone());
        out.push(SseEvent::new(
            "message_start",
            json!({
                "type": "message_start",
                "message": {
                    "id": id,
                    "type": "message",
                    "role": "assistant",
                    "model": self.model,
                    "content": [],
                    "stop_reason": null,
                    "stop_sequence": null,
                    "usage": {
                        "input_tokens": 0,
                        "output_tokens": 0,
                    },
                },
            }),
        ));
    }

    fn start_text(&mut self, out: &mut Vec<SseEvent>) -> u32 {
        if let Some(OpenBlock::Text { index }) = self.open {
            return index;
        }
        self.close_open(out);
        let index = self.next_index;
        self.next_index = self.next_index.saturating_add(1);
        self.open = Some(OpenBlock::Text { index });
        out.push(SseEvent::new(
            "content_block_start",
            json!({
                "type": "content_block_start",
                "index": index,
                "content_block": {
                    "type": "text",
                    "text": "",
                },
            }),
        ));
        index
    }

    fn tool_delta(&mut self, delta: &ToolCallDelta, out: &mut Vec<SseEvent>) {
        let index = match self.open {
            Some(OpenBlock::Tool { call_index, index }) if call_index == delta.index => index,
            _ => {
                self.close_open(out);
                let index = self.next_index;
                self.next_index = self.next_index.saturating_add(1);
                self.open = Some(OpenBlock::Tool {
                    call_index: delta.index,
                    index,
                });
                let id = delta.id.clone().unwrap_or_default();
                let name = delta
                    .function
                    .as_ref()
                    .and_then(|function| function.name.clone())
                    .unwrap_or_default();
                out.push(SseEvent::new(
                    "content_block_start",
                    json!({
                        "type": "content_block_start",
                        "index": index,
                        "content_block": {
                            "type": "tool_use",
                            "id": id,
                            "name": name,
                            "input": {},
                        },
                    }),
                ));
                index
            }
        };

        if let Some(arguments) = delta
            .function
            .as_ref()
            .and_then(|function| function.arguments.as_ref())
            && !arguments.is_empty()
        {
            out.push(SseEvent::new(
                "content_block_delta",
                json!({
                    "type": "content_block_delta",
                    "index": index,
                    "delta": {
                        "type": "input_json_delta",
                        "partial_json": arguments,
                    },
                }),
            ));
        }
    }

    fn close_open(&mut self, out: &mut Vec<SseEvent>) {
        if let Some(block) = self.open.take() {
            let index = match block {
                OpenBlock::Text { index } | OpenBlock::Tool { index, .. } => index,
            };
            out.push(SseEvent::new(
                "content_block_stop",
                json!({
                    "type": "content_block_stop",
                    "index": index,
                }),
            ));
        }
    }
}
