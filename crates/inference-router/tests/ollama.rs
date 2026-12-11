use std::convert::Infallible;
use std::sync::{Arc, Mutex};

use axum::body::Body;
use axum::extract::State;
use axum::http::{HeaderMap, StatusCode, header};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use axum::{Json, Router};
use bytes::Bytes;
use futures_util::{StreamExt, stream};
use inference_api::engine::{CallContext, Engine};
use inference_api::error::ErrorKind;
use inference_api::types::{
    Capabilities, ChatEvent, ChatRequest, ContentPart, EmbeddingInput, EmbeddingRequest,
    FinishReason, FunctionDefinition, ImageUrl, Message, ReasoningOptions, ResponseFormat, Role,
    StopSequences, Tool, ToolCallDelta, Usage,
};
use inference_router::catalog::{Catalog, Deployment, ProviderConfig, ProviderKind, VirtualModel};
use inference_router::client::ProviderClient;
use inference_router::client::ollama::OllamaClient;
use inference_router::engine::RouterEngine;
use serde_json::{Value, json};

#[derive(Clone, Default)]
struct FakeState {
    chat_requests: Arc<Mutex<Vec<CapturedRequest>>>,
    embed_requests: Arc<Mutex<Vec<Value>>>,
}

#[derive(Clone)]
struct CapturedRequest {
    headers: HeaderMap,
    body: Value,
}

async fn fake_ollama() -> (String, FakeState) {
    let state = FakeState::default();
    let app = Router::new()
        .route("/api/chat", post(chat_handler))
        .route("/api/embed", post(embed_handler))
        .route("/api/tags", get(tags_handler))
        .with_state(state.clone());
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
        .await
        .expect("bind fake ollama");
    let address = listener.local_addr().expect("fake ollama address");
    tokio::spawn(async move {
        axum::serve(listener, app).await.expect("serve fake ollama");
    });
    (format!("http://{address}"), state)
}

fn ndjson(lines: Vec<String>) -> Response {
    // No trailing newline on the last line: exercises the residual-buffer path.
    let body = lines.join("\n");
    let chunks: Vec<Result<Bytes, Infallible>> = body
        .into_bytes()
        .chunks(23)
        .map(|chunk| Ok(Bytes::copy_from_slice(chunk)))
        .collect();
    Response::builder()
        .status(StatusCode::OK)
        .header(header::CONTENT_TYPE, "application/x-ndjson")
        .body(Body::from_stream(stream::iter(chunks)))
        .expect("build ndjson response")
}

async fn chat_handler(
    State(state): State<FakeState>,
    headers: HeaderMap,
    Json(body): Json<Value>,
) -> Response {
    state.chat_requests.lock().unwrap().push(CapturedRequest {
        headers,
        body: body.clone(),
    });
    let model = body
        .get("model")
        .and_then(Value::as_str)
        .unwrap_or_default()
        .to_string();
    match model.as_str() {
        "missing-model" => (
            StatusCode::NOT_FOUND,
            Json(json!({"error": "model 'missing-model' not found"})),
        )
            .into_response(),
        "tool-model" => ndjson(vec![
            json!({
                "model": "tool-model",
                "created_at": "2026-01-01T00:00:00Z",
                "message": {
                    "role": "assistant",
                    "content": "",
                    "tool_calls": [{
                        "function": {"name": "get_weather", "arguments": {"city": "Paris"}}
                    }]
                },
                "done": false
            })
            .to_string(),
            json!({
                "model": "tool-model",
                "created_at": "2026-01-01T00:00:01Z",
                "message": {"role": "assistant", "content": ""},
                "done": true,
                "done_reason": "stop",
                "prompt_eval_count": 5,
                "eval_count": 3
            })
            .to_string(),
        ]),
        _ => ndjson(vec![
            json!({
                "model": model,
                "created_at": "2026-01-01T00:00:00Z",
                "message": {"role": "assistant", "content": "Hello"},
                "done": false
            })
            .to_string(),
            json!({
                "model": model,
                "created_at": "2026-01-01T00:00:01Z",
                "message": {"role": "assistant", "content": " world", "thinking": "pondering"},
                "done": false
            })
            .to_string(),
            json!({
                "model": model,
                "created_at": "2026-01-01T00:00:02Z",
                "message": {"role": "assistant", "content": ""},
                "done": true,
                "done_reason": "stop",
                "prompt_eval_count": 12,
                "prompt_eval_cached_count": 4,
                "eval_count": 7,
                "total_duration": 100,
                "load_duration": 20,
                "prompt_eval_duration": 30,
                "eval_duration": 40
            })
            .to_string(),
        ]),
    }
}

