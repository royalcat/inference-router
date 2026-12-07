use std::net::SocketAddr;
use std::time::Duration;

use base64::Engine as _;
use base64::engine::general_purpose::STANDARD;
use inference_api::service::Limits;
use inference_router::client::media::MediaFetchOptions;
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
    /// `INFERENCE_REQUEST_TIMEOUT_SECS`; `None` keeps the library default,
    /// `Some(0)` disables the limit.
    pub request_timeout_secs: Option<u64>,
    /// `INFERENCE_STREAM_IDLE_TIMEOUT_SECS`; `None` keeps the library default,
    /// `Some(0)` disables the limit.
    pub stream_idle_timeout_secs: Option<u64>,
    /// `INFERENCE_MAX_BODY_BYTES`; `None` keeps the library default.
    pub max_body_bytes: Option<usize>,
    /// `INFERENCE_FILES_MAX_BODY_BYTES`; `None` inherits the effective
    /// `max_body_bytes`, `Some(0)` disables the `/v1/files` HTTP cap.
    pub files_max_body_bytes: Option<usize>,
    /// `INFERENCE_MEDIA_FETCH_ALLOW_PRIVATE`; allows provider media inlining to
    /// fetch loopback and private addresses.
    pub media_fetch_allow_private: bool,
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
        let request_timeout_secs = number_env("INFERENCE_REQUEST_TIMEOUT_SECS")?;
        let stream_idle_timeout_secs = number_env("INFERENCE_STREAM_IDLE_TIMEOUT_SECS")?;
        let max_body_bytes = usize_env("INFERENCE_MAX_BODY_BYTES")?;
        let files_max_body_bytes = usize_env("INFERENCE_FILES_MAX_BODY_BYTES")?;
        let media_fetch_allow_private = bool_env("INFERENCE_MEDIA_FETCH_ALLOW_PRIVATE", false);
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
            request_timeout_secs,
            stream_idle_timeout_secs,
            max_body_bytes,
            files_max_body_bytes,
            media_fetch_allow_private,
        })
    }

    /// Execution limits for the inference service.
    ///
    /// Unset variables keep the library defaults (600 s request, 300 s stream
    /// idle, 32 MiB body); `0` disables a timeout or the `/v1/files` HTTP cap.
    pub fn limits(&self) -> Limits {
        let defaults = Limits::default();
        let (max_body_bytes, files_max_body_bytes) =
            resolve_body_limits(self.max_body_bytes, self.files_max_body_bytes);
        Limits {
            max_body_bytes,
            files_max_body_bytes,
            max_batch_items: defaults.max_batch_items,
            request_timeout: timeout(self.request_timeout_secs, defaults.request_timeout),
            stream_idle_timeout: timeout(
                self.stream_idle_timeout_secs,
                defaults.stream_idle_timeout,
            ),
        }
    }

    /// Media fetch policy for provider-side inlining.
    pub fn media_fetch_options(&self) -> MediaFetchOptions {
        MediaFetchOptions {
            allow_private: self.media_fetch_allow_private,
            ..MediaFetchOptions::default()
        }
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

fn number_env(name: &'static str) -> Result<Option<u64>, ConfigError> {
    optional(name)
        .map(|value| {
            value.parse::<u64>().map_err(|error| ConfigError::Invalid {
                name,
                message: format!("expected a whole number of seconds or bytes: {error}"),
            })
        })
        .transpose()
}

fn usize_env(name: &'static str) -> Result<Option<usize>, ConfigError> {
    number_env(name)?
        .map(|value| {
            usize::try_from(value).map_err(|_| ConfigError::Invalid {
                name,
                message: "value does not fit in usize".to_string(),
            })
        })
        .transpose()
}

/// The global body cap and the `/v1/files` cap. An unset files cap inherits
/// the global one so raising `INFERENCE_MAX_BODY_BYTES` keeps its old meaning.
fn resolve_body_limits(max: Option<usize>, files: Option<usize>) -> (usize, usize) {
    let max = max.unwrap_or(Limits::default().max_body_bytes);
    (max, files.unwrap_or(max))
}

/// `None` keeps the default, `Some(0)` disables the limit.
fn timeout(value: Option<u64>, default: Option<Duration>) -> Option<Duration> {
    match value {
        Some(0) => None,
        Some(secs) => Some(Duration::from_secs(secs)),
        None => default,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn unset_timeouts_keep_library_defaults() {
        let defaults = Limits::default();
        assert_eq!(
            timeout(None, defaults.request_timeout),
            defaults.request_timeout
        );
        assert_eq!(
            timeout(None, defaults.stream_idle_timeout),
            defaults.stream_idle_timeout
        );
    }

    #[test]
    fn zero_disables_a_timeout() {
        assert_eq!(timeout(Some(0), Some(Duration::from_secs(600))), None);
    }

    #[test]
    fn positive_values_override_the_default() {
        assert_eq!(
            timeout(Some(1800), Some(Duration::from_secs(600))),
            Some(Duration::from_secs(1800))
        );
    }

    #[test]
    fn unset_files_limit_inherits_the_body_limit() {
        assert_eq!(
            resolve_body_limits(Some(64 * 1024 * 1024), None),
            (64 * 1024 * 1024, 64 * 1024 * 1024)
        );
        let default = Limits::default().max_body_bytes;
        assert_eq!(resolve_body_limits(None, None), (default, default));
    }

    #[test]
    fn files_limit_can_be_raised_independently() {
        assert_eq!(resolve_body_limits(Some(1024), Some(4096)), (1024, 4096));
    }
}
