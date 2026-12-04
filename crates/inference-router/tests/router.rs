use std::sync::Arc;

use async_trait::async_trait;
use futures_util::StreamExt;
use inference_api::engine::{CallContext, ChatStream, Engine};
use inference_api::error::ApiError;
use inference_api::types::{
    Capabilities, ChatDelta, ChatEvent, ChatRequest, ContentPart, FinishReason, Message,
    MessageContent, Role,
};
use inference_router::catalog::{
    Catalog, Deployment, ProviderConfig, ProviderKind, RoutingPolicy, VirtualModel,
};
use inference_router::client::ProviderClient;
use inference_router::engine::{ProviderRegistry, RouterEngine};

struct FakeClient {
    name: &'static str,
    fail: bool,
}

#[async_trait]
impl ProviderClient for FakeClient {
    fn kind(&self) -> ProviderKind {
        ProviderKind::OpenAi
    }

    async fn chat(
        &self,
        upstream_model: &str,
        _request: ChatRequest,
        _context: CallContext,
    ) -> Result<ChatStream, ApiError> {
        if self.fail {
            return Err(ApiError::upstream(format!("{} is down", self.name)));
        }
        let name = self.name;
        let upstream_model = upstream_model.to_string();
        let events = vec![
            Ok(ChatEvent::Start {
                id: "chatcmpl-test".to_string(),
                model: upstream_model,
                created: 1,
                provider: Some(name.to_string()),
            }),
            Ok(ChatEvent::Delta {
                index: 0,
                delta: ChatDelta {
                    role: Some(Role::Assistant),
                    content: Some(format!("from {name}")),
                    ..ChatDelta::default()
                },
            }),
            Ok(ChatEvent::Finish {
                index: 0,
                reason: FinishReason::Stop,
            }),
            Ok(ChatEvent::Done),
        ];
        Ok(Box::pin(futures_util::stream::iter(events)))
    }
}

fn catalog() -> Catalog {
    let mut catalog = Catalog::new();
    catalog.add_provider(ProviderConfig::new(
        "primary",
        ProviderKind::OpenAi,
        "http://primary/v1",
    ));
    catalog.add_provider(ProviderConfig::new(
        "secondary",
        ProviderKind::OpenAi,
        "http://secondary/v1",
    ));
    let primary = Deployment::new("primary-deployment", "primary", "upstream-primary");
    let secondary =
        Deployment::new("secondary-deployment", "secondary", "upstream-secondary").with_priority(1);
    let model =
        VirtualModel::new("public-model", vec![primary, secondary]).with_policy(RoutingPolicy {
            kind: inference_router::catalog::PolicyKind::Priority,
            max_attempts: 2,
            fallback_on_error: true,
        });
    catalog.add_model(model);
    catalog
}

fn registry(primary_fails: bool) -> ProviderRegistry {
    let mut registry = ProviderRegistry::from_catalog(&catalog()).unwrap();
    registry.insert(
        "primary",
        Arc::new(FakeClient {
            name: "primary",
            fail: primary_fails,
        }),
    );
    registry.insert(
        "secondary",
        Arc::new(FakeClient {
            name: "secondary",
            fail: false,
        }),
    );
    registry
}

fn request(model: &str) -> ChatRequest {
    ChatRequest {
        model: model.to_string(),
        messages: vec![Message::user("hello")],
        ..ChatRequest::default()
    }
}

#[tokio::test]
async fn routes_to_the_first_deployment_and_rewrites_the_model() {
    let engine = RouterEngine::with_providers(catalog(), registry(false)).unwrap();
    let mut stream = engine
        .chat(request("public-model"), CallContext::new())
        .await
        .unwrap();
    match stream.next().await.unwrap().unwrap() {
        ChatEvent::Start {
            model, provider, ..
        } => {
            assert_eq!(model, "public-model");
            assert_eq!(provider.as_deref(), Some("primary"));
        }
        other => panic!("expected start, got {other:?}"),
    }
    let delta = stream.next().await.unwrap().unwrap();
    match delta {
        ChatEvent::Delta { delta, .. } => {
            assert_eq!(delta.content.as_deref(), Some("from primary"));
        }
        other => panic!("expected delta, got {other:?}"),
    }
}

#[tokio::test]
async fn falls_back_to_the_next_deployment_on_a_retryable_error() {
    let engine = RouterEngine::with_providers(catalog(), registry(true)).unwrap();
    let mut stream = engine
        .chat(request("public-model"), CallContext::new())
        .await
        .unwrap();
    match stream.next().await.unwrap().unwrap() {
        ChatEvent::Start { provider, .. } => {
            assert_eq!(provider.as_deref(), Some("secondary"));
        }
        other => panic!("expected start, got {other:?}"),
    }
}

#[tokio::test]
async fn capability_filter_skips_a_deployment_without_video() {
    let mut catalog = Catalog::new();
    catalog.add_provider(ProviderConfig::new(
        "text",
        ProviderKind::OpenAi,
        "http://text/v1",
    ));
    catalog.add_provider(ProviderConfig::new(
        "vision",
        ProviderKind::OpenAi,
        "http://vision/v1",
    ));
    let text = Deployment::new("text-deployment", "text", "text-model");
    let vision = Deployment::new("vision-deployment", "vision", "vision-model")
        .with_priority(1)
        .with_capabilities(Capabilities {
            chat: true,
            streaming: true,
            video: true,
            vision: true,
            ..Capabilities::new()
        });
    catalog.add_model(VirtualModel::new("public-model", vec![text, vision]));
    let mut registry = ProviderRegistry::from_catalog(&catalog).unwrap();
    registry.insert(
        "text",
        Arc::new(FakeClient {
            name: "text",
            fail: false,
        }),
    );
    registry.insert(
        "vision",
        Arc::new(FakeClient {
            name: "vision",
            fail: false,
        }),
    );
    let engine = RouterEngine::with_providers(catalog, registry).unwrap();

    let mut request = request("public-model");
    request.messages = vec![Message {
        role: Role::User,
        content: Some(MessageContent::Parts(vec![ContentPart::VideoUrl {
            video_url: inference_api::types::VideoUrl {
                url: "data:video/mp4;base64,AAAA".to_string(),
                mime_type: None,
                fps: None,
                max_frames: None,
            },
        }])),
        ..Message::default()
    }];
    let mut stream = engine.chat(request, CallContext::new()).await.unwrap();
    match stream.next().await.unwrap().unwrap() {
        ChatEvent::Start { provider, .. } => assert_eq!(provider.as_deref(), Some("vision")),
        other => panic!("expected start, got {other:?}"),
    }
}

#[tokio::test]
async fn missing_model_is_not_found() {
    let engine = RouterEngine::with_providers(catalog(), registry(false)).unwrap();
    let error = match engine.chat(request("missing"), CallContext::new()).await {
        Ok(_) => panic!("expected an error"),
        Err(error) => error,
    };
    assert_eq!(error.status, 404);
}
