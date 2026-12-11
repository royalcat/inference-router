use std::collections::BTreeMap;

use futures_util::StreamExt;

use crate::engine::ChatStream;
use crate::error::ApiError;
use crate::types::{
    ChatDelta, ChatEvent, ChatRequest, ChatResponse, Choice, ContentPart, FinishReason, Message,
    MessageContent, Role, ToolCall,
};

#[derive(Debug, Default)]
struct ChoiceAccumulator {
    content: String,
    reasoning: String,
    refusal: String,
    tool_calls: BTreeMap<u32, ToolCall>,
    finish_reason: Option<FinishReason>,
}

impl ChoiceAccumulator {
    fn apply(&mut self, delta: ChatDelta) {
        if let Some(content) = delta.content {
            self.content.push_str(&content);
        }
        if let Some(reasoning) = delta.reasoning {
            self.reasoning.push_str(&reasoning);
        }
        if let Some(refusal) = delta.refusal {
            self.refusal.push_str(&refusal);
        }
        if let Some(tool_calls) = delta.tool_calls {
            for delta in tool_calls {
                let entry = self.tool_calls.entry(delta.index).or_default();
                if let Some(id) = delta.id {
                    entry.id = id;
                }
                if let Some(kind) = delta.kind {
                    entry.kind = kind;
                }
                if let Some(function) = delta.function {
                    if let Some(name) = function.name {
                        entry.function.name.push_str(&name);
                    }
                    if let Some(arguments) = function.arguments {
                        entry.function.arguments.push_str(&arguments);
                    }
                }
            }
        }
    }

    fn into_choice(self, index: u32) -> Choice {
        let tool_calls: Vec<ToolCall> = self
            .tool_calls
            .into_values()
            .filter(|call| !call.function.name.is_empty() || !call.id.is_empty())
            .collect();
        let content = if self.content.is_empty() {
            None
        } else {
            Some(MessageContent::Text(self.content))
        };
        let message = Message {
            role: Role::Assistant,
            content,
            tool_calls: (!tool_calls.is_empty()).then_some(tool_calls),
            reasoning: (!self.reasoning.is_empty()).then_some(self.reasoning),
            refusal: (!self.refusal.is_empty()).then_some(self.refusal),
            ..Message::default()
        };
        Choice {
            index,
            message,
            finish_reason: self.finish_reason,
            logprobs: None,
            extra: Default::default(),
        }
    }
}

/// Aggregate a chat stream into one non-streaming response.
pub async fn aggregate_chat(
    mut stream: ChatStream,
    request: &ChatRequest,
) -> Result<ChatResponse, ApiError> {
    let mut response = ChatResponse::empty(&request.model);
    let mut choices: BTreeMap<u32, ChoiceAccumulator> = BTreeMap::new();
    let mut saw_start = false;

    while let Some(event) = stream.next().await {
        match event? {
            ChatEvent::Start {
                id,
                model,
                created,
                provider,
            } => {
                saw_start = true;
                response.id = id;
                response.model = model;
                response.created = created;
                response.provider = provider;
            }
            ChatEvent::Delta { index, delta } => {
                choices.entry(index).or_default().apply(delta);
            }
            ChatEvent::Usage(usage) => {
                response
                    .usage
                    .get_or_insert_with(Default::default)
                    .merge(&usage);
            }
            ChatEvent::Finish { index, reason } => {
                choices.entry(index).or_default().finish_reason = Some(reason);
            }
            ChatEvent::Metadata(metadata) => {
                response.metadata.extend(metadata);
            }
            ChatEvent::Done => break,
        }
    }

    if !saw_start {
        response.id = format!("chatcmpl-{}", uuid::Uuid::now_v7().simple());
        response.created = crate::types::unix_now();
    }

    if choices.is_empty() {
        // Some engines only emit usage and finish; keep the response valid with
        // one empty assistant choice.
        choices.entry(0).or_default();
    }

    response.choices = choices
        .into_iter()
        .map(|(index, accumulator)| accumulator.into_choice(index))
        .collect();

    if let Some(usage) = &mut response.usage {
        usage.normalise();
    }

    Ok(response)
}

/// Build the final message content from a stream's text, used by adapters that
/// need a simple projection.
pub fn text_content(parts: &[ContentPart]) -> Option<String> {
    let mut out = String::new();
    for part in parts {
        if let ContentPart::Text { text } = part {
            out.push_str(text);
        }
    }
    (!out.is_empty()).then_some(out)
}

/// A helper for engines that only have the final text and usage.
pub fn blocking_response(
    request: &ChatRequest,
    content: impl Into<String>,
    usage: Option<UnnamedUsage>,
) -> ChatResponse {
    let mut response = ChatResponse::empty(&request.model);
    response.choices.push(Choice {
        index: 0,
        message: Message {
            role: Role::Assistant,
            content: Some(MessageContent::Text(content.into())),
            ..Message::default()
        },
        finish_reason: Some(FinishReason::Stop),
        logprobs: None,
        extra: Default::default(),
    });
    response.usage = usage.map(|usage| usage.into_usage());
    response
}

/// Internal convenience so a caller can pass raw token counts.
#[derive(Debug, Clone, Copy)]
pub struct UnnamedUsage {
    pub prompt_tokens: u32,
    pub completion_tokens: u32,
}

impl UnnamedUsage {
    pub fn into_usage(self) -> crate::types::Usage {
        crate::types::Usage::new(self.prompt_tokens, self.completion_tokens)
    }
}