async fn embed_handler(State(state): State<FakeState>, Json(body): Json<Value>) -> Response {
    state.embed_requests.lock().unwrap().push(body.clone());
    let model = body
        .get("model")
        .and_then(Value::as_str)
        .unwrap_or_default()
        .to_string();
    if model == "missing-embed" {
        return (
            StatusCode::NOT_FOUND,
            Json(json!({"error": "model not found"})),
        )
            .into_response();
    }
    let count = match body.get("input") {
        Some(Value::Array(values)) => values.len(),
        Some(Value::String(_)) => 1,
        _ => 0,
    };
    let embeddings: Vec<Vec<f32>> = (0..count)
        .map(|index| vec![index as f32 + 1.0, 2.0, 3.0])
        .collect();
    Json(json!({
        "model": model,
        "embeddings": embeddings,
        "prompt_eval_count": 4 * count,
        "total_duration": 1
    }))
    .into_response()
}

async fn tags_handler() -> Json<Value> {
    Json(json!({
        "models": [{
            "name": "llama3.2:1b",
            "model": "llama3.2:1b",
            "modified_at": "2024-01-01T00:00:00Z",
            "size": 123456,
            "digest": "sha256:abc",
            "details": {"family": "llama", "parameter_size": "1.2B"}
        }]
    }))
}

fn catalog(base_url: &str) -> Catalog {
    let mut catalog = Catalog::new();
    catalog.add_provider(ProviderConfig::new(
        "ollama-local",
        ProviderKind::Ollama,
        base_url,
    ));
    catalog.add_model(VirtualModel::new(
        "public-chat",
        vec![Deployment::new(
            "chat-deployment",
            "ollama-local",
            "llama3.2:1b",
        )],
    ));
    catalog.add_model(VirtualModel::new(
        "public-tools",
        vec![Deployment::new(
            "tools-deployment",
            "ollama-local",
            "tool-model",
        )],
    ));
    catalog.add_model(VirtualModel::new(
        "public-embed",
        vec![
            Deployment::new("embed-deployment", "ollama-local", "bge-m3").with_capabilities(
                Capabilities {
                    embeddings: true,
                    ..Capabilities::new()
                },
            ),
        ],
    ));
    catalog.add_model(VirtualModel::new(
        "public-missing",
        vec![Deployment::new(
            "missing-deployment",
            "ollama-local",
            "missing-model",
        )],
    ));
    catalog
}

fn chat_request(model: &str) -> ChatRequest {
    ChatRequest {
        model: model.to_string(),
        messages: vec![Message::user("hello")],
        ..ChatRequest::default()
    }
}

#[tokio::test]
async fn routes_chat_through_native_ollama() {
    let (base_url, state) = fake_ollama().await;
    let engine = RouterEngine::new(catalog(&base_url)).unwrap();
    let mut stream = engine
        .chat(chat_request("public-chat"), CallContext::new())
        .await
        .unwrap();

    let mut text = String::new();
    let mut reasoning = String::new();
    let mut usage = Usage::default();
    let mut finish = None;
    let mut start = None;
    let mut saw_done = false;
    while let Some(event) = stream.next().await {
        match event.unwrap() {
            ChatEvent::Start {
                model,
                created,
                provider,
                ..
            } => start = Some((model, created, provider)),
            ChatEvent::Delta { delta, .. } => {
                if let Some(content) = delta.content {
                    text.push_str(&content);
                }
                if let Some(value) = delta.reasoning {
                    reasoning.push_str(&value);
                }
            }
            ChatEvent::Usage(value) => usage.merge(&value),
            ChatEvent::Finish { reason, .. } => finish = Some(reason),
            ChatEvent::Metadata(_) => {}
            ChatEvent::Done => {
                saw_done = true;
                break;
            }
        }
    }

    let (model, created, provider) = start.expect("start event");
    assert_eq!(model, "public-chat");
    assert_eq!(provider.as_deref(), Some("ollama-local"));
    assert_eq!(created, 1_767_225_600);
    assert_eq!(text, "Hello world");
    assert_eq!(reasoning, "pondering");
    assert_eq!(usage.prompt_tokens, 12);
    assert_eq!(usage.completion_tokens, 7);
    assert_eq!(usage.total_tokens, 19);
    assert_eq!(
        usage
            .prompt_tokens_details
            .as_ref()
            .and_then(|details| details.cached_tokens),
        Some(4)
    );
    assert_eq!(usage.extra["ollama"]["total_duration"], 100);
    assert_eq!(usage.extra["ollama"]["load_duration"], 20);
    assert_eq!(usage.extra["ollama"]["prompt_eval_duration"], 30);
    assert_eq!(usage.extra["ollama"]["eval_duration"], 40);
    assert_eq!(finish, Some(FinishReason::Stop));
    assert!(saw_done);

    let captured = state.chat_requests.lock().unwrap();
    assert_eq!(captured.len(), 1);
    assert_eq!(captured[0].body["model"], "llama3.2:1b");
    assert_eq!(captured[0].body["stream"], true);
    assert_eq!(captured[0].body["messages"][0]["role"], "user");
    assert_eq!(captured[0].body["messages"][0]["content"], "hello");
}

