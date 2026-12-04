//! One-time admin bootstrap and recovery links.

use std::sync::Arc;

use base64::Engine as _;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use rand::Rng;
use sha2::{Digest, Sha256};
use time::OffsetDateTime;
use uuid::Uuid;

use crate::store::{Store, StoreError, StoreResult, UserRecord};

/// Create (or reuse) a user and return a one-time sign-in token.
pub async fn create(
    store: &Arc<dyn Store>,
    email: &str,
    role: &str,
) -> StoreResult<(Uuid, String)> {
    let email = email.trim().to_ascii_lowercase();
    let user_id = if let Some(user) = store.user_by_email(&email).await? {
        store.set_user_role(user.id, role, false).await?;
        user.id
    } else {
        let id = Uuid::now_v7();
        store
            .insert_user(&UserRecord {
                id,
                email: email.clone(),
                name: email.clone(),
                role: role.to_string(),
                disabled: false,
                created_at: OffsetDateTime::now_utc(),
                last_login_at: None,
            })
            .await?;
        id
    };

    let mut bytes = [0u8; 32];
    rand::rng().fill_bytes(&mut bytes);
    let token = URL_SAFE_NO_PAD.encode(bytes);
    let hash = Sha256::digest(token.as_bytes()).to_vec();
    store
        .insert_bootstrap_token(
            &hash,
            user_id,
            OffsetDateTime::now_utc() + time::Duration::minutes(30),
        )
        .await?;
    Ok((user_id, token))
}

/// Consume a one-time token and return the user it belongs to.
pub async fn consume(store: &Arc<dyn Store>, token: &str) -> Result<Option<Uuid>, StoreError> {
    let hash = Sha256::digest(token.trim().as_bytes()).to_vec();
    store.consume_bootstrap_token(&hash).await
}
