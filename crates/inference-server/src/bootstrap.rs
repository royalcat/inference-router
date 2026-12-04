//! One-time admin bootstrap and recovery links.

use base64::Engine as _;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use rand::Rng;
use sha2::{Digest, Sha256};
use sqlx::PgPool;
use uuid::Uuid;

/// Create (or reuse) a user and return a one-time sign-in token.
pub async fn create(pool: &PgPool, email: &str, role: &str) -> Result<(Uuid, String), sqlx::Error> {
    let email = email.trim().to_ascii_lowercase();
    let existing: Option<Uuid> = sqlx::query_scalar("select id from users where email = $1")
        .bind(&email)
        .fetch_optional(pool)
        .await?;
    let user_id = if let Some(id) = existing {
        sqlx::query("update users set role = $2, disabled = false where id = $1")
            .bind(id)
            .bind(role)
            .execute(pool)
            .await?;
        id
    } else {
        let id = Uuid::now_v7();
        sqlx::query("insert into users (id, email, name, role) values ($1, $2, $2, $3)")
            .bind(id)
            .bind(&email)
            .bind(role)
            .execute(pool)
            .await?;
        id
    };

    let mut bytes = [0u8; 32];
    rand::rng().fill_bytes(&mut bytes);
    let token = URL_SAFE_NO_PAD.encode(bytes);
    let hash = Sha256::digest(token.as_bytes()).to_vec();
    sqlx::query(
        "insert into bootstrap_tokens (token_hash, user_id, expires_at) values ($1, $2, now() + interval '30 minutes')",
    )
    .bind(hash)
    .bind(user_id)
    .execute(pool)
    .await?;
    Ok((user_id, token))
}

/// Consume a one-time token and return the user it belongs to.
pub async fn consume(pool: &PgPool, token: &str) -> Result<Option<Uuid>, sqlx::Error> {
    let hash = Sha256::digest(token.trim().as_bytes()).to_vec();
    let user_id: Option<Uuid> = sqlx::query_scalar(
        "delete from bootstrap_tokens where token_hash = $1 and used_at is null and expires_at > now() returning user_id",
    )
    .bind(hash)
    .fetch_optional(pool)
    .await?;
    Ok(user_id)
}
