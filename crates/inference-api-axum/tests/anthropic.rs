use std::sync::{Arc, Mutex};

use async_trait::async_trait;
use axum::body::{Body, to_bytes};
use axum::http::{Request, StatusCode, header};
use inference_api::dialect::anthropic;
use inference_api::engine::{CallContext, ChatStream, Engine};
use inference_api::error::ApiError;
use inference_api::service::InferenceService;
use inference_api::testkit::FakeEngine;
use inference_api::types::{
    ChatRequest, ChatResponse, Choice, ContentPart, FinishReason, FunctionCall, Message,
    MessageContent, ModelCard, Role, ToolCall, ToolChoice,
};
use inference_api_axum::router::{ApiState, StaticTokenAuth, router};
use serde_json::{Value, json};
use tower::ServiceExt;

fn app() -> axum::Router {
    router(ApiState::new(InferenceService::from_engine(
        FakeEngine::new("test-model"),
    )))
}

fn post(uri: &str, body: Value) -> Request<Body> {
    Request::builder()
        .method("POST")
        .uri(uri)
        .header(header::CONTENT_TYPE, "application/json")
        .body(Body::from(body.to_string()))
        .unwrap()
}

async fn json_body(response: axum::response::Response) -> Value {
    let bytes = to_bytes(response.into_body(), usize::MAX).await.unwrap();
    serde_json::from_slice(&bytes).unwrap()
}

async fn body_text(response: axum::response::Response) -> String {
    let bytes = to_bytes(response.into_body(), usize::MAX).await.unwrap();
    String::from_utf8(bytes.to_vec()).unwrap()
}

fn parse_sse(text: &str) -> Vec<(String, Value)> {
    text.split("\n\n")
        .filter(|block| !block.trim().is_empty())
        .filter_map(|block| {
            let mut name = None;
            let mut data = None;
            for line in block.lines() {
                if let Some(value) = line.strip_prefix("event: ") {
                    name = Some(value.to_string());
                } else if let Some(value) = line.strip_prefix("data: ") {
                    data = Some(serde_json::from_str(value).unwrap());
                }
            }
            Some((name?, data?))
        })
        .collect()
}

struct RecordingEngine {
    inner: FakeEngine,
    requests: Arc<Mutex<Vec<ChatRequest>>>,
}

#[async_trait]
impl Engine for RecordingEngine {
    fn models(&self) -> Vec<ModelCard> {
        self.inner.models()
    }

    fn name(&self) -> &'static str {
        "recording"
    }

    async fn chat(
        &self,
        request: ChatRequest,
        context: CallContext,
    ) -> Result<ChatStream, ApiError> {
        self.requests.lock().unwrap().push(request.clone());
        self.inner.chat(request, context).await
    }
}

#[tokio::test]
async fn non_streaming_text_response_is_an_anthropic_message() {
    let response = app()
        .oneshot(post(
            "/v1/messages",
            json!({
                "model": "test-model",
                "max_tokens": 64,
                "system": [{"type": "text", "text": "Be brief."}],
                "messages": [{"role": "user", "content": "hi"}]
            }),
        ))
        .await
        .unwrap();

    assert_eq!(response.status(), StatusCode::OK);
    let value = json_body(response).await;
    assert_eq!(value["type"], "message");
    assert_eq!(value["role"], "assistant");
    assert_eq!(value["model"], "test-model");
    assert_eq!(value["content"][0]["type"], "text");
    assert_eq!(value["content"][0]["text"], "hello world");
    assert_eq!(value["stop_reason"], "end_turn");
    assert_eq!(value["stop_sequence"], Value::Null);
    assert_eq!(value["usage"]["input_tokens"], 7);
    assert_eq!(value["usage"]["output_tokens"], 3);
}

