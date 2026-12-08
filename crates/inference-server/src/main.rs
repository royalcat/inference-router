use std::sync::Arc;

use inference_server::app::build_api_with_live;
use inference_server::config::Config;
use inference_server::crypto::MasterKey;
use inference_server::db::Db;
use inference_server::live::LiveRequests;
use inference_server::manage::api::{ManageState, router as manage_router};
use inference_server::manage::auth::ManageAuth;
use inference_server::manage::service::ControlPlane;
use inference_server::mcp::{McpState, router as mcp_router};
use inference_server::oidc::OidcClient;
use inference_server::ui::{self, WebApp};
use tracing_subscriber::EnvFilter;

#[tokio::main]
async fn main() -> anyhow::Result<()> {
    tracing_subscriber::fmt()
        .with_env_filter(
            EnvFilter::try_from_default_env().unwrap_or_else(|_| EnvFilter::new("info,sqlx=warn")),
        )
        .init();

    let config = Arc::new(Config::from_env()?);
    let args: Vec<String> = std::env::args().collect();
    if args.get(1).map(String::as_str) == Some("admin")
        && args.get(2).map(String::as_str) == Some("bootstrap")
    {
        let email = args
            .iter()
            .position(|arg| arg == "--email")
            .and_then(|index| args.get(index + 1))
            .cloned()
            .unwrap_or_else(|| "admin@example.com".to_string());
        let db = Db::connect(&config.database_url, config.db_backend.as_deref()).await?;
        db.migrate().await?;
        let (_user_id, token) =
            inference_server::bootstrap::create(&db.store(), &email, "admin").await?;
        let base = config
            .public_url
            .clone()
            .unwrap_or_else(|| format!("http://{}", config.bind));
        println!("Open {base}/login/bootstrap?token={token}");
        return Ok(());
    }
    if args.get(1).map(String::as_str) == Some("admin")
        && args.get(2).map(String::as_str) == Some("management-token")
    {
        let db = Db::connect(&config.database_url, config.db_backend.as_deref()).await?;
        db.migrate().await?;
        let command = args
            .get(3)
            .map(String::as_str)
            .ok_or_else(|| anyhow::anyhow!("use create, list or revoke"))?;
        inference_server::cli::management_token(db.store(), command, &args[4..]).await?;
        return Ok(());
    }
    let db = Db::connect(&config.database_url, config.db_backend.as_deref()).await?;
    db.migrate().await?;
    let master_key = MasterKey::new(config.master_key);
    let store = db.store();
    let limits = config.limits();
    if limits.files_max_body_bytes == 0
        || limits.files_max_body_bytes > inference_server::batch::MAX_FILE_BYTES
    {
        tracing::warn!(
            files_max_body_bytes = limits.files_max_body_bytes,
            store_max_bytes = inference_server::batch::MAX_FILE_BYTES,
            "INFERENCE_FILES_MAX_BODY_BYTES is wider than the batch storage cap; larger uploads are read before being rejected"
        );
    }
    let live = std::sync::Arc::new(LiveRequests::new());
    let (api, engine, inference) = build_api_with_live(
        store.clone(),
        &master_key,
        limits,
        config.media_fetch_options(),
        live.clone(),
    )
    .await?;
    inference_server::batch::spawn_worker(store.clone(), inference);
    let oidc = config
        .oidc
        .clone()
        .map(|settings| OidcClient::new(settings, config.admin_emails.clone()));
    let control = ControlPlane::new(
        store.clone(),
        master_key.clone(),
        engine.clone(),
        config.clone(),
    );
    let auth = ManageAuth::new(store.clone(), oidc.clone());
    let mut control_router = if config.manage_enabled {
        manage_router(ManageState {
            control: control.clone(),
            auth: auth.clone(),
        })
    } else {
        axum::Router::new()
    };
    if config.mcp_enabled {
        control_router = control_router.merge(mcp_router(McpState {
            control: control.clone(),
            auth,
            config: config.clone(),
        }));
    }
    let web = WebApp::new(
        store,
        config.clone(),
        master_key,
        oidc,
        engine,
        control,
        live,
    );
    let app = ui::router(web, api, control_router);
    for route in app.routes() {
        tracing::debug!(path = route.path().as_str(), "registered route");
    }
    let listener = tokio::net::TcpListener::bind(config.bind).await?;
    tracing::info!(address = %config.bind, "inference-router listening");
    topcoat::serve(listener, app).await?;
    Ok(())
}
