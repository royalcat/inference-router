use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use axum::body::Body;
use axum::extract::State;
use axum::http::{HeaderMap, StatusCode, header};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use axum::{Json, Router};
use base64::Engine as _;
use inference_api::engine::{CallContext, Engine};
use inference_api::error::ErrorKind;
use inference_api::types::{
    Capabilities, ChatRequest, ContentPart, DecisionRequest, EmbeddingInput, EmbeddingRequest,
    FilePart, ImageUrl, Message, MessageContent, Role, VideoUrl,
};
use inference_router::catalog::{Catalog, Deployment, ProviderConfig, ProviderKind, VirtualModel};
use inference_router::client::media::MediaFetchOptions;
use inference_router::engine::RouterEngine;
use serde_json::{Value, json};

const PNG: &[u8] = b"\x89PNG\r\n\x1a\nfake-png";
const VIDEO: &[u8] = b"fake-mp4";
const FILE: &[u8] = b"report body";

#[derive(Clone, Default)]
struct MediaState {
    chat_requests: Arc<Mutex<Vec<Value>>>,
    embedding_requests: Arc<Mutex<Vec<Value>>>,
    decision_requests: Arc<Mutex<Vec<Value>>>,
    media_requests: Arc<Mutex<Vec<(String, HeaderMap)>>>,
    media_hits: Arc<AtomicUsize>,
}

async fn upstream_chat(State(state): State<MediaState>, Json(body): Json<Value>) -> Response {
    state.chat_requests.lock().unwrap().push(body);
    Response::builder()
        .status(StatusCode::OK)
        .header(header::CONTENT_TYPE, "text/event-stream")
        .body(Body::from("data: [DONE]\n\n"))
        .unwrap()
}

async fn upstream_embeddings(State(state): State<MediaState>, Json(body): Json<Value>) -> Response {
    state.embedding_requests.lock().unwrap().push(body);
    Json(json!({
        "object": "list",
        "model": "upstream-model",
        "data": [{"object": "embedding", "index": 0, "embedding": [0.1]}]
    }))
    .into_response()
}

async fn upstream_decision(State(state): State<MediaState>, Json(body): Json<Value>) -> Response {
    state.decision_requests.lock().unwrap().push(body);
    Json(json!({"model": "upstream-model", "answers": {}})).into_response()
}

async fn upstream_file() -> Response {
    Response::builder()
        .status(StatusCode::OK)
        .header(header::CONTENT_TYPE, "text/plain")
        .header(
            header::CONTENT_DISPOSITION,
            "attachment; filename=\"report.txt\"",
        )
        .body(Body::from(FILE))
        .unwrap()
}

async fn media_png(State(state): State<MediaState>, headers: HeaderMap) -> Response {
    note_media(&state, "/image.png", headers);
    Response::builder()
        .status(StatusCode::OK)
        .header(header::CONTENT_TYPE, "image/png")
        .body(Body::from(PNG))
        .unwrap()
}

async fn media_video(State(state): State<MediaState>, headers: HeaderMap) -> Response {
    note_media(&state, "/video.mp4", headers);
    Response::builder()
        .status(StatusCode::OK)
        .header(header::CONTENT_TYPE, "video/mp4")
        .body(Body::from(VIDEO))
        .unwrap()
}

async fn media_file(State(state): State<MediaState>, headers: HeaderMap) -> Response {
    note_media(&state, "/file.txt", headers);
    Response::builder()
        .status(StatusCode::OK)
        .header(header::CONTENT_TYPE, "text/plain")
        .body(Body::from(FILE))
        .unwrap()
}

async fn media_wrong_type(State(state): State<MediaState>, headers: HeaderMap) -> Response {
    note_media(&state, "/thing.bin", headers);
    Response::builder()
        .status(StatusCode::OK)
        .header(header::CONTENT_TYPE, "text/plain")
        .body(Body::from("not an image"))
        .unwrap()
}

fn note_media(state: &MediaState, path: &str, headers: HeaderMap) {
    state.media_hits.fetch_add(1, Ordering::SeqCst);
    state
        .media_requests
        .lock()
        .unwrap()
        .push((path.to_string(), headers));
}

async fn fake_upstream() -> (String, MediaState) {
    let state = MediaState::default();
    let app = Router::new()
        .route("/v1/chat/completions", post(upstream_chat))
        .route("/v1/embeddings", post(upstream_embeddings))
        .route("/v1/systemone", post(upstream_decision))
        .route("/v1/files/file-abc/content", get(upstream_file))
        .route("/image.png", get(media_png))
        .route("/video.mp4", get(media_video))
        .route("/file.txt", get(media_file))
        .route("/thing.bin", get(media_wrong_type))
        .with_state(state.clone());
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    tokio::spawn(async move {
        axum::serve(listener, app).await.unwrap();
    });
    (format!("http://{address}"), state)
}