#[tokio::test]
async fn streaming_text_emits_the_anthropic_event_sequence() {
    let response = app()
        .oneshot(post(
            "/v1/messages",
            json!({
                "model": "test-model",
                "max_tokens": 64,
                "stream": true,
                "messages": [{"role": "user", "content": "hi"}]
            }),
        ))
        .await
        .unwrap();

    assert_eq!(response.status(), StatusCode::OK);
    assert_eq!(
        response.headers()[header::CONTENT_TYPE],
        "text/event-stream"
    );
    let events = parse_sse(&body_text(response).await);
    let names: Vec<&str> = events.iter().map(|(name, _)| name.as_str()).collect();
    assert_eq!(
        names,
        [
            "message_start",
            "content_block_start",
            "content_block_delta",
            "content_block_delta",
            "content_block_stop",
            "message_delta",
            "message_stop",
        ]
    );
    assert_eq!(events[0].1["message"]["role"], "assistant");
    assert_eq!(events[1].1["content_block"]["type"], "text");

    let mut text = String::new();
    for (name, data) in &events {
        if name == "content_block_delta" {
            text.push_str(data["delta"]["text"].as_str().unwrap());
        }
    }
    assert_eq!(text, "hello world");

    let message_delta = &events[5].1;
    assert_eq!(message_delta["delta"]["stop_reason"], "end_turn");
    assert_eq!(message_delta["usage"]["output_tokens"], 3);
    assert_eq!(events[6].1["type"], "message_stop");
}

#[tokio::test]
async fn missing_api_key_returns_the_anthropic_error_shape() {
    let state = ApiState::new(InferenceService::from_engine(FakeEngine::new("test-model")))
        .with_authenticator(Arc::new(StaticTokenAuth::new_token("secret")));
    let response = router(state)
        .oneshot(post(
            "/v1/messages",
            json!({
                "model": "test-model",
                "max_tokens": 16,
                "messages": [{"role": "user", "content": "hi"}]
            }),
        ))
        .await
        .unwrap();

    assert_eq!(response.status(), StatusCode::UNAUTHORIZED);
    let value = json_body(response).await;
    assert_eq!(value["type"], "error");
    assert_eq!(value["error"]["type"], "authentication_error");
    assert!(
        value["error"]["message"]
            .as_str()
            .is_some_and(|m| !m.is_empty())
    );
}

#[tokio::test]
async fn base64_images_reach_the_engine_as_data_urls() {
    let requests = Arc::new(Mutex::new(Vec::new()));
    let engine = RecordingEngine {
        inner: FakeEngine::new("vision-model"),
        requests: requests.clone(),
    };
    let app = router(ApiState::new(InferenceService::from_engine(engine)));

    let response = app
        .oneshot(post(
            "/v1/messages",
            json!({
                "model": "vision-model",
                "max_tokens": 32,
                "system": "You are terse.",
                "messages": [{
                    "role": "user",
                    "content": [
                        {"type": "text", "text": "describe this"},
                        {
                            "type": "image",
                            "source": {
                                "type": "base64",
                                "media_type": "image/png",
                                "data": "aGVsbG8="
                            }
                        }
                    ]
                }]
            }),
        ))
        .await
        .unwrap();

    assert_eq!(response.status(), StatusCode::OK);

    let requests = requests.lock().unwrap();
    assert_eq!(requests.len(), 1);
    let request = &requests[0];
    assert_eq!(request.model, "vision-model");
    assert_eq!(request.max_tokens, Some(32));
    assert_eq!(request.messages.len(), 2);
    assert_eq!(request.messages[0].role, Role::System);
    assert_eq!(
        request.messages[0]
            .content
            .as_ref()
            .and_then(MessageContent::as_text),
        Some("You are terse.")
    );

    let MessageContent::Parts(parts) = request.messages[1].content.as_ref().unwrap() else {
        panic!("expected multipart user content");
    };
    assert_eq!(parts.len(), 2);
    let ContentPart::ImageUrl { image_url } = &parts[1] else {
        panic!("expected an image part");
    };
    assert_eq!(image_url.url, "data:image/png;base64,aGVsbG8=");
}

