use std::convert::Infallible;
use std::time::Duration;

use axum::Router;
use axum::response::sse::{Event, Sse};
use axum::routing::post;
use futures_util::stream::{self, StreamExt};
use inference_api::engine::CallContext;
use inference_api::types::{ChatEvent, ChatRequest, Message};
use inference_router::catalog::{ProviderConfig, ProviderKind};
use inference_router::client::ProviderClient;
use inference_router::client::openai::OpenAiCompatibleClient;
use serde_json::json;

async fn serve(app: Router) -> String {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    tokio::spawn(async move {
        axum::serve(listener, app).await.unwrap();
    });
    format!("http://{address}")
}

fn chunk(delta: serde_json::Value, finish_reason: Option<&str>) -> String {
    json!({
        "id": "chatcmpl-test",
        "object": "chat.completion.chunk",
        "created": 0,
        "model": "upstream",
        "choices": [{"index": 0, "delta": delta, "finish_reason": finish_reason}]
    })
    .to_string()
}

async fn upstream() -> Sse<impl futures_util::Stream<Item = Result<Event, Infallible>>> {
    let lines = vec![
        Ok(Event::default().data(chunk(
            json!({"role": "assistant", "reasoning_content": "pondering "}),
            None,
        ))),
        Ok(Event::default().data(chunk(
            json!({"reasoning_details": [{"type": "reasoning.text", "text": "pondering "}]}),
            None,
        ))),
        Ok(Event::default().data(chunk(json!({"reasoning": "direct"}), None))),
        Ok(Event::default().data(chunk(
            json!({
                "tool_calls": [{
                    "index": 0,
                    "id": "call_1",
                    "type": "function",
                    "function": {"name": "weather", "arguments": "{\"city\":"}
                }]
            }),
            None,
        ))),
        Ok(Event::default().data(chunk(
            json!({
                "tool_calls": [{
                    "index": 0,
                    "function": {"arguments": "\"Paris\"}"}
                }]
            }),
            None,
        ))),
        Ok(Event::default().data(chunk(json!({"content": "done"}), Some("tool_calls")))),
        Ok(Event::default().data("[DONE]")),
    ];
    Sse::new(stream::iter(lines))
}

fn request() -> ChatRequest {
    ChatRequest {
        model: "upstream".to_string(),
        messages: vec![Message::user("hi")],
        ..ChatRequest::default()
    }
}

#[tokio::test]
async fn openai_upstream_preserves_reasoning_aliases_and_tool_calls() {
    let base = serve(Router::new().route("/v1/chat/completions", post(upstream))).await;
    let client = OpenAiCompatibleClient::new(
        &ProviderConfig::new("p", ProviderKind::OpenAi, format!("{base}/v1"))
            .with_stream_idle_timeout_ms(1_000),
    )
    .unwrap();
    let mut stream = client
        .chat("upstream", request(), CallContext::new())
        .await
        .unwrap();

    let mut reasoning = String::new();
    let mut details = Vec::new();
    let mut content = String::new();
    let mut tool_name = String::new();
    let mut tool_arguments = String::new();
    let mut finish_reason = None;
    let mut saw_done = false;
    while let Some(event) = tokio::time::timeout(Duration::from_secs(2), stream.next())
        .await
        .expect("stream timed out")
    {
        match event.unwrap() {
            ChatEvent::Delta { delta, .. } => {
                if let Some(value) = delta.reasoning {
                    reasoning.push_str(&value);
                }
                if let Some(value) = delta.content {
                    content.push_str(&value);
                }
                if let Some(value) = delta.extra.get("reasoning_details") {
                    details.push(value.clone());
                }
                for call in delta.tool_calls.unwrap_or_default() {
                    if let Some(function) = call.function {
                        if let Some(name) = function.name {
                            tool_name.push_str(&name);
                        }
                        if let Some(arguments) = function.arguments {
                            tool_arguments.push_str(&arguments);
                        }
                    }
                }
            }
            ChatEvent::Finish { reason, .. } => finish_reason = Some(reason),
            ChatEvent::Done => {
                saw_done = true;
                break;
            }
            _ => {}
        }
    }

    assert!(saw_done);
    assert_eq!(reasoning, "pondering direct");
    assert_eq!(
        details,
        vec![json!([{"type": "reasoning.text", "text": "pondering "}])]
    );
    assert_eq!(content, "done");
    assert_eq!(tool_name, "weather");
    assert_eq!(tool_arguments, "{\"city\":\"Paris\"}");
    assert_eq!(
        finish_reason,
        Some(inference_api::types::FinishReason::ToolCalls)
    );
}
