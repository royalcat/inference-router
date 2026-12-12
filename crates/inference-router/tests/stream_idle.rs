use std::convert::Infallible;
use std::time::Duration;

use axum::Router;
use axum::response::sse::{Event, Sse};
use axum::routing::post;
use futures_util::{Stream, StreamExt, stream};
use inference_api::engine::CallContext;
use inference_api::error::ErrorKind;
use inference_api::types::{ChatEvent, ChatRequest, Message};
use inference_router::catalog::{ProviderConfig, ProviderKind};
use inference_router::client::ProviderClient;
use inference_router::client::ollama::OllamaClient;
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

fn openai_chunk(content: &str) -> String {
    json!({
        "id": "chatcmpl-test",
        "object": "chat.completion.chunk",
        "created": 0,
        "model": "upstream",
        "choices": [{"index": 0, "delta": {"content": content}, "finish_reason": null}]
    })
    .to_string()
}

async fn openai_stall() -> Sse<impl Stream<Item = Result<Event, Infallible>>> {
    let first = Ok::<_, Infallible>(Event::default().data(openai_chunk("hi")));
    Sse::new(stream::iter(vec![first]).chain(stream::pending::<Result<Event, Infallible>>()))
}

async fn openai_steady() -> Sse<impl Stream<Item = Result<Event, Infallible>>> {
    let events = stream::unfold(0usize, |index| async move {
        match index {
            // 12 chunks over ~240 ms: longer than the idle deadline, so a
            // timer that failed to reset would fire before the stream ends.
            0..=11 => {
                tokio::time::sleep(Duration::from_millis(20)).await;
                let event = Ok::<_, Infallible>(Event::default().data(openai_chunk("chunk")));
                Some((event, index + 1))
            }
            _ => None,
        }
    });
    Sse::new(events)
}

async fn ollama_stall() -> Sse<impl Stream<Item = Result<Event, Infallible>>> {
    let line = json!({
        "model": "upstream",
        "created_at": "2026-01-01T00:00:00Z",
        "message": {"role": "assistant", "content": "hi"},
        "done": false
    })
    .to_string();
    let first = Ok::<_, Infallible>(Event::default().data(line));
    Sse::new(stream::iter(vec![first]).chain(stream::pending::<Result<Event, Infallible>>()))
}

fn request() -> ChatRequest {
    ChatRequest {
        model: "upstream".to_string(),
        messages: vec![Message::user("hi")],
        ..ChatRequest::default()
    }
}

#[tokio::test]
async fn openai_stream_times_out_when_the_upstream_stalls() {
    let base = serve(Router::new().route("/v1/chat/completions", post(openai_stall))).await;
    let client = OpenAiCompatibleClient::new(
        &ProviderConfig::new("p", ProviderKind::OpenAi, format!("{base}/v1"))
            .with_stream_idle_timeout_ms(200),
    )
    .unwrap();
    let mut stream = client
        .chat("upstream", request(), CallContext::new())
        .await
        .unwrap();
    let mut saw_delta = false;
    loop {
        match tokio::time::timeout(Duration::from_secs(2), stream.next()).await {
            Ok(Some(Ok(ChatEvent::Delta { .. }))) => saw_delta = true,
            Ok(Some(Ok(_))) => {}
            Ok(Some(Err(error))) => {
                assert_eq!(error.kind, ErrorKind::Timeout);
                assert!(saw_delta, "the first chunk should arrive before the stall");
                return;
            }
            Ok(None) => panic!("stream ended without an idle timeout"),
            Err(_) => panic!("idle timeout did not fire"),
        }
    }
}

#[tokio::test]
async fn openai_stream_chunks_reset_the_idle_deadline() {
    let base = serve(Router::new().route("/v1/chat/completions", post(openai_steady))).await;
    let client = OpenAiCompatibleClient::new(
        &ProviderConfig::new("p", ProviderKind::OpenAi, format!("{base}/v1"))
            .with_stream_idle_timeout_ms(200),
    )
    .unwrap();
    let mut stream = client
        .chat("upstream", request(), CallContext::new())
        .await
        .unwrap();
    loop {
        match tokio::time::timeout(Duration::from_secs(2), stream.next()).await {
            Ok(Some(Ok(ChatEvent::Done))) => return,
            Ok(Some(Ok(_))) => {}
            Ok(Some(Err(error))) => panic!("unexpected stream error: {error:?}"),
            Ok(None) => return,
            Err(_) => panic!("steady chunks should keep the stream alive"),
        }
    }
}

#[tokio::test]
async fn ollama_stream_times_out_when_the_upstream_stalls() {
    let base = serve(Router::new().route("/api/chat", post(ollama_stall))).await;
    let client = OllamaClient::new(
        &ProviderConfig::new("p", ProviderKind::Ollama, base).with_stream_idle_timeout_ms(200),
    )
    .unwrap();
    let mut stream = client
        .chat("upstream", request(), CallContext::new())
        .await
        .unwrap();
    loop {
        match tokio::time::timeout(Duration::from_secs(2), stream.next()).await {
            Ok(Some(Ok(_))) => {}
            Ok(Some(Err(error))) => {
                assert_eq!(error.kind, ErrorKind::Timeout);
                return;
            }
            Ok(None) => panic!("stream ended without an idle timeout"),
            Err(_) => panic!("idle timeout did not fire"),
        }
    }
}
