use std::sync::Arc;

use base64::Engine as _;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use time::OffsetDateTime;
use topcoat::context::Cx;
use topcoat::router::error::see_other;
use topcoat::{Result, session};
use uuid::Uuid;

use crate::store::Store;

pub const SESSION_LIFETIME_DAYS: i64 = 30;

#[derive(Debug, Clone)]
pub struct CurrentUser {
    pub user_id: Uuid,
    pub email: String,
    pub name: String,
    pub role: String,
}

impl CurrentUser {
    pub fn is_admin(&self) -> bool {
        self.role == "admin"
    }
}

pub async fn current(cx: &Cx, store: &Arc<dyn Store>) -> Result<Option<CurrentUser>> {
    let Some(hash) = session::token_hash(cx).await? else {
        return Ok(None);
    };
    let hash = URL_SAFE_NO_PAD.encode(*hash);
    let user = store
        .session_user(&hash)
        .await
        .map_err(oops)?
        .map(|user| CurrentUser {
            user_id: user.user_id,
            email: user.email,
            name: user.name,
            role: user.role,
        });
    if user.is_some() {
        let store = store.clone();
        let hash = hash.clone();
        tokio::spawn(async move {
            let _ = store.touch_session(&hash).await;
        });
    }
    Ok(user)
}

pub async fn require(cx: &Cx, store: &Arc<dyn Store>) -> Result<CurrentUser> {
    match current(cx, store).await? {
        Some(user) => Ok(user),
        None => Err(see_other("/login").into()),
    }
}

pub async fn require_admin(cx: &Cx, store: &Arc<dyn Store>) -> Result<CurrentUser> {
    let user = require(cx, store).await?;
    if !user.is_admin() {
        return Err(topcoat::router::error::forbidden().into());
    }
    Ok(user)
}

pub async fn start(cx: &Cx, store: &Arc<dyn Store>, user_id: Uuid) -> Result<()> {
    let session = session::start(cx).await?;
    let hash = URL_SAFE_NO_PAD.encode(*session.token_hash);
    let expires_at = OffsetDateTime::now_utc() + time::Duration::days(SESSION_LIFETIME_DAYS);
    store
        .create_session(&hash, user_id, expires_at)
        .await
        .map_err(oops)?;
    Ok(())
}

pub async fn stop(cx: &Cx, store: &Arc<dyn Store>) -> Result<()> {
    if let Some(hash) = session::stop(cx).await? {
        let hash = URL_SAFE_NO_PAD.encode(*hash);
        store.delete_session(&hash).await.map_err(oops)?;
    }
    Ok(())
}

pub fn oops(error: impl std::fmt::Display) -> topcoat::Error {
    tracing::error!(%error, "web request failed");
    topcoat::Error::msg("internal error")
}

/// Keep redirect targets local: a path only, never an absolute URL.
pub fn local_redirect(candidate: Option<&str>) -> String {
    match candidate {
        Some(path)
            if path.starts_with('/')
                && !path.starts_with("//")
                && !path.contains('\\')
                && !path.chars().any(char::is_control) =>
        {
            path.to_string()
        }
        _ => "/".to_string(),
    }
}
