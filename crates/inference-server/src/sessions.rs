use base64::Engine as _;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use sqlx::PgPool;
use sqlx::Row;
use topcoat::context::Cx;
use topcoat::router::error::redirect;
use topcoat::{Result, session};
use uuid::Uuid;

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

pub async fn current(cx: &Cx, pool: &PgPool) -> Result<Option<CurrentUser>> {
    let Some(hash) = session::token_hash(cx).await? else {
        return Ok(None);
    };
    let hash = URL_SAFE_NO_PAD.encode(*hash);
    let row = sqlx::query(
        r#"
        select u.id, u.email, u.name, u.role
        from sessions s
        join users u on u.id = s.user_id
        where s.id = $1
          and s.expires_at > now()
          and not u.disabled
        "#,
    )
    .bind(&hash)
    .fetch_optional(pool)
    .await
    .map_err(oops)?;
    let Some(row) = row else {
        return Ok(None);
    };
    let user = CurrentUser {
        user_id: row.try_get("id").map_err(oops)?,
        email: row.try_get("email").map_err(oops)?,
        name: row.try_get("name").map_err(oops)?,
        role: row.try_get("role").map_err(oops)?,
    };
    let pool = pool.clone();
    tokio::spawn(async move {
        let _ = sqlx::query("update sessions set last_seen_at = now() where id = $1")
            .bind(hash)
            .execute(&pool)
            .await;
    });
    Ok(Some(user))
}

pub async fn require(cx: &Cx, pool: &PgPool) -> Result<CurrentUser> {
    match current(cx, pool).await? {
        Some(user) => Ok(user),
        None => Err(redirect("/login").into()),
    }
}

pub async fn require_admin(cx: &Cx, pool: &PgPool) -> Result<CurrentUser> {
    let user = require(cx, pool).await?;
    if !user.is_admin() {
        return Err(topcoat::router::error::forbidden().into());
    }
    Ok(user)
}

pub async fn start(cx: &Cx, pool: &PgPool, user_id: Uuid) -> Result<()> {
    let session = session::start(cx).await?;
    let hash = URL_SAFE_NO_PAD.encode(*session.token_hash);
    sqlx::query(
        "insert into sessions (id, user_id, expires_at) values ($1, $2, now() + interval '30 days')",
    )
    .bind(hash)
    .bind(user_id)
    .execute(pool)
    .await
    .map_err(oops)?;
    Ok(())
}

pub async fn stop(cx: &Cx, pool: &PgPool) -> Result<()> {
    if let Some(hash) = session::stop(cx).await? {
        let hash = URL_SAFE_NO_PAD.encode(*hash);
        sqlx::query("delete from sessions where id = $1")
            .bind(hash)
            .execute(pool)
            .await
            .map_err(oops)?;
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