#[tokio::test]
async fn requests_decode_system_tools_and_tool_blocks() {
    let body = json!({
        "model": "m",
        "max_tokens": 16,
        "system": [
            {"type": "text", "text": "A"},
            {"type": "text", "text": "B"}
        ],
        "messages": [
            {"role": "user", "content": "weather?"},
            {
                "role": "assistant",
                "content": [
                    {"type": "text", "text": "checking"},
                    {
                        "type": "tool_use",
                        "id": "toolu_1",
                        "name": "weather",
                        "input": {"city": "Paris"}
                    }
                ]
            },
            {
                "role": "user",
                "content": [
                    {
                        "type": "tool_result",
                        "tool_use_id": "toolu_1",
                        "content": "sunny"
                    },
                    {"type": "text", "text": "thanks"}
                ]
            }
        ],
        "tools": [{
            "name": "weather",
            "description": "Get the weather",
            "input_schema": {
                "type": "object",
                "properties": {"city": {"type": "string"}}
            }
        }],
        "tool_choice": {"type": "any", "disable_parallel_tool_use": true},
        "metadata": {"user_id": "u1"}
    });

    let request = anthropic::decode_request(body.to_string().as_bytes()).unwrap();
    assert_eq!(request.max_tokens, Some(16));
    assert_eq!(request.messages.len(), 5);

    assert_eq!(request.messages[0].role, Role::System);
    assert_eq!(
        request.messages[0]
            .content
            .as_ref()
            .and_then(MessageContent::as_text),
        Some("A\n\nB")
    );

    let assistant = &request.messages[2];
    assert_eq!(assistant.role, Role::Assistant);
    let calls = assistant.tool_calls.as_ref().unwrap();
    assert_eq!(calls.len(), 1);
    assert_eq!(calls[0].id, "toolu_1");
    assert_eq!(calls[0].function.name, "weather");
    assert_eq!(
        serde_json::from_str::<Value>(&calls[0].function.arguments).unwrap(),
        json!({"city": "Paris"})
    );

    let tool_message = &request.messages[3];
    assert_eq!(tool_message.role, Role::Tool);
    assert_eq!(tool_message.tool_call_id.as_deref(), Some("toolu_1"));
    assert_eq!(
        tool_message
            .content
            .as_ref()
            .and_then(MessageContent::as_text),
        Some("sunny")
    );

    let tools = request.tools.as_ref().unwrap();
    assert_eq!(tools.len(), 1);
    assert_eq!(tools[0].kind, "function");
    assert_eq!(tools[0].function.name, "weather");
    assert!(tools[0].function.parameters.is_some());
    assert!(matches!(
        request.tool_choice.as_ref(),
        Some(ToolChoice::Mode(mode)) if mode == "required"
    ));
    assert_eq!(request.parallel_tool_calls, Some(false));
    assert_eq!(request.metadata.as_ref().unwrap()["user_id"], "u1");
}

#[tokio::test]
async fn responses_encode_tool_use_and_finish_reasons() {
    let mut response = ChatResponse::empty("m");
    response.choices.push(Choice {
        index: 0,
        message: Message {
            role: Role::Assistant,
            content: Some(MessageContent::Text("checking".to_string())),
            tool_calls: Some(vec![ToolCall {
                id: "toolu_1".to_string(),
                kind: "function".to_string(),
                function: FunctionCall {
                    name: "weather".to_string(),
                    arguments: "{\"city\":\"Paris\"}".to_string(),
                    ..FunctionCall::default()
                },
                ..ToolCall::default()
            }]),
            ..Message::default()
        },
        finish_reason: Some(FinishReason::ToolCalls),
        logprobs: None,
        extra: Default::default(),
    });

    let value = anthropic::response_json(&response);
    assert_eq!(value["content"][0]["type"], "text");
    assert_eq!(value["content"][1]["type"], "tool_use");
    assert_eq!(value["content"][1]["id"], "toolu_1");
    assert_eq!(value["content"][1]["name"], "weather");
    assert_eq!(value["content"][1]["input"], json!({"city": "Paris"}));
    assert_eq!(value["stop_reason"], "tool_use");

    for (reason, expected) in [
        (FinishReason::Stop, "end_turn"),
        (FinishReason::Length, "max_tokens"),
        (FinishReason::ToolCalls, "tool_use"),
        (FinishReason::ContentFilter, "refusal"),
    ] {
        response.choices[0].finish_reason = Some(reason);
        assert_eq!(anthropic::response_json(&response)["stop_reason"], expected);
    }
}
