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
    for (key, value) in &delta.extra {
        object.entry(key.clone()).or_insert_with(|| value.clone());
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

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;
    use crate::types::{ChatDelta, ChatRequest};

    #[test]
    fn chat_chunk_forwards_extra_delta_fields() {
        let request = ChatRequest::default();
        let mut response = ChatResponse::empty("public");
        response.id = "chatcmpl-test".to_string();
        response.created = 1;
        let mut delta = ChatDelta {
            reasoning: Some("thinking".to_string()),
            ..ChatDelta::default()
        };
        delta.extra.insert(
            "reasoning_details".to_string(),
            json!([{"type": "reasoning.text", "text": "thinking"}]),
        );
        let event = ChatEvent::Delta { index: 0, delta };

        let chunk = chat_chunk(&request, &response, &event).expect("chunk");
        let delta = &chunk["choices"][0]["delta"];
        assert_eq!(delta["reasoning"], "thinking");
        assert_eq!(delta["reasoning_details"][0]["type"], "reasoning.text");
    }

    #[test]
    fn known_delta_fields_win_over_extra_collisions() {
        let request = ChatRequest::default();
        let response = ChatResponse::empty("public");
        let mut delta = ChatDelta {
            content: Some("real".to_string()),
            ..ChatDelta::default()
        };
        delta.extra.insert("content".to_string(), json!("forged"));
        delta.extra.insert("vendor".to_string(), json!(1));
        let event = ChatEvent::Delta { index: 0, delta };

        let chunk = chat_chunk(&request, &response, &event).expect("chunk");
        let delta = &chunk["choices"][0]["delta"];
        assert_eq!(delta["content"], "real");
        assert_eq!(delta["vendor"], 1);
    }
}
