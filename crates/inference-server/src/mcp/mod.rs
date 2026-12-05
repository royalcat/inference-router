//! Management MCP server over Streamable HTTP.
//!
//! The transport is stateless: every request authenticates independently and
//! carries the management bearer token. This keeps MCP usable behind multiple
//! replicas without shared session storage.

pub mod tools;

use std::sync::Arc;

use axum::extract::{Request, State};
use axum::http::{HeaderValue, StatusCode, header};
use axum::middleware::{self, Next};
use axum::response::{IntoResponse, Response};
use axum::routing::{any_service, get};
use axum::{Json, Router};
use rmcp::transport::streamable_http_server::session::never::NeverSessionManager;
use rmcp::transport::streamable_http_server::{StreamableHttpServerConfig, StreamableHttpService};
use serde_json::json;
use url::Url;

use crate::config::Config;
use crate::manage::auth::{AuthContext, ManageAuth};
use crate::manage::error::ManageError;
use crate::manage::service::ControlPlane;

#[derive(Clone)]
pub struct McpState {
    pub control: ControlPlane,
    pub auth: ManageAuth,
    pub config: Arc<Config>,
}

pub fn router(state: McpState) -> Router {
    let mut allowed_hosts = state.config.mcp_allowed_hosts.clone();
    if allowed_hosts.is_empty() {
        if let Ok(url) = Url::parse(&state.config.effective_public_url())
            && let Some(host) = url.host_str()
        {
            allowed_hosts.push(host.to_string());
            if let Some(port) = url.port() {
                allowed_hosts.push(format!("{host}:{port}"));
            }
        }
        allowed_hosts.push("localhost".to_string());
        allowed_hosts.push("127.0.0.1".to_string());
        allowed_hosts.push("::1".to_string());
        allowed_hosts.push(state.config.bind.ip().to_string());
        allowed_hosts.push(format!(
            "{}:{}",
            state.config.bind.ip(),
            state.config.bind.port()
        ));
    }

    let service = StreamableHttpService::new(
        {
            let control = state.control.clone();
            move || Ok(tools::RouterHandler::new(control.clone()))
        },
        Arc::new(NeverSessionManager::default()),
        {
            let mut config = StreamableHttpServerConfig::default()
                .with_legacy_session_mode(false)
                .with_allowed_hosts(allowed_hosts);
            if !state.config.mcp_allowed_origins.is_empty() {
                config = config.with_allowed_origins(state.config.mcp_allowed_origins.clone());
            }
            config
        },
    );

    let mcp = Router::new()
        .route("/mcp", any_service(service))
        .route_layer(middleware::from_fn_with_state(
            state.clone(),
            authenticate_mcp,
        ));

    mcp.route(
        "/.well-known/oauth-protected-resource",
        get(protected_resource),
    )
    .route(
        "/.well-known/oauth-protected-resource/mcp",
        get(protected_resource),
    )
    .with_state(state)
}

async fn authenticate_mcp(
    State(state): State<McpState>,
    mut request: Request,
    next: Next,
) -> Response {
    match state.auth.authenticate(request.headers()).await {
        Ok(context) => {
            request.extensions_mut().insert(context);
            next.run(request).await
        }
        Err(error) if error.status == StatusCode::UNAUTHORIZED => {
            let mut response = error.into_response();
            let metadata = format!(
                "{}/.well-known/oauth-protected-resource/mcp",
                state.config.effective_public_url()
            );
            let challenge = format!("Bearer resource_metadata=\"{metadata}\"");
            if let Ok(value) = HeaderValue::from_str(&challenge) {
                response
                    .headers_mut()
                    .insert(header::WWW_AUTHENTICATE, value);
            }
            response
        }
        Err(error) => error.into_response(),
    }
}

async fn protected_resource(State(state): State<McpState>) -> Json<serde_json::Value> {
    let public_url = state.config.effective_public_url();
    let issuer = state.config.oidc.as_ref().map(|oidc| oidc.issuer.clone());
    Json(json!({
        "resource": format!("{public_url}/mcp"),
        "authorization_servers": issuer.into_iter().collect::<Vec<_>>(),
        "scopes_supported": ["openid", "profile", "email"],
        "bearer_methods_supported": ["header"],
        "resource_name": "inference-router management",
    }))
}

pub fn auth_from_context(
    context: &rmcp::service::RequestContext<rmcp::RoleServer>,
) -> Result<AuthContext, rmcp::ErrorData> {
    let parts = context
        .extensions
        .get::<axum::http::request::Parts>()
        .ok_or_else(|| rmcp::ErrorData::invalid_request("missing HTTP request context", None))?;
    parts
        .extensions
        .get::<AuthContext>()
        .cloned()
        .ok_or_else(|| rmcp::ErrorData::invalid_request("missing authentication context", None))
}

pub fn tool_error(error: ManageError) -> rmcp::ErrorData {
    match error.status {
        StatusCode::BAD_REQUEST
        | StatusCode::FORBIDDEN
        | StatusCode::NOT_FOUND
        | StatusCode::CONFLICT => rmcp::ErrorData::invalid_request(error.message, None),
        _ => rmcp::ErrorData::internal_error(error.message, None),
    }
}

#[allow(dead_code)]
fn _state_type_check(_: &McpState) {}
