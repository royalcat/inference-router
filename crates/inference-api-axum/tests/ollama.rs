use std::sync::{Arc, Mutex};

use async_trait::async_trait;
use axum::body::{Body, to_bytes};
use axum::http::{Request, StatusCode, header};
use inference_api::engine::{CallContext, ChatStream, Engine};
use inference_api::error::ApiError;
use inference_api::service::InferenceService;
use inference_api::testkit::FakeEngine;
use inference_api::types::{
    ChatRequest, ContentPart, MessageContent, ModelCard, PromptTokensDetails, Role, Usage,
};
use inference_api_axum::router::{ApiState, StaticTokenAuth, router};
use serde_json::{Map, Value, json};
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

fn get(uri: &str) -> Request<Body> {
    Request::builder().uri(uri).body(Body::empty()).unwrap()
}

async fn json_body(response: axum::response::Response) -> Value {
    let bytes = to_bytes(response.into_body(), usize::MAX).await.unwrap();
    serde_json::from_slice(&bytes).unwrap()
}

async fn body_text(response: axum::response::Response) -> String {
    let bytes = to_bytes(response.into_body(), usize::MAX).await.unwrap();
    String::from_utf8(bytes.to_vec()).unwrap()
}

fn parse_ndjson(text: &str) -> Vec<Value> {
    text.lines()
        .filter(|line| !line.trim().is_empty())
        .map(|line| serde_json::from_str(line).unwrap())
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
async fn version_and_tags_have_the_ollama_shape() {
    let response = app().oneshot(get("/api/version")).await.unwrap();
    assert_eq!(response.status(), StatusCode::OK);
    let value = json_body(response).await;
    assert_eq!(value["version"], "0.1.0-inference-router");

    let response = app().oneshot(get("/api/tags")).await.unwrap();
    assert_eq!(response.status(), StatusCode::OK);
    let value = json_body(response).await;
    let model = &value["models"][0];
    assert_eq!(model["name"], "test-model");
    assert_eq!(model["model"], "test-model");
    assert_eq!(model["size"], 0);
    assert_eq!(model["digest"], "");
    assert!(
        model["modified_at"]
            .as_str()
            .is_some_and(|value| value.ends_with('Z'))
    );
    assert_eq!(model["details"]["parent_model"], "");
    assert_eq!(model["details"]["format"], "");
    assert_eq!(model["details"]["family"], "");
    assert_eq!(model["details"]["families"], json!([]));
    assert_eq!(model["details"]["parameter_size"], "");
    assert_eq!(model["details"]["quantization_level"], "");
}

#[tokio::test]
async fn non_streaming_chat_returns_a_single_json_message() {
    let response = app()
        .oneshot(post(
            "/api/chat",
            json!({
                "model": "test-model",
                "messages": [{"role": "user", "content": "hi"}]
            }),
        ))
        .await
        .unwrap();

    assert_eq!(response.status(), StatusCode::OK);
    let value = json_body(response).await;
    assert_eq!(value["model"], "test-model");
    assert_eq!(value["message"]["role"], "assistant");
    assert_eq!(value["message"]["content"], "hello world");
    assert_eq!(value["done"], true);
    assert_eq!(value["done_reason"], "stop");
    assert_eq!(value["prompt_eval_count"], 7);
    assert_eq!(value["eval_count"], 3);
    assert!(
        value["created_at"]
            .as_str()
            .is_some_and(|value| value.ends_with('Z'))
    );
}

#[tokio::test]
async fn streaming_chat_emits_ndjson_with_a_done_line() {
    let response = app()
        .oneshot(post(
            "/api/chat",
            json!({
                "model": "test-model",
                "messages": [{"role": "user", "content": "hi"}],
                "stream": true
            }),
        ))
        .await
        .unwrap();

    assert_eq!(response.status(), StatusCode::OK);
    assert_eq!(
        response.headers()[header::CONTENT_TYPE],
        "application/x-ndjson"
    );
    let lines = parse_ndjson(&body_text(response).await);
    assert!(lines.len() >= 3, "{lines:?}");

    let mut content = String::new();
    for line in &lines[..lines.len() - 1] {
        assert_eq!(line["done"], false);
        assert_eq!(line["message"]["role"], "assistant");
        if let Some(chunk) = line["message"]["content"].as_str() {
            content.push_str(chunk);
        }
    }
    assert_eq!(content, "hello world");

    let last = lines.last().unwrap();
    assert_eq!(last["done"], true);
    assert_eq!(last["done_reason"], "stop");
    assert_eq!(last["message"]["content"], "");
    assert_eq!(last["prompt_eval_count"], 7);
    assert_eq!(last["eval_count"], 3);
}

#[tokio::test]
async fn non_streaming_generate_returns_the_completion() {
    let response = app()
        .oneshot(post(
            "/api/generate",
            json!({
                "model": "test-model",
                "system": "Be brief.",
                "prompt": "hi"
            }),
        ))
        .await
        .unwrap();

    assert_eq!(response.status(), StatusCode::OK);
    let value = json_body(response).await;
    assert_eq!(value["model"], "test-model");
    assert_eq!(value["response"], "hello world");
    assert_eq!(value["done"], true);
    assert_eq!(value["done_reason"], "stop");
    assert_eq!(value["prompt_eval_count"], 7);
    assert_eq!(value["eval_count"], 3);
}

#[tokio::test]
async fn streaming_generate_emits_response_chunks() {
    let response = app()
        .oneshot(post(
            "/api/generate",
            json!({
                "model": "test-model",
                "prompt": "hi",
                "stream": true
            }),
        ))
        .await
        .unwrap();

    assert_eq!(response.status(), StatusCode::OK);
    assert_eq!(
        response.headers()[header::CONTENT_TYPE],
        "application/x-ndjson"
    );
    let lines = parse_ndjson(&body_text(response).await);
    let mut content = String::new();
    for line in &lines {
        if let Some(chunk) = line["response"].as_str() {
            content.push_str(chunk);
        }
    }
    assert_eq!(content, "hello world");
    assert_eq!(lines.last().unwrap()["done"], true);
}

fn metrics_engine() -> FakeEngine {
    let mut usage = Usage::new(7, 3);
    usage.extra.insert(
        "ollama".to_string(),
        json!({
            "total_duration": 100,
            "load_duration": 20,
            "prompt_eval_duration": 30,
            "eval_duration": 40
        }),
    );
    usage.prompt_tokens_details = Some(PromptTokensDetails {
        cached_tokens: Some(2),
        ..PromptTokensDetails::default()
    });
    let mut metadata = Map::new();
    metadata.insert("ollama".to_string(), json!({"context": [1, 2, 3]}));
    FakeEngine::new("test-model")
        .with_usage(usage)
        .with_metadata(metadata)
}

#[tokio::test]
async fn generate_carries_raw_to_the_engine_and_rejects_conflicts() {
    let requests = Arc::new(Mutex::new(Vec::new()));
    let app = router(ApiState::new(InferenceService::from_engine(
        RecordingEngine {
            inner: FakeEngine::new("test-model"),
            requests: requests.clone(),
        },
    )));

    let response = app
        .clone()
        .oneshot(post(
            "/api/generate",
            json!({
                "model": "test-model",
                "prompt": "[INST] hi [/INST]",
                "raw": true,
                "options": {"num_ctx": 16384}
            }),
        ))
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::OK);
    {
        let recorded = requests.lock().unwrap();
        assert!(recorded[0].raw_prompt);
        assert_eq!(recorded[0].num_ctx, Some(16384));
    }

    let response = app
        .oneshot(post(
            "/api/generate",
            json!({
                "model": "test-model",
                "prompt": "hi",
                "raw": true,
                "system": "Be brief."
            }),
        ))
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::BAD_REQUEST);
    let value = json_body(response).await;
    assert!(
        value["error"]
            .as_str()
            .is_some_and(|error| error.contains("raw mode"))
    );
}