fn capabilities() -> Capabilities {
    Capabilities {
        chat: true,
        embeddings: true,
        decisions: true,
        streaming: true,
        tools: true,
        vision: true,
        video: true,
        audio: true,
        json_mode: true,
        reasoning: true,
    }
}

fn engine(base_url: &str, inline_media: bool, media: MediaFetchOptions) -> RouterEngine {
    let mut catalog = Catalog::new();
    catalog.add_provider(
        ProviderConfig::new("provider", ProviderKind::OpenAi, format!("{base_url}/v1"))
            .with_api_key("provider-secret")
            .with_inline_media(inline_media),
    );
    let deployment = Deployment::new("deployment", "provider", "upstream-model")
        .with_capabilities(capabilities());
    catalog.add_model(VirtualModel::new("test-model", vec![deployment]));
    RouterEngine::with_media_options(catalog, media).unwrap()
}

fn test_options() -> MediaFetchOptions {
    MediaFetchOptions {
        allow_private: true,
        timeout: Duration::from_secs(5),
        ..MediaFetchOptions::default()
    }
}

fn image_part(url: &str) -> Message {
    Message {
        role: Role::User,
        content: Some(MessageContent::Parts(vec![ContentPart::ImageUrl {
            image_url: ImageUrl {
                url: url.to_string(),
                detail: None,
            },
        }])),
        ..Message::default()
    }
}

fn chat_request(messages: Vec<Message>) -> ChatRequest {
    ChatRequest {
        model: "test-model".to_string(),
        messages,
        ..ChatRequest::default()
    }
}

async fn run_chat(engine: &RouterEngine, request: ChatRequest) {
    let _ = engine.chat(request, CallContext::new()).await.unwrap();
}

async fn run_chat_error(
    engine: &RouterEngine,
    request: ChatRequest,
) -> inference_api::error::ApiError {
    match engine.chat(request, CallContext::new()).await {
        Ok(_) => panic!("expected the chat request to fail"),
        Err(error) => error,
    }
}

#[tokio::test]
async fn inlines_images_videos_and_deduplicates_urls() {
    let (base, state) = fake_upstream().await;
    let engine = engine(&base, true, test_options());
    let image = format!("{base}/image.png");
    let video = format!("{base}/video.mp4");
    let messages = vec![Message {
        role: Role::User,
        content: Some(MessageContent::Parts(vec![
            ContentPart::ImageUrl {
                image_url: ImageUrl {
                    url: image.clone(),
                    detail: None,
                },
            },
            ContentPart::ImageUrl {
                image_url: ImageUrl {
                    url: image,
                    detail: None,
                },
            },
            ContentPart::VideoUrl {
                video_url: VideoUrl {
                    url: video,
                    mime_type: None,
                    fps: None,
                    max_frames: None,
                },
            },
        ])),
        ..Message::default()
    }];
    run_chat(&engine, chat_request(messages)).await;

    let body = state.chat_requests.lock().unwrap()[0].clone();
    let parts = body["messages"][0]["content"].as_array().unwrap();
    assert!(
        parts[0]["image_url"]["url"]
            .as_str()
            .unwrap()
            .starts_with("data:image/png;base64,")
    );
    assert_eq!(parts[0]["image_url"]["url"], parts[1]["image_url"]["url"]);
    assert!(
        parts[2]["video_url"]["url"]
            .as_str()
            .unwrap()
            .starts_with("data:video/mp4;base64,")
    );
    assert_eq!(parts[2]["video_url"]["mime_type"], "video/mp4");
    assert_eq!(state.media_hits.load(Ordering::SeqCst), 2);

    let media = state.media_requests.lock().unwrap();
    assert!(media.iter().all(|(_, headers)| {
        !headers.contains_key(header::AUTHORIZATION) && !headers.contains_key("x-provider")
    }));
}

