use std::net::SocketAddr;

use base64::Engine as _;
use base64::engine::general_purpose::STANDARD;
use rand::Rng;

#[derive(Debug, thiserror::Error)]
pub enum ConfigError {
    #[error("missing required environment variable {0}")]
    Missing(&'static str),
    #[error("invalid value for {name}: {message}")]
    Invalid { name: &'static str, message: String },
    #[error("could not read .env: {0}")]
    Dotenv(#[from] dotenvy::Error),
}

#[derive(Debug, Clone)]
pub struct OidcConfig {
    pub issuer: String,
    pub client_id: String,
    pub client_secret: String,
    pub redirect_url: String,
    /// Audience for API bearer access tokens. Defaults to `client_id`.
    pub audience: Option<String>,
}

#[derive(Debug, Clone)]
pub struct Config {
    pub database_url: String,
    pub db_backend: Option<String>,
    pub bind: SocketAddr,
    pub master_key: [u8; 32],
    pub admin_emails: Vec<String>,
    pub public_url: Option<String>,
    pub oidc: Option<OidcConfig>,
    pub manage_enabled: bool,
    pub mcp_enabled: bool,
    pub mcp_allowed_hosts: Vec<String>,
    pub mcp_allowed_origins: Vec<String>,
}

impl Config {
    pub fn from_env() -> Result<Self, ConfigError> {
        dotenvy::dotenv().ok();
        let database_url = required("DATABASE_URL")?;
        let db_backend = std::env::var("INFERENCE_DB_BACKEND")
            .ok()
            .map(|value| value.trim().to_ascii_lowercase())
            .filter(|value| !value.is_empty());
        let bind = std::env::var("INFERENCE_BIND")
            .unwrap_or_else(|_| "127.0.0.1:8080".to_string())
            .parse()
            .map_err(|error| ConfigError::Invalid {
                name: "INFERENCE_BIND",
                message: format!("{error}"),
            })?;
        let master_key = match std::env::var("INFERENCE_MASTER_KEY") {
            Ok(value) if !value.trim().is_empty() => {
                let bytes =
                    STANDARD
                        .decode(value.trim())
                        .map_err(|error| ConfigError::Invalid {
                            name: "INFERENCE_MASTER_KEY",
                            message: format!("expected base64: {error}"),
                        })?;
                bytes.try_into().map_err(|_| ConfigError::Invalid {
                    name: "INFERENCE_MASTER_KEY",
                    message: "expected exactly 32 bytes".to_string(),
                })?
            }
            _ => {
                let mut key = [0u8; 32];
                rand::rng().fill_bytes(&mut key);
                tracing::warn!(
                    "INFERENCE_MASTER_KEY is unset; using an ephemeral key. Provider secrets will not survive restart."
                );
                key
            }
        };
        let admin_emails = std::env::var("INFERENCE_ADMIN_EMAILS")
            .unwrap_or_default()
            .split(',')
            .map(|email| email.trim().to_ascii_lowercase())
            .filter(|email| !email.is_empty())
            .collect();
        let public_url = std::env::var("INFERENCE_PUBLIC_URL")
            .ok()
            .map(|value| value.trim().trim_end_matches('/').to_string())
            .filter(|value| !value.is_empty());
        let oidc = match std::env::var("INFERENCE_OIDC_ISSUER") {
            Ok(issuer) if !issuer.trim().is_empty() => Some(OidcConfig {
                issuer: issuer.trim().to_string(),
                client_id: required("INFERENCE_OIDC_CLIENT_ID")?,
                client_secret: required("INFERENCE_OIDC_CLIENT_SECRET")?,
                redirect_url: required("INFERENCE_OIDC_REDIRECT_URL")?,
                audience: optional("INFERENCE_OIDC_AUDIENCE"),
            }),
            _ => None,
        };
        let manage_enabled = bool_env("INFERENCE_MANAGE_ENABLED", true);
        let mcp_enabled = bool_env("INFERENCE_MCP_ENABLED", true);
        let mcp_allowed_hosts = list_env("INFERENCE_MCP_ALLOWED_HOSTS");
        let mcp_allowed_origins = list_env("INFERENCE_MCP_ALLOWED_ORIGINS");
        Ok(Self {
            database_url,
            db_backend,
            bind,
            master_key,
            admin_emails,
            public_url,
            oidc,
            manage_enabled,
            mcp_enabled,
            mcp_allowed_hosts,
            mcp_allowed_origins,
        })
    }

    pub fn database_kind(&self) -> &str {
        if let Some(backend) = self.db_backend.as_deref() {
            return backend;
        }
        if self.database_url.starts_with("postgres://")
            || self.database_url.starts_with("postgresql://")
        {
            "postgres"
        } else {
            "turso"
        }
    }

    pub fn effective_public_url(&self) -> String {
        self.public_url
            .clone()
            .unwrap_or_else(|| format!("http://{}", self.bind))
    }
}

fn required(name: &'static str) -> Result<String, ConfigError> {
    std::env::var(name)
        .map(|value| value.trim().to_string())
        .ok()
        .filter(|value| !value.is_empty())
        .ok_or(ConfigError::Missing(name))
}

fn optional(name: &'static str) -> Option<String> {
    std::env::var(name)
        .ok()
        .map(|value| value.trim().to_string())
        .filter(|value| !value.is_empty())
}

fn bool_env(name: &'static str, default: bool) -> bool {
    optional(name)
        .map(|value| {
            matches!(
                value.to_ascii_lowercase().as_str(),
                "1" | "true" | "yes" | "on"
            )
        })
        .unwrap_or(default)
}

fn list_env(name: &'static str) -> Vec<String> {
    optional(name)
        .map(|value| {
            value
                .split(',')
                .map(str::trim)
                .filter(|item| !item.is_empty())
                .map(str::to_string)
                .collect()
        })
        .unwrap_or_default()
}
