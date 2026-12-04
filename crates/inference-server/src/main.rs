use std::sync::Arc;

use inference_server::app::build_api;
use inference_server::config::Config;
use inference_server::crypto::MasterKey;
use inference_server::db::Db;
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
    let db = Db::connect(&config.database_url, config.db_backend.as_deref()).await?;
    db.migrate().await?;
    let master_key = MasterKey::new(config.master_key);
    let store = db.store();
    let (api, engine, inference) = build_api(store.clone(), &master_key).await?;
    inference_server::batch::spawn_worker(store.clone(), inference);
    let oidc = config
        .oidc
        .clone()
        .map(|settings| OidcClient::new(settings, config.admin_emails.clone()));
    let web = WebApp::new(store, config.clone(), master_key, oidc, engine);
    let app = ui::router(web, api);
    for route in app.routes() {
        tracing::debug!(path = route.path().as_str(), "registered route");
    }
    let listener = tokio::net::TcpListener::bind(config.bind).await?;
    tracing::info!(address = %config.bind, "inference-router listening");
    topcoat::serve(listener, app).await?;
    Ok(())
}