#[tokio::test]
async fn generate_and_chat_return_metrics_and_generate_returns_context() {
    let app = router(ApiState::new(InferenceService::from_engine(
        metrics_engine(),
    )));

    let response = app
        .clone()
        .oneshot(post(
            "/api/generate",
            json!({"model": "test-model", "prompt": "hi"}),
        ))
        .await
        .unwrap();
    let value = json_body(response).await;
    assert_eq!(value["context"], json!([1, 2, 3]));
    assert_eq!(value["total_duration"], 100);
    assert_eq!(value["load_duration"], 20);
    assert_eq!(value["prompt_eval_duration"], 30);
    assert_eq!(value["eval_duration"], 40);
    assert_eq!(value["prompt_eval_cached_count"], 2);

    let response = app
        .clone()
        .oneshot(post(
            "/api/generate",
            json!({"model": "test-model", "prompt": "hi", "raw": true}),
        ))
        .await
        .unwrap();
    let value = json_body(response).await;
    assert!(value.get("context").is_none());
    assert_eq!(value["total_duration"], 100);

    let response = app
        .oneshot(post(
            "/api/chat",
            json!({"model": "test-model", "messages": [{"role": "user", "content": "hi"}]}),
        ))
        .await
        .unwrap();
    let value = json_body(response).await;
    assert!(value.get("context").is_none());
    assert_eq!(value["total_duration"], 100);
    assert_eq!(value["eval_duration"], 40);
    assert_eq!(value["prompt_eval_cached_count"], 2);
}