#[tokio::test]
async fn routes_embeddings_and_maps_usage() {
    let (base_url, state) = fake_ollama().await;
    let engine = RouterEngine::new(catalog(&base_url)).unwrap();
    let request = EmbeddingRequest {
        model: "public-embed".to_string(),
        input: EmbeddingInput::Texts(vec!["first".to_string(), "second".to_string()]),
        num_ctx: Some(2048),
        ..EmbeddingRequest::default()
    };
    let response = engine
        .embeddings(request, CallContext::new())
        .await
        .unwrap();

    assert_eq!(response.model, "public-embed");
    assert_eq!(response.data.len(), 2);
    assert_eq!(response.data[0].embedding, vec![1.0, 2.0, 3.0].into());
    assert_eq!(response.data[1].embedding, vec![2.0, 2.0, 3.0].into());
    assert_eq!(response.usage.unwrap().prompt_tokens, 8);

    let captured = state.embed_requests.lock().unwrap();
    assert_eq!(captured.len(), 1);
    assert_eq!(captured[0]["model"], "bge-m3");
    assert_eq!(captured[0]["input"], json!(["first", "second"]));
    assert_eq!(captured[0]["options"]["num_ctx"], 2048);
}

#[tokio::test]
async fn maps_an_upstream_model_error_to_not_found() {
    let (base_url, _state) = fake_ollama().await;
    let engine = RouterEngine::new(catalog(&base_url)).unwrap();
    let error = match engine
        .chat(chat_request("public-missing"), CallContext::new())
        .await
    {
        Ok(_) => panic!("expected the missing upstream model to fail"),
        Err(error) => error,
    };
    assert_eq!(error.kind, ErrorKind::NotFound);
    assert_eq!(error.status, 404);
    assert!(
        error.message.contains("not found"),
        "message: {}",
        error.message
    );
}

#[tokio::test]
async fn maps_tool_calls_with_sequential_indices() {
    let (base_url, _state) = fake_ollama().await;
    let engine = RouterEngine::new(catalog(&base_url)).unwrap();
    let mut stream = engine
        .chat(chat_request("public-tools"), CallContext::new())
        .await
        .unwrap();

    let mut calls: Vec<ToolCallDelta> = Vec::new();
    let mut finish = None;
    while let Some(event) = stream.next().await {
        match event.unwrap() {
            ChatEvent::Delta { delta, .. } => {
                if let Some(tool_calls) = delta.tool_calls {
                    calls.extend(tool_calls);
                }
            }
            ChatEvent::Finish { reason, .. } => finish = Some(reason),
            ChatEvent::Done => break,
            _ => {}
        }
    }

    assert_eq!(calls.len(), 1);
    assert_eq!(calls[0].index, 0);
    assert!(calls[0].id.as_deref().is_some_and(|id| !id.is_empty()));
    assert_eq!(calls[0].kind.as_deref(), Some("function"));
    let function = calls[0].function.as_ref().expect("function delta");
    assert_eq!(function.name.as_deref(), Some("get_weather"));
    let arguments: Value =
        serde_json::from_str(function.arguments.as_deref().unwrap_or("{}")).unwrap();
    assert_eq!(arguments, json!({"city": "Paris"}));
    assert_eq!(finish, Some(FinishReason::ToolCalls));
}

