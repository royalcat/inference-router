//! Minimal embedded server.
//!
//! Run with:
//! `cargo run -p inference-api-axum --example serve`

use inference_api::service::InferenceService;
use inference_api::testkit::FakeEngine;
use inference_api_axum::router::{ApiState, router};

#[tokio::main]
async fn main() -> Result<(), Box<dyn std::error::Error>> {
    let service = InferenceService::from_engine(FakeEngine::new("demo"));
    let app = router(ApiState::new(service));
    let listener = tokio::net::TcpListener::bind("127.0.0.1:8080").await?;
    println!("demo engine on http://127.0.0.1:8080/v1/models");
    axum::serve(listener, app).await?;
    Ok(())
}
