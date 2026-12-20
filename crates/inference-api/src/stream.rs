use std::collections::BTreeMap;

use futures_util::StreamExt;
use serde_json::{Map, Value};

use crate::engine::ChatStream;
use crate::error::ApiError;
use crate::types::{
    ChatDelta, ChatEvent, ChatRequest, ChatResponse, Choice, ContentPart, FinishReason, Message,
    MessageContent, Role, ToolCall, Usage,
};

#[derive(Debug, Default)]
struct ChoiceAccumulator {
    content: String,
    reasoning: String,
    refusal: String,
    tool_calls: BTreeMap<u32, ToolCall>,
    finish_reason: Option<FinishReason>,
    extra: Map<String, Value>,
}

impl ChoiceAccumulator {
    fn apply(&mut self, delta: &ChatDelta) {
        if let Some(content) = &delta.content {
            self.content.push_str(content);
        }
        if let Some(reasoning) = &delta.reasoning {
            self.reasoning.push_str(reasoning);
        }
        if let Some(refusal) = &delta.refusal {
            self.refusal.push_str(refusal);
        }
        if let Some(tool_calls) = &delta.tool_calls {
            for delta in tool_calls {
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
        for (key, value) in &delta.extra {
            self.extra.insert(key.clone(), value.clone());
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
            extra: self.extra,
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

/// Accumulates transport-neutral chat events into one canonical response.
///
/// `aggregate_chat` uses this for non-streaming requests and the service's
/// observed stream uses it to capture streaming response bodies.
#[derive(Debug, Default)]
pub struct ResponseAccumulator {
    model: String,
    id: Option<String>,
    created: Option<i64>,
    provider: Option<String>,
    choices: BTreeMap<u32, ChoiceAccumulator>,
    usage: Option<Usage>,
    metadata: Map<String, Value>,
    captured: bool,
}

impl ResponseAccumulator {
    pub fn new(model: impl Into<String>) -> Self {
        Self {
            model: model.into(),
            ..Self::default()
        }
    }

    /// Whether any event other than `Done` was applied.
    pub fn is_captured(&self) -> bool {
        self.captured
    }

    pub fn apply(&mut self, event: &ChatEvent) {
        match event {
            ChatEvent::Start {
                id,
                model,
                created,
                provider,
            } => {
                self.captured = true;
                self.id = Some(id.clone());
                self.model = model.clone();
                self.created = Some(*created);
                self.provider = provider.clone();
            }
            ChatEvent::Delta { index, delta } => {
                self.captured = true;
                self.choices.entry(*index).or_default().apply(delta);
            }
            ChatEvent::Usage(usage) => {
                self.captured = true;
                self.usage.get_or_insert_with(Default::default).merge(usage);
            }
            ChatEvent::Finish { index, reason } => {
                self.captured = true;
                self.choices.entry(*index).or_default().finish_reason = Some(*reason);
            }
            ChatEvent::Metadata(metadata) => {
                self.captured = true;
                self.metadata.extend(metadata.clone());
            }
            ChatEvent::Done => {}
        }
    }

    pub fn into_response(mut self) -> ChatResponse {
        let mut response = ChatResponse::empty(&self.model);
        if let Some(id) = self.id {
            response.id = id;
            response.created = self.created.unwrap_or(response.created);
            response.provider = self.provider;
        }
        response.metadata.extend(self.metadata);

        if self.choices.is_empty() {
            // Some engines only emit usage and finish; keep the response valid with
            // one empty assistant choice.
            self.choices.entry(0).or_default();
        }
        response.choices = self
            .choices
            .into_iter()
            .map(|(index, accumulator)| accumulator.into_choice(index))
            .collect();

        if let Some(mut usage) = self.usage.take() {
            usage.normalise();
            response.usage = Some(usage);
        }
        response
    }
}

/// Aggregate a chat stream into one non-streaming response.
pub async fn aggregate_chat(
    mut stream: ChatStream,
    request: &ChatRequest,
) -> Result<ChatResponse, ApiError> {
    let mut accumulator = ResponseAccumulator::new(&request.model);

    while let Some(event) = stream.next().await {
        let event = event?;
        let done = matches!(event, ChatEvent::Done);
        accumulator.apply(&event);
        if done {
            break;
        }
    }

    Ok(accumulator.into_response())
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

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;
    use crate::types::{FunctionCallDelta, ToolCallDelta, Usage};

    fn stream_events(events: Vec<ChatEvent>) -> ChatStream {
        Box::pin(futures_util::stream::iter(events.into_iter().map(Ok)))
    }

    #[tokio::test]
    async fn aggregate_keeps_content_reasoning_tool_calls_and_vendor_extras() {
        let mut extra_delta = ChatDelta::default();
        extra_delta.extra.insert(
            "reasoning_details".to_string(),
            json!([{"type": "reasoning.text"}]),
        );
        let events = vec![
            ChatEvent::Start {
                id: "chatcmpl-test".to_string(),
                model: "upstream".to_string(),
                created: 10,
                provider: Some("provider".to_string()),
            },
            ChatEvent::Delta {
                index: 0,
                delta: ChatDelta {
                    content: Some("hello".to_string()),
                    ..ChatDelta::default()
                },
            },
            ChatEvent::Delta {
                index: 0,
                delta: ChatDelta {
                    reasoning: Some("pondering".to_string()),
                    ..ChatDelta::default()
                },
            },
            ChatEvent::Delta {
                index: 0,
                delta: ChatDelta {
                    tool_calls: Some(vec![ToolCallDelta {
                        index: 0,
                        id: Some("call_1".to_string()),
                        kind: Some("function".to_string()),
                        function: Some(FunctionCallDelta {
                            name: Some("weather".to_string()),
                            arguments: Some("{\"city\":".to_string()),
                            ..FunctionCallDelta::default()
                        }),
                        ..ToolCallDelta::default()
                    }]),
                    ..ChatDelta::default()
                },
            },
            ChatEvent::Delta {
                index: 0,
                delta: ChatDelta {
                    tool_calls: Some(vec![ToolCallDelta {
                        index: 0,
                        function: Some(FunctionCallDelta {
                            arguments: Some("\"Paris\"}".to_string()),
                            ..FunctionCallDelta::default()
                        }),
                        ..ToolCallDelta::default()
                    }]),
                    ..ChatDelta::default()
                },
            },
            ChatEvent::Delta {
                index: 0,
                delta: extra_delta,
            },
            ChatEvent::Usage(Usage::new(7, 3)),
            ChatEvent::Finish {
                index: 0,
                reason: FinishReason::ToolCalls,
            },
            ChatEvent::Done,
        ];
        let request = ChatRequest {
            model: "public".to_string(),
            ..ChatRequest::default()
        };
        let response = aggregate_chat(stream_events(events), &request)
            .await
            .unwrap();

        assert_eq!(response.id, "chatcmpl-test");
        assert_eq!(response.model, "upstream");
        assert_eq!(response.provider.as_deref(), Some("provider"));
        assert_eq!(response.choices.len(), 1);
        let choice = &response.choices[0];
        assert_eq!(choice.finish_reason, Some(FinishReason::ToolCalls));
        assert_eq!(
            choice
                .message
                .content
                .as_ref()
                .and_then(MessageContent::as_text),
            Some("hello")
        );
        assert_eq!(choice.message.reasoning.as_deref(), Some("pondering"));
        let calls = choice.message.tool_calls.as_ref().expect("tool calls");
        assert_eq!(calls[0].id, "call_1");
        assert_eq!(calls[0].function.name, "weather");
        assert_eq!(calls[0].function.arguments, "{\"city\":\"Paris\"}");
        assert_eq!(
            choice.message.extra["reasoning_details"],
            json!([{"type": "reasoning.text"}])
        );
        assert_eq!(
            response.usage.as_ref().map(|usage| usage.total_tokens),
            Some(10)
        );

        let serialized = serde_json::to_value(&response).unwrap();
        assert_eq!(
            serialized["choices"][0]["message"]["reasoning"],
            "pondering"
        );
        assert_eq!(
            serialized["choices"][0]["message"]["tool_calls"][0]["function"]["arguments"],
            "{\"city\":\"Paris\"}"
        );
        assert_eq!(
            serialized["choices"][0]["message"]["reasoning_details"][0]["type"],
            "reasoning.text"
        );
    }

    #[tokio::test]
    async fn aggregate_without_start_uses_request_model() {
        let events = vec![
            ChatEvent::Delta {
                index: 0,
                delta: ChatDelta {
                    reasoning: Some("only thinking".to_string()),
                    ..ChatDelta::default()
                },
            },
            ChatEvent::Done,
        ];
        let request = ChatRequest {
            model: "public".to_string(),
            ..ChatRequest::default()
        };
        let response = aggregate_chat(stream_events(events), &request)
            .await
            .unwrap();
        assert_eq!(response.model, "public");
        assert!(response.id.starts_with("chatcmpl-"));
        assert_eq!(
            response.choices[0].message.reasoning.as_deref(),
            Some("only thinking")
        );
    }
}
