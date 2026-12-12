//! Topcoat web UI and the one-listener mount for the axum inference API.

pub mod batches;
pub mod components;
pub mod dashboard;
pub mod error;
pub mod fonts;
pub mod icons;
pub mod layout;
pub mod login;
pub mod models;
pub mod requests;
pub mod routing;
pub mod settings;
pub mod tokens;
pub mod users;

use std::sync::Arc;
use std::time::Duration;

use axum::Router;
use topcoat::asset::{Asset, AssetBundle, RouterBuilderAssetExt};
use topcoat::cookie::CookieLayer;
use topcoat::font::RouterBuilderFontExt;
use topcoat::router::tower::TowerRoute;
use topcoat::router::{Router as TopcoatRouter, module_router, not_found};
use topcoat::runtime::RuntimeLayer;
use topcoat::session::SessionLifetime;
use topcoat::tailwind;

use crate::app::ReloadableEngine;
use crate::config::Config;
use crate::crypto::MasterKey;
use crate::live::LiveRequests;
use crate::manage::service::ControlPlane;
use crate::oidc::OidcClient;
use crate::sessions::{SESSION_LIFETIME_DAYS, oops};
use crate::store::Store;
use crate::ui::fonts::GEIST;

// Route every unmatched URL through the layout so the shell's error boundary
// can render a branded not-found page instead of a bare 404 response.
not_found!("/");

pub const STYLESHEET: Asset = tailwind::stylesheet!();

/// State shared by every Topcoat page.
#[derive(Clone)]
pub struct WebApp {
    pub store: Arc<dyn Store>,
    pub config: Arc<Config>,
    pub master_key: MasterKey,
    pub oidc: Option<OidcClient>,
    pub engine: Arc<ReloadableEngine>,
    pub control: ControlPlane,
    pub live: Arc<LiveRequests>,
}

impl WebApp {
    pub fn new(
        store: Arc<dyn Store>,
        config: Arc<Config>,
        master_key: MasterKey,
        oidc: Option<OidcClient>,
        engine: Arc<ReloadableEngine>,
        control: ControlPlane,
        live: Arc<LiveRequests>,
    ) -> Self {
        Self {
            store,
            config,
            master_key,
            oidc,
            engine,
            control,
            live,
        }
    }

    /// Rebuild the provider/model graph after a management change.
    pub async fn reload(&self) {
        if let Err(error) = self.engine.reload().await {
            tracing::warn!(%error, "could not reload the routing catalog");
        }
    }
}

/// Load the staged asset bundle and build the full application router.
pub fn router(web: WebApp, api: Router, manage: Router) -> TopcoatRouter {
    let assets = AssetBundle::load()
        .expect("asset bundle next to the executable (run `topcoat asset bundle --package inference-server`)");
    router_with_assets(web, api, manage, assets)
}

pub fn router_with_assets(
    web: WebApp,
    api: Router,
    manage: Router,
    assets: AssetBundle,
) -> TopcoatRouter {
    module_router!()
        .font(GEIST)
        .layout(layout::shell)
        .page(not_found)
        .page(dashboard::page)
        .page(requests::detail)
        .page(routing::edit_model)
        .page(routing::edit_deployment)
        .page(login::bootstrap_login)
        .page(login::oidc_callback)
        .route(login::oidc_start)
        .route(login::logout)
        .route(tokens::create)
        .route(tokens::update_logging)
        .route(tokens::revoke)
        .route(routing::create_model)
        .route(routing::update_model)
        .route(routing::toggle_model)
        .route(routing::delete_model)
        .route(routing::create_deployment)
        .route(routing::update_deployment)
        .route(routing::toggle_deployment)
        .route(routing::delete_deployment)
        .route(routing::create_provider)
        .route(routing::toggle_provider)
        .route(routing::toggle_inline_media)
        .route(routing::update_stream_idle_timeout)
        .route(users::update_role)
        .route(users::update_status)
        .route(batches::download)
        .route(batches::cancel)
        .route(settings::create_management_token)
        .route(settings::revoke_management_token)
        .route(TowerRoute::any("/v1/{*rest}", api.clone()))
        .route(TowerRoute::any("/api/{*rest}", api.clone()))
        .route(TowerRoute::any("/api/v1/{*rest}", api.clone()))
        .route(TowerRoute::any("/health", api))
        .route(TowerRoute::any("/manage/{*rest}", manage.clone()))
        .route(TowerRoute::any("/manage", manage.clone()))
        .route(TowerRoute::any("/mcp", manage.clone()))
        .route(TowerRoute::any(
            "/.well-known/oauth-protected-resource",
            manage.clone(),
        ))
        .route(TowerRoute::any(
            "/.well-known/oauth-protected-resource/{*rest}",
            manage,
        ))
        .assets(assets)
        .with(web)
        .with(SessionLifetime(Duration::from_secs(
            SESSION_LIFETIME_DAYS as u64 * 24 * 60 * 60,
        )))
        .layer(error::branded)
        .layer(CookieLayer::new())
        .layer(RuntimeLayer::new())
        .build()
}