#[tokio::test]
async fn streaming_generate_returns_context_and_metrics() {
    let app = router(ApiState::new(InferenceService::from_engine(
        metrics_engine(),
    )));
    let response = app
        .oneshot(post(
            "/api/generate",
            json!({"model": "test-model", "prompt": "hi", "stream": true}),
        ))
        .await
        .unwrap();
    let lines = parse_ndjson(&body_text(response).await);
    let last = lines.last().unwrap();
    assert_eq!(last["context"], json!([1, 2, 3]));
    assert_eq!(last["total_duration"], 100);
    assert_eq!(last["prompt_eval_cached_count"], 2);
}

#[tokio::test]
async fn embed_returns_vectors_and_usage() {
    let response = app()
        .oneshot(post(
            "/api/embed",
            json!({
                "model": "test-model",
                "input": ["one", "two"]
            }),
        ))
        .await
        .unwrap();

    assert_eq!(response.status(), StatusCode::OK);
    let value = json_body(response).await;
    assert_eq!(value["model"], "test-model");
    assert_eq!(value["embeddings"].as_array().unwrap().len(), 2);
    assert_eq!(value["embeddings"][0].as_array().unwrap().len(), 4);
    assert_eq!(value["prompt_eval_count"], 8);
}

#[tokio::test]
async fn legacy_embeddings_return_a_single_vector() {
    let response = app()
        .oneshot(post(
            "/api/embeddings",
            json!({
                "model": "test-model",
                "prompt": "one"
            }),
        ))
        .await
        .unwrap();

    assert_eq!(response.status(), StatusCode::OK);
    let value = json_body(response).await;
    assert_eq!(value["embedding"].as_array().unwrap().len(), 4);
}

#[tokio::test]
async fn show_unknown_model_returns_the_ollama_error_shape() {
    let response = app()
        .oneshot(post("/api/show", json!({"model": "missing"})))
        .await
        .unwrap();

    assert_eq!(response.status(), StatusCode::NOT_FOUND);
    let value = json_body(response).await;
    assert!(
        value["error"]
            .as_str()
            .is_some_and(|error| error.contains("missing"))
    );
}

