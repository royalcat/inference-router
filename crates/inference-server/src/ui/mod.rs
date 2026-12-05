//! Topcoat web UI and the one-listener mount for the axum inference API.

pub mod batches;
pub mod dashboard;
pub mod login;
pub mod models;
pub mod providers;
pub mod requests;
pub mod settings;
pub mod tokens;

use std::sync::Arc;
use std::time::Duration;

use axum::Router;
use topcoat::asset::{Asset, AssetBundle, RouterBuilderAssetExt};
use topcoat::context::{Cx, context};
use topcoat::cookie::CookieLayer;
use topcoat::router::content::Html;
use topcoat::router::tower::TowerRoute;
use topcoat::router::{Router as TopcoatRouter, Slot, layout, module_router};
use topcoat::runtime::RuntimeLayer;
use topcoat::session::SessionLifetime;
use topcoat::view::{View, ViewExt, view};
use topcoat::{Result, tailwind};

use crate::app::ReloadableEngine;
use crate::config::Config;
use crate::crypto::MasterKey;
use crate::manage::service::ControlPlane;
use crate::oidc::OidcClient;
use crate::sessions::{SESSION_LIFETIME_DAYS, current, oops};
use crate::store::Store;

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
}

impl WebApp {
    pub fn new(
        store: Arc<dyn Store>,
        config: Arc<Config>,
        master_key: MasterKey,
        oidc: Option<OidcClient>,
        engine: Arc<ReloadableEngine>,
        control: ControlPlane,
    ) -> Self {
        Self {
            store,
            config,
            master_key,
            oidc,
            engine,
            control,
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
        .page(dashboard::page)
        .route(login::oidc_start)
        .route(login::oidc_callback)
        .route(login::bootstrap_login)
        .route(login::logout)
        .route(tokens::create)
        .route(tokens::revoke)
        .route(providers::create)
        .route(providers::toggle)
        .route(models::create_model)
        .route(models::create_deployment)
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
        .layer(CookieLayer::new())
        .layer(RuntimeLayer::new())
        .build()
}

#[layout("/")]
async fn shell(cx: &Cx, slot: Slot<'_>) -> Result<impl View> {
    let app = context::<WebApp>(cx);
    let signed_in = current(cx, &app.store).await?;
    Ok(view! {
        <!DOCTYPE html>
        <html lang="en">
            <head>
                <meta charset="utf-8">
                <meta name="viewport" content="width=device-width, initial-scale=1">
                <title>"inference-router"</title>
                topcoat::dev::script()
                topcoat::runtime::script()
                <link rel="stylesheet" href=(STYLESHEET)>
            </head>
            <body class="min-h-screen bg-background font-sans text-foreground">
                <div class="mx-auto flex min-h-screen w-full max-w-6xl">
                    <aside class="w-56 shrink-0 border-r border-border p-4">
                        <a class="text-lg font-semibold tracking-tight" href="/">"inference-router"</a>
                        if signed_in.is_some() {
                            <nav class="mt-6 space-y-1 text-sm">
                                <a class="block rounded px-2 py-1 hover:bg-card" href="/">"Dashboard"</a>
                                <a class="block rounded px-2 py-1 hover:bg-card" href="/models">"Models"</a>
                                <a class="block rounded px-2 py-1 hover:bg-card" href="/providers">"Providers"</a>
                                <a class="block rounded px-2 py-1 hover:bg-card" href="/tokens">"API tokens"</a>
                                <a class="block rounded px-2 py-1 hover:bg-card" href="/batches">"Batch jobs"</a>
                                <a class="block rounded px-2 py-1 hover:bg-card" href="/requests">"Requests"</a>
                                <a class="block rounded px-2 py-1 hover:bg-card" href="/settings">"Settings"</a>
                            </nav>
                        }
                    </aside>
                    <div class="flex min-w-0 flex-1 flex-col">
                        <header class="flex items-center justify-between border-b border-border px-6 py-4">
                            <p class="text-sm text-muted-foreground">"Inference API: " <code class="font-mono">"/v1"</code></p>
                            if let Some(user) = &signed_in {
                                <div class="flex items-center gap-3 text-sm">
                                    <span class="text-muted-foreground">(user.email.clone())</span>
                                    <form method="post" action="/logout">
                                        <button class="btn btn-outline" type="submit">"Sign out"</button>
                                    </form>
                                </div>
                            }
                        </header>
                        <main class="flex-1 px-6 py-8">(slot)</main>
                    </div>
                </div>
            </body>
        </html>
    })
}

/// Render a view into an HTML response for a `#[route]` handler.
pub async fn render_html(view: impl View, cx: &Cx) -> Result<Html<String>> {
    let handle = view.single().await?;
    Ok(Html(handle.render(cx)))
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

/// Format a timestamp for tables.
pub fn datetime(value: time::OffsetDateTime) -> String {
    value
        .format(&time::format_description::well_known::Rfc3339)
        .map(|formatted| formatted.replace('T', " ").chars().take(19).collect())
        .unwrap_or_default()
}

/// Format a duration in milliseconds.
pub fn millis(value: i64) -> String {
    if value >= 1000 {
        format!("{:.1}s", value as f64 / 1000.0)
    } else {
        format!("{value}ms")
    }
}

/// Render a page-level error.
pub fn page_error(message: &str) -> topcoat::Error {
    topcoat::Error::msg(message.to_string())
}

/// Render an internal error without leaking details.
pub fn internal(error: impl std::fmt::Display) -> topcoat::Error {
    oops(error)
}