/// Format a timestamp for tables.
pub fn datetime(value: time::OffsetDateTime) -> String {
    value
        .format(&time::format_description::well_known::Rfc3339)
        .map(|formatted| formatted.replace('T', " ").chars().take(19).collect())
        .unwrap_or_default()
}

/// Format a timestamp as a short relative age.
pub fn relative(value: time::OffsetDateTime) -> String {
    let seconds = (time::OffsetDateTime::now_utc() - value)
        .whole_seconds()
        .max(0);
    if seconds < 45 {
        "just now".to_string()
    } else if seconds < 90 {
        "1m ago".to_string()
    } else if seconds < 3600 {
        format!("{}m ago", seconds / 60)
    } else if seconds < 86_400 {
        format!("{}h ago", seconds / 3600)
    } else {
        format!("{}d ago", seconds / 86_400)
    }
}

/// Format an integer with thousands separators.
pub fn thousands(value: i64) -> String {
    let digits = value.abs().to_string();
    let mut formatted = String::with_capacity(digits.len() + digits.len() / 3);
    for (index, character) in digits.chars().enumerate() {
        if index > 0 && (digits.len() - index).is_multiple_of(3) {
            formatted.push(',');
        }
        formatted.push(character);
    }
    if value < 0 {
        format!("-{formatted}")
    } else {
        formatted
    }
}

/// Format a large integer compactly (`3.24M`, `12.4k`).
pub fn compact(value: i64) -> String {
    let value = value as f64;
    if value >= 1_000_000_000.0 {
        format!("{:.2}B", value / 1_000_000_000.0)
    } else if value >= 1_000_000.0 {
        format!("{:.2}M", value / 1_000_000.0)
    } else if value >= 10_000.0 {
        format!("{:.1}k", value / 1_000.0)
    } else {
        format!("{}", value as i64)
    }
}

/// Format a monetary amount with enough precision to stay useful.
pub fn money(value: f64) -> String {
    if value != 0.0 && value.abs() < 1.0 {
        format!("${value:.4}")
    } else {
        format!("${value:.2}")
    }
}

/// Format a duration in milliseconds.
pub fn millis(value: i64) -> String {
    if value >= 1000 {
        format!("{:.1}s", value as f64 / 1000.0)
    } else {
        format!("{value}ms")
    }
}

/// A client-safe validation error for a UI handler.
///
/// The UI error handling renders it as a 400 page with the message.
pub fn page_error(message: &str) -> topcoat::Error {
    topcoat::router::error::bad_request(message).into()
}

/// Render an internal error without leaking details.
pub fn internal(error: impl std::fmt::Display) -> topcoat::Error {
    oops(error)
}

/// Map a management error onto the matching response status for the UI.
///
/// The error boundary or the branded error layer renders the response, so the
/// concrete router error type decides both the status and the message shown.
pub fn manage_error(failure: crate::manage::error::ManageError) -> topcoat::Error {
    use topcoat::router::StatusCode;
    use topcoat::router::error as router_error;

    match failure.status {
        StatusCode::UNAUTHORIZED => router_error::unauthorized().into(),
        StatusCode::FORBIDDEN => router_error::forbidden().into(),
        StatusCode::NOT_FOUND => router_error::not_found().into(),
        status if status.is_client_error() => router_error::bad_request(&failure.message).into(),
        _ => topcoat::Error::msg(failure.message),
    }
}

/// Record an admin action without failing the request.
pub async fn audit(
    store: &Arc<dyn Store>,
    actor: Option<uuid::Uuid>,
    action: &str,
    target: Option<&str>,
) {
    if let Err(error) = store.audit(actor, action, target, None).await {
        tracing::warn!(%error, "could not write audit log");
    }
}
