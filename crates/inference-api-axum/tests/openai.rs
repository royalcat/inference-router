use std::sync::Arc;

use axum::body::{Body, to_bytes};
use axum::http::{Request, StatusCode, header};
use inference_api::service::InferenceService;
use inference_api::testkit::FakeEngine;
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

#[tokio::test]
async fn lists_models_in_openai_shape() {
    let response = app()
        .oneshot(
            Request::builder()
                .uri("/v1/models")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::OK);
    let value = json_body(response).await;
    assert_eq!(value["object"], "list");
    assert_eq!(value["data"][0]["id"], "test-model");
    assert_eq!(value["data"][0]["object"], "model");
}

#[tokio::test]
async fn lists_models_in_openrouter_shape() {
    let response = app()
        .oneshot(
            Request::builder()
                .uri("/api/v1/models")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::OK);
    let value = json_body(response).await;
    assert_eq!(value["data"][0]["id"], "test-model");
    assert!(value["data"][0]["capabilities"]["chat"].as_bool().unwrap());
}

#[tokio::test]
async fn non_streaming_chat_aggregates_the_stream() {
    let response = app()
        .oneshot(post(
            "/v1/chat/completions",
            json!({
                "model": "test-model",
                "messages": [{"role": "user", "content": "hi"}]
            }),
        ))
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::OK);
    let value = json_body(response).await;
    assert_eq!(value["object"], "chat.completion");
    assert_eq!(value["choices"][0]["message"]["role"], "assistant");
    assert_eq!(value["choices"][0]["message"]["content"], "hello world");
    assert_eq!(value["usage"]["total_tokens"], 10);
}

#[tokio::test]
async fn streaming_chat_emits_sse_and_done() {
    let response = app()
        .oneshot(post(
            "/v1/chat/completions",
            json!({
                "model": "test-model",
                "messages": [{"role": "user", "content": "hi"}],
                "stream": true,
                "stream_options": {"include_usage": true}
            }),
        ))
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::OK);
    assert_eq!(
        response.headers()[header::CONTENT_TYPE],
        "text/event-stream"
    );
    let bytes = to_bytes(response.into_body(), usize::MAX).await.unwrap();
    let text = String::from_utf8(bytes.to_vec()).unwrap();
    assert!(text.contains("data: [DONE]"), "{text}");
    assert!(text.contains("\"content\":\"hello\""), "{text}");
    assert!(text.contains("\"total_tokens\":10"), "{text}");
}

#[tokio::test]
async fn embeddings_return_vectors() {
    let response = app()
        .oneshot(post(
            "/v1/embeddings",
            json!({
                "model": "test-model",
                "input": ["one", "two"]
            }),
        ))
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::OK);
    let value = json_body(response).await;
    assert_eq!(value["object"], "list");
    assert_eq!(value["data"].as_array().unwrap().len(), 2);
    assert_eq!(value["data"][0]["embedding"].as_array().unwrap().len(), 4);
    assert_eq!(value["usage"]["prompt_tokens"], 8);
}

#[tokio::test]
async fn multimodal_embedding_inputs_are_accepted() {
    let response = app()
        .oneshot(post(
            "/v1/embeddings",
            json!({
                "model": "test-model",
                "input": [{
                    "content": [
                        {"type": "text", "text": "a photo"},
                        {"type": "image_url", "image_url": {"url": "data:image/jpeg;base64,AAAA"}}
                    ]
                }],
                "dimensions": 768,
                "encoding_format": "float"
            }),
        ))
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::OK);
    let value = json_body(response).await;
    assert_eq!(value["data"].as_array().unwrap().len(), 1);
}

#[tokio::test]
async fn decisions_return_systemone_shape() {
    let response = app()
        .oneshot(post(
            "/v1/systemone",
            json!({
                "model": "test-model",
                "state": {"file": "x"},
                "questions": {"worth": {"type": "noul"}}
            }),
        ))
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::OK);
    let value = json_body(response).await;
    assert_eq!(value["answers"]["worth"]["noul"], 1.0);
    assert_eq!(value["usage"]["input_tokens"], 8);
    assert_eq!(value["usage"]["output_tokens"], 0);
}

struct DetailEngine;

#[async_trait::async_trait]
impl inference_api::engine::Engine for DetailEngine {
    fn models(&self) -> Vec<inference_api::types::ModelCard> {
        vec![
            inference_api::types::ModelCard::new("test-model").with_capabilities(
                inference_api::types::Capabilities {
                    decisions: true,
                    ..inference_api::types::Capabilities::new()
                },
            ),
        ]
    }

    async fn chat(
        &self,
        _request: inference_api::types::ChatRequest,
        _context: inference_api::engine::CallContext,
    ) -> Result<inference_api::engine::ChatStream, inference_api::error::ApiError> {
        Err(inference_api::error::ApiError::unsupported("chat"))
    }

    async fn decide(
        &self,
        _request: inference_api::types::DecisionRequest,
        _context: inference_api::engine::CallContext,
    ) -> Result<inference_api::types::DecisionResponse, inference_api::error::ApiError> {
        Err(
            inference_api::error::ApiError::invalid_request("some questions are invalid")
                .with_status(422)
                .with_detail(json!({
                    "invalid_questions": {"worth": "missing criteria"}
                })),
        )
    }
}

#[tokio::test]
async fn decisions_preserve_structured_error_detail() {
    let app = router(ApiState::new(InferenceService::from_engine(DetailEngine)));
    let response = app
        .oneshot(post(
            "/v1/systemone",
            json!({
                "model": "test-model",
                "state": {"file": "x"},
                "questions": {"worth": {"type": "noul"}}
            }),
        ))
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::UNPROCESSABLE_ENTITY);
    let value = json_body(response).await;
    assert_eq!(
        value["detail"]["invalid_questions"]["worth"],
        "missing criteria"
    );
}

#[tokio::test]
async fn static_token_auth_rejects_missing_and_accepts_bearer() {
    let state = ApiState::new(InferenceService::from_engine(FakeEngine::new("test-model")))
        .with_authenticator(Arc::new(StaticTokenAuth::new_token("secret")));
    let app = router(state);

    let missing = app
        .clone()
        .oneshot(
            Request::builder()
                .uri("/v1/models")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(missing.status(), StatusCode::UNAUTHORIZED);
    let value = json_body(missing).await;
    assert_eq!(value["error"]["type"], "authentication_error");

    let accepted = app
        .oneshot(
            Request::builder()
                .uri("/v1/models")
                .header(header::AUTHORIZATION, "Bearer secret")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(accepted.status(), StatusCode::OK);
}

#[tokio::test]
async fn unknown_model_is_a_not_found_error() {
    let response = app()
        .oneshot(post(
            "/v1/chat/completions",
            json!({
                "model": "missing",
                "messages": [{"role": "user", "content": "hi"}]
            }),
        ))
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::NOT_FOUND);
    let value = json_body(response).await;
    assert_eq!(value["error"]["type"], "not_found_error");
}