#[tokio::test]
async fn native_client_maps_request_fields_headers_and_models() {
    let (base_url, state) = fake_ollama().await;
    let config = ProviderConfig::new("ollama-local", ProviderKind::Ollama, &base_url)
        .with_api_key("secret")
        .with_header("x-test", "yes");
    let client = OllamaClient::new(&config).unwrap();

    let cards = client.models().await.unwrap();
    assert_eq!(cards.len(), 1);
    assert_eq!(cards[0].id, "llama3.2:1b");
    assert_eq!(cards[0].created, 1_704_067_200);
    assert!(cards[0].capabilities.chat);
    assert!(cards[0].capabilities.streaming);
    assert_eq!(cards[0].extra["ollama"]["details"]["family"], "llama");

    let request = ChatRequest {
        model: "ignored".to_string(),
        messages: vec![
            Message::system("be nice"),
            Message::parts(
                Role::User,
                vec![
                    ContentPart::Text {
                        text: "describe".to_string(),
                    },
                    ContentPart::ImageUrl {
                        image_url: ImageUrl {
                            url: "data:image/png;base64,AAAA".to_string(),
                            detail: None,
                        },
                    },
                ],
            ),
        ],
        max_tokens: Some(64),
        temperature: Some(0.5),
        top_p: Some(0.75),
        top_k: Some(40),
        num_ctx: Some(8192),
        stop: Some(StopSequences::Many(vec!["END".to_string()])),
        seed: Some(7),
        presence_penalty: Some(0.125),
        frequency_penalty: Some(0.25),
        tools: Some(vec![Tool {
            kind: "function".to_string(),
            function: FunctionDefinition {
                name: "lookup".to_string(),
                description: Some("Look things up".to_string()),
                parameters: Some(json!({"type": "object"})),
                strict: None,
                extra: Default::default(),
            },
        }]),
        response_format: Some(ResponseFormat {
            kind: "json_schema".to_string(),
            json_schema: Some(json!({
                "name": "answer",
                "schema": {
                    "type": "object",
                    "properties": {"answer": {"type": "string"}}
                }
            })),
            ..ResponseFormat::default()
        }),
        reasoning: Some(ReasoningOptions {
            effort: Some("high".to_string()),
            ..ReasoningOptions::default()
        }),
        extra: [("keep_alive".to_string(), json!("5m"))]
            .into_iter()
            .collect(),
        ..ChatRequest::default()
    };
    let mut stream = client
        .chat("llama3.2:1b", request, CallContext::new())
        .await
        .unwrap();
    while let Some(event) = stream.next().await {
        event.unwrap();
    }

    let captured = state.chat_requests.lock().unwrap();
    let body = &captured[0].body;
    let headers = &captured[0].headers;
    assert_eq!(
        headers.get("authorization").unwrap().to_str().unwrap(),
        "Bearer secret"
    );
    assert_eq!(headers.get("x-test").unwrap().to_str().unwrap(), "yes");
    assert_eq!(body["model"], "llama3.2:1b");
    assert_eq!(body["stream"], true);
    assert_eq!(body["messages"][0]["role"], "system");
    assert_eq!(body["messages"][0]["content"], "be nice");
    assert_eq!(body["messages"][1]["content"], "describe");
    assert_eq!(body["messages"][1]["images"], json!(["AAAA"]));
    assert_eq!(body["options"]["temperature"], 0.5);
    assert_eq!(body["options"]["top_p"], 0.75);
    assert_eq!(body["options"]["top_k"], 40);
    assert_eq!(body["options"]["num_ctx"], 8192);
    assert_eq!(body["options"]["num_predict"], 64);
    assert_eq!(body["options"]["stop"], json!(["END"]));
    assert_eq!(body["options"]["seed"], 7);
    assert_eq!(body["options"]["presence_penalty"], 0.125);
    assert_eq!(body["options"]["frequency_penalty"], 0.25);
    assert_eq!(
        body["format"],
        json!({"type": "object", "properties": {"answer": {"type": "string"}}})
    );
    assert_eq!(body["think"], "high");
    assert_eq!(body["keep_alive"], "5m");
    assert_eq!(body["tools"][0]["type"], "function");
    assert_eq!(body["tools"][0]["function"]["name"], "lookup");
}

#[tokio::test]
async fn rejects_remote_image_urls_with_a_clear_error() {
    let (base_url, _state) = fake_ollama().await;
    let client = OllamaClient::new(&ProviderConfig::new(
        "ollama",
        ProviderKind::Ollama,
        &base_url,
    ))
    .unwrap();
    let request = ChatRequest {
        model: "ignored".to_string(),
        messages: vec![Message::parts(
            Role::User,
            vec![ContentPart::ImageUrl {
                image_url: ImageUrl {
                    url: "https://example.com/cat.png".to_string(),
                    detail: None,
                },
            }],
        )],
        ..ChatRequest::default()
    };
    let error = match client
        .chat("llama3.2:1b", request, CallContext::new())
        .await
    {
        Ok(_) => panic!("expected a remote image URL to fail"),
        Err(error) => error,
    };
    assert_eq!(error.status, 400);
    assert!(
        error.message.contains("remote image URL"),
        "message: {}",
        error.message
    );
}
