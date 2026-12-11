//! OpenAI/OpenRouter chat, embeddings and model projections.
//!
//! The canonical types already use the OpenAI wire shape, so this module is
//! mostly SSE encoding plus the small response projections that differ between
//! OpenAI and OpenRouter.

use crate::types::{
    ChatDelta, ChatEvent, ChatRequest, ChatResponse, FinishReason, Message, MessageContent,
    ModelCard, OpenAiModel, Role,
};

/// OpenAI's non-streaming chat response is the canonical response.
pub fn chat_response(response: &ChatResponse) -> serde_json::Value {
    serde_json::to_value(response).unwrap_or_else(|_| serde_json::json!({}))
}

/// OpenAI's minimal model list.
pub fn model_list(models: &[ModelCard]) -> serde_json::Value {
    let data: Vec<OpenAiModel> = models.iter().map(OpenAiModel::from).collect();
    serde_json::json!({"object": "list", "data": data})
}

/// OpenRouter's rich model list.
pub fn openrouter_model_list(models: &[ModelCard]) -> serde_json::Value {
    serde_json::json!({"data": models})
}

/// One OpenAI SSE chunk, or `None` for an event that has no wire form.
pub fn chat_chunk(
    request: &ChatRequest,
    response: &ChatResponse,
    event: &ChatEvent,
) -> Option<serde_json::Value> {
    match event {
        ChatEvent::Start {
            id,
            model,
            created,
            provider,
        } => Some(serde_json::json!({
            "id": id,
            "object": "chat.completion.chunk",
            "created": created,
            "model": model,
            "provider": provider,
            "choices": [{
                "index": 0,
                "delta": {"role": "assistant", "content": ""},
                "finish_reason": null
            }]
        })),
        ChatEvent::Delta { index, delta } => Some(serde_json::json!({
            "id": response.id,
            "object": "chat.completion.chunk",
            "created": response.created,
            "model": response.model,
            "choices": [{
                "index": index,
                "delta": delta_json(delta),
                "finish_reason": null
            }]
        })),
        ChatEvent::Usage(usage) => request.wants_usage().then(|| {
            serde_json::json!({
                "id": response.id,
                "object": "chat.completion.chunk",
                "created": response.created,
                "model": response.model,
                "choices": [],
                "usage": usage
            })
        }),
        ChatEvent::Finish { index, reason } => Some(serde_json::json!({
            "id": response.id,
            "object": "chat.completion.chunk",
            "created": response.created,
            "model": response.model,
            "choices": [{
                "index": index,
                "delta": {},
                "finish_reason": finish_reason(*reason)
            }]
        })),
        ChatEvent::Done => None,
        ChatEvent::Metadata(_) => None,
    }
}

fn finish_reason(reason: FinishReason) -> &'static str {
    match reason {
        FinishReason::Stop => "stop",
        FinishReason::Length => "length",
        FinishReason::ToolCalls => "tool_calls",
        FinishReason::ContentFilter => "content_filter",
        FinishReason::Error => "error",
    }
}

fn delta_json(delta: &ChatDelta) -> serde_json::Value {
    let mut object = serde_json::Map::new();
    if let Some(role) = delta.role {
        object.insert("role".into(), serde_json::json!(role_name(role)));
    }
    if let Some(content) = &delta.content {
        object.insert("content".into(), serde_json::json!(content));
    }
    if let Some(reasoning) = &delta.reasoning {
        object.insert("reasoning".into(), serde_json::json!(reasoning));
    }
    if let Some(refusal) = &delta.refusal {
        object.insert("refusal".into(), serde_json::json!(refusal));
    }
    if let Some(tool_calls) = &delta.tool_calls {
        object.insert("tool_calls".into(), serde_json::json!(tool_calls));
    }
    serde_json::Value::Object(object)
}

fn role_name(role: Role) -> &'static str {
    match role {
        Role::System => "system",
        Role::Developer => "developer",
        Role::User => "user",
        Role::Assistant => "assistant",
        Role::Tool => "tool",
    }
}

/// Build a response message from a non-streaming choice. Kept here so dialects
/// can share the text extraction rules.
pub fn message_text(message: &Message) -> Option<&str> {
    match &message.content {
        Some(MessageContent::Text(text)) => Some(text),
        Some(MessageContent::Parts(parts)) if parts.len() == 1 => match &parts[0] {
            crate::types::ContentPart::Text { text } => Some(text),
            _ => None,
        },
        _ => None,
    }
}