#[tokio::test]
async fn show_known_model_reports_details_and_capabilities() {
    let response = app()
        .oneshot(post("/api/show", json!({"model": "test-model"})))
        .await
        .unwrap();

    assert_eq!(response.status(), StatusCode::OK);
    let value = json_body(response).await;
    assert_eq!(value["details"]["family"], "");
    let capabilities: Vec<&str> = value["capabilities"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(Value::as_str)
        .collect();
    assert!(capabilities.contains(&"completion"), "{capabilities:?}");
    assert!(capabilities.contains(&"tools"), "{capabilities:?}");
    assert!(capabilities.contains(&"vision"), "{capabilities:?}");
}

#[tokio::test]
async fn missing_token_returns_the_ollama_error_shape() {
    let state = ApiState::new(InferenceService::from_engine(FakeEngine::new("test-model")))
        .with_authenticator(Arc::new(StaticTokenAuth::new_token("secret")));
    let app = router(state);

    let missing = app.clone().oneshot(get("/api/tags")).await.unwrap();
    assert_eq!(missing.status(), StatusCode::UNAUTHORIZED);
    let value = json_body(missing).await;
    assert_eq!(value["error"], "invalid API token");

    let accepted = app
        .oneshot(
            Request::builder()
                .uri("/api/tags")
                .header(header::AUTHORIZATION, "Bearer secret")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(accepted.status(), StatusCode::OK);
}

#[tokio::test]
async fn images_reach_the_engine_as_canonical_data_urls() {
    let requests = Arc::new(Mutex::new(Vec::new()));
    let engine = RecordingEngine {
        inner: FakeEngine::new("vision-model"),
        requests: requests.clone(),
    };
    let app = router(ApiState::new(InferenceService::from_engine(engine)));

    let response = app
        .oneshot(post(
            "/api/chat",
            json!({
                "model": "vision-model",
                "messages": [{
                    "role": "user",
                    "content": "describe this",
                    "images": ["aGVsbG8="]
                }]
            }),
        ))
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::OK);

    let requests = requests.lock().unwrap();
    assert_eq!(requests.len(), 1);
    let message = &requests[0].messages[0];
    assert_eq!(message.role, Role::User);
    let MessageContent::Parts(parts) = message.content.as_ref().unwrap() else {
        panic!("expected multipart user content");
    };
    assert_eq!(parts.len(), 2);
    assert!(matches!(&parts[0], ContentPart::Text { text } if text == "describe this"));
    let ContentPart::ImageUrl { image_url } = &parts[1] else {
        panic!("expected an image part");
    };
    assert_eq!(image_url.url, "data:image/png;base64,aGVsbG8=");
}

#[tokio::test]
async fn options_and_json_format_map_onto_the_canonical_request() {
    let requests = Arc::new(Mutex::new(Vec::new()));
    let engine = RecordingEngine {
        inner: FakeEngine::new("test-model"),
        requests: requests.clone(),
    };
    let app = router(ApiState::new(InferenceService::from_engine(engine)));

    let response = app
        .oneshot(post(
            "/api/chat",
            json!({
                "model": "test-model",
                "messages": [{"role": "user", "content": "hi"}],
                "format": "json",
                "keep_alive": "5m",
                "options": {
                    "temperature": 0.2,
                    "top_p": 0.9,
                    "top_k": 5,
                    "num_ctx": 8192,
                    "num_predict": 64,
                    "stop": ["END"],
                    "seed": 42,
                    "presence_penalty": 0.1,
                    "frequency_penalty": 0.2
                }
            }),
        ))
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::OK);

    let requests = requests.lock().unwrap();
    let request = &requests[0];
    assert_eq!(request.max_tokens, Some(64));
    assert_eq!(request.num_ctx, Some(8192));
    assert_eq!(request.temperature, Some(0.2));
    assert_eq!(request.top_p, Some(0.9));
    assert_eq!(request.top_k, Some(5));
    assert_eq!(request.seed, Some(42));
    assert_eq!(request.presence_penalty, Some(0.1));
    assert_eq!(request.frequency_penalty, Some(0.2));
    assert_eq!(
        request.response_format.as_ref().map(|format| &format.kind),
        Some(&"json_object".to_string())
    );
}

#[tokio::test]
async fn ps_is_empty_and_model_management_is_not_supported() {
    let response = app().oneshot(get("/api/ps")).await.unwrap();
    assert_eq!(response.status(), StatusCode::OK);
    let value = json_body(response).await;
    assert_eq!(value["models"], json!([]));

    for (method, uri) in [
        ("POST", "/api/pull"),
        ("POST", "/api/create"),
        ("POST", "/api/copy"),
        ("DELETE", "/api/delete"),
        ("POST", "/api/push"),
        ("GET", "/api/blobs/sha256:abc"),
    ] {
        let response = app()
            .oneshot(
                Request::builder()
                    .method(method)
                    .uri(uri)
                    .header(header::CONTENT_TYPE, "application/json")
                    .body(Body::from("{}"))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::NOT_IMPLEMENTED, "{uri}");
        let value = json_body(response).await;
        assert_eq!(value["error"], "not supported by inference-router");
    }
}

#[tokio::test]
async fn unknown_model_chat_and_bad_json_use_the_ollama_error_shape() {
    let response = app()
        .oneshot(post(
            "/api/chat",
            json!({
                "model": "missing",
                "messages": [{"role": "user", "content": "hi"}]
            }),
        ))
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::NOT_FOUND);
    let value = json_body(response).await;
    assert!(value["error"].is_string());

    let response = app()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/api/chat")
                .header(header::CONTENT_TYPE, "application/json")
                .body(Body::from("{not json"))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::BAD_REQUEST);
    let value = json_body(response).await;
    assert!(
        value["error"]
            .as_str()
            .unwrap()
            .contains("invalid JSON body")
    );
}
