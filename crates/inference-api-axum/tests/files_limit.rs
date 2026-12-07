use axum::body::Body;
use axum::http::{Request, StatusCode, header};
use inference_api::service::{InferenceService, Limits};
use inference_api::testkit::FakeEngine;
use inference_api_axum::router::{ApiState, router};
use tower::ServiceExt;

const BOUNDARY: &str = "inference-router-test-boundary";

fn app(max_body_bytes: usize, files_max_body_bytes: usize) -> axum::Router {
    let service =
        InferenceService::from_engine(FakeEngine::new("test-model")).with_limits(Limits {
            max_body_bytes,
            files_max_body_bytes,
            ..Limits::default()
        });
    router(ApiState::new(service))
}

fn multipart_body(padding: usize) -> Vec<u8> {
    format!(
        "--{BOUNDARY}\r\n\
         Content-Disposition: form-data; name=\"file\"; filename=\"batch.jsonl\"\r\n\
         Content-Type: application/jsonl\r\n\r\n\
         {}\r\n\
         --{BOUNDARY}--\r\n",
        "x".repeat(padding)
    )
    .into_bytes()
}

fn upload(body: Vec<u8>) -> Request<Body> {
    Request::builder()
        .method("POST")
        .uri("/v1/files")
        .header(
            header::CONTENT_TYPE,
            format!("multipart/form-data; boundary={BOUNDARY}"),
        )
        .body(Body::from(body))
        .unwrap()
}

fn chat(body: Vec<u8>) -> Request<Body> {
    Request::builder()
        .method("POST")
        .uri("/v1/chat/completions")
        .header(header::CONTENT_TYPE, "application/json")
        .body(Body::from(body))
        .unwrap()
}

#[tokio::test]
async fn files_route_gets_its_own_body_limit() {
    // 2 KiB is over the general cap and under the files cap.
    let response = app(1024, 4096)
        .oneshot(upload(multipart_body(2048)))
        .await
        .unwrap();
    assert_ne!(
        response.status(),
        StatusCode::PAYLOAD_TOO_LARGE,
        "the files route should accept bodies above the general limit"
    );

    let response = app(1024, 4096)
        .oneshot(chat(vec![b'x'; 2048]))
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::PAYLOAD_TOO_LARGE);
}

#[tokio::test]
async fn files_route_rejects_bodies_above_its_limit_with_413() {
    let response = app(1024, 4096)
        .oneshot(upload(multipart_body(8192)))
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::PAYLOAD_TOO_LARGE);
}

#[tokio::test]
async fn zero_files_limit_disables_the_adapter_cap() {
    let response = app(1024, 0)
        .oneshot(upload(multipart_body(8192)))
        .await
        .unwrap();
    assert_ne!(response.status(), StatusCode::PAYLOAD_TOO_LARGE);
}
