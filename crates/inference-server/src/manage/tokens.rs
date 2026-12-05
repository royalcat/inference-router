//! Management API and MCP credentials.
//!
//! These are deliberately separate from inference API tokens: an `sk-ir-`
//! token must never gain control-plane access by accident.

use std::sync::Arc;

use base64::Engine as _;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use rand::Rng;
use sha2::{Digest, Sha256};
use time::OffsetDateTime;
use uuid::Uuid;

use crate::store::{
    ManagementTokenAuthRecord, ManagementTokenRecord, Store, StoreError, StoreResult,
};

pub const SCOPE_READ: &str = "manage:read";
pub const SCOPE_WRITE: &str = "manage:write";
pub const TOKEN_PREFIX: &str = "sk-mg-";

#[derive(Debug, Clone)]
pub struct CreatedManagementToken {
    pub record: ManagementTokenRecord,
    pub plaintext: String,
}

#[derive(Debug, thiserror::Error)]
pub enum TokenError {
    #[error("management token name is required")]
    MissingName,
    #[error("management token scopes must contain manage:read or manage:write")]
    InvalidScopes,
    #[error(transparent)]
    Store(#[from] StoreError),
}

#[derive(Clone)]
pub struct ManagementTokenStore {
    store: Arc<dyn Store>,
}

impl ManagementTokenStore {
    pub fn new(store: Arc<dyn Store>) -> Self {
        Self { store }
    }

    pub async fn create(
        &self,
        user_id: Uuid,
        name: &str,
        mut scopes: Vec<String>,
        expires_at: Option<OffsetDateTime>,
    ) -> Result<CreatedManagementToken, TokenError> {
        let name = name.trim();
        if name.is_empty() {
            return Err(TokenError::MissingName);
        }
        scopes.retain(|scope| scope == SCOPE_READ || scope == SCOPE_WRITE);
        scopes.sort();
        scopes.dedup();
        if scopes.is_empty() {
            return Err(TokenError::InvalidScopes);
        }
        if scopes.iter().any(|scope| scope == SCOPE_WRITE)
            && !scopes.iter().any(|scope| scope == SCOPE_READ)
        {
            scopes.push(SCOPE_READ.to_string());
        }
        let plaintext = generate_token();
        let record = ManagementTokenRecord {
            id: Uuid::now_v7(),
            user_id,
            name: name.to_string(),
            prefix: token_prefix(&plaintext),
            scopes,
            expires_at,
            last_used_at: None,
            created_at: OffsetDateTime::now_utc(),
            revoked_at: None,
        };
        self.store
            .insert_management_token(&record, &hash_token(&plaintext))
            .await?;
        Ok(CreatedManagementToken { record, plaintext })
    }

    pub async fn authenticate(
        &self,
        token: &str,
    ) -> StoreResult<Option<ManagementTokenAuthRecord>> {
        self.store
            .authenticate_management_token(&hash_token(token))
            .await
    }

    pub async fn touch(&self, token_id: Uuid) -> StoreResult<()> {
        self.store.touch_management_token(token_id).await
    }

    pub async fn list(&self, user_id: Option<Uuid>) -> StoreResult<Vec<ManagementTokenRecord>> {
        self.store.list_management_tokens(user_id).await
    }

    pub async fn revoke(&self, token_id: Uuid) -> StoreResult<()> {
        self.store.revoke_management_token(token_id).await
    }
}

pub fn hash_token(token: &str) -> Vec<u8> {
    Sha256::digest(token.as_bytes()).to_vec()
}

pub fn generate_token() -> String {
    let mut bytes = [0u8; 32];
    rand::rng().fill_bytes(&mut bytes);
    format!("{TOKEN_PREFIX}{}", URL_SAFE_NO_PAD.encode(bytes))
}

pub fn token_prefix(token: &str) -> String {
    let suffix = token.strip_prefix(TOKEN_PREFIX).unwrap_or(token);
    let visible: String = suffix.chars().take(8).collect();
    format!("{TOKEN_PREFIX}{visible}")
}