#[tokio::test]
async fn inlines_file_data_urls_and_provider_file_ids() {
    let (base, state) = fake_upstream().await;
    let engine = engine(&base, true, test_options());
    let file_url = format!("{base}/file.txt");
    let messages = vec![Message {
        role: Role::User,
        content: Some(MessageContent::Parts(vec![
            ContentPart::File {
                file: FilePart {
                    file_id: None,
                    filename: Some("remote.txt".to_string()),
                    file_data: Some(file_url.clone()),
                },
            },
            ContentPart::File {
                file: FilePart {
                    file_id: Some("file-abc".to_string()),
                    filename: None,
                    file_data: None,
                },
            },
            ContentPart::File {
                file: FilePart {
                    file_id: Some(file_url),
                    filename: None,
                    file_data: None,
                },
            },
            ContentPart::File {
                file: FilePart {
                    file_id: None,
                    filename: Some("inline.txt".to_string()),
                    file_data: Some("data:text/plain;base64,aGVsbG8=".to_string()),
                },
            },
        ])),
        ..Message::default()
    }];
    run_chat(&engine, chat_request(messages)).await;

    let body = state.chat_requests.lock().unwrap()[0].clone();
    let parts = body["messages"][0]["content"].as_array().unwrap();
    let expected = base64::engine::general_purpose::STANDARD.encode(FILE);
    assert_eq!(parts[0]["file"]["file_data"], expected);
    assert_eq!(parts[1]["file"]["file_data"], expected);
    assert_eq!(parts[1]["file"]["filename"], "report.txt");
    assert!(parts[1]["file"].get("file_id").is_none());
    assert_eq!(parts[2]["file"]["file_data"], expected);
    assert!(parts[2]["file"].get("file_id").is_none());
    assert_eq!(parts[3]["file"]["file_data"], "aGVsbG8=");
}

#[tokio::test]
async fn disabled_provider_passes_urls_through() {
    let (base, state) = fake_upstream().await;
    let engine = engine(&base, false, test_options());
    let image = format!("{base}/image.png");
    run_chat(&engine, chat_request(vec![image_part(&image)])).await;

    let body = state.chat_requests.lock().unwrap()[0].clone();
    assert_eq!(body["messages"][0]["content"][0]["image_url"]["url"], image);
    assert_eq!(state.media_hits.load(Ordering::SeqCst), 0);
}

#[tokio::test]
async fn inlines_multimodal_embedding_inputs() {
    let (base, state) = fake_upstream().await;
    let engine = engine(&base, true, test_options());
    let image = format!("{base}/image.png");
    let request = EmbeddingRequest {
        model: "test-model".to_string(),
        input: EmbeddingInput::Content(vec![json!({
            "content": [{"type": "image_url", "image_url": {"url": image}}]
        })]),
        ..EmbeddingRequest::default()
    };
    engine
        .embeddings(request, CallContext::new())
        .await
        .unwrap();

    let body = state.embedding_requests.lock().unwrap()[0].clone();
    let url = body["input"][0]["content"][0]["image_url"]["url"]
        .as_str()
        .unwrap();
    assert!(url.starts_with("data:image/png;base64,"));
}

#[tokio::test]
async fn inlines_decision_media() {
    let (base, state) = fake_upstream().await;
    let engine = engine(&base, true, test_options());
    let image = format!("{base}/image.png");
    let video = format!("{base}/video.mp4");
    let request = DecisionRequest {
        model: Some("test-model".to_string()),
        images: vec![json!(image), json!({"url": image})],
        videos: vec![json!(video)],
        ..DecisionRequest::default()
    };
    engine.decide(request, CallContext::new()).await.unwrap();

    let body = state.decision_requests.lock().unwrap()[0].clone();
    assert!(
        body["images"][0]
            .as_str()
            .unwrap()
            .starts_with("data:image/png;base64,")
    );
    assert!(
        body["images"][1]["url"]
            .as_str()
            .unwrap()
            .starts_with("data:image/png;base64,")
    );
    assert!(
        body["videos"][0]
            .as_str()
            .unwrap()
            .starts_with("data:video/mp4;base64,")
    );
}

#[tokio::test]
async fn private_addresses_are_blocked_by_default() {
    let (base, _) = fake_upstream().await;
    let engine = engine(&base, true, MediaFetchOptions::default());
    let error = run_chat_error(
        &engine,
        chat_request(vec![image_part(&format!("{base}/image.png"))]),
    )
    .await;
    assert_eq!(error.kind, ErrorKind::InvalidRequest);
}

#[tokio::test]
async fn rejects_media_above_the_byte_limit() {
    let (base, _) = fake_upstream().await;
    let engine = engine(
        &base,
        true,
        MediaFetchOptions {
            allow_private: true,
            max_bytes: 4,
            ..MediaFetchOptions::default()
        },
    );
    let error = run_chat_error(
        &engine,
        chat_request(vec![image_part(&format!("{base}/image.png"))]),
    )
    .await;
    assert_eq!(error.kind, ErrorKind::InvalidRequest);
}

#[tokio::test]
async fn rejects_media_with_an_unsupported_type() {
    let (base, _) = fake_upstream().await;
    let engine = engine(&base, true, test_options());
    let error = run_chat_error(
        &engine,
        chat_request(vec![image_part(&format!("{base}/thing.bin"))]),
    )
    .await;
    assert_eq!(error.kind, ErrorKind::InvalidRequest);
}
