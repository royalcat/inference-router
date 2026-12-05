//! Bearer authentication for the management API and MCP.
//!
//! Accepted credentials:
//! - `sk-mg-...` management tokens, hashed at rest;
//! - OIDC access tokens, verified against the issuer's JWKS.
//!
//! Session cookies are deliberately not accepted here.

use std::sync::Arc;

use axum::http::HeaderMap;
use uuid::Uuid;

use crate::manage::error::ManageError;
use crate::manage::tokens::{ManagementTokenStore, SCOPE_READ, SCOPE_WRITE, TOKEN_PREFIX};
use crate::oidc::OidcClient;
use crate::store::Store;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AuthSource {
    ManagementToken,
    Oidc,
}

#[derive(Debug, Clone)]
pub struct AuthContext {
    pub user_id: Uuid,
    pub email: String,
    pub scopes: Vec<String>,
    pub source: AuthSource,
    pub token_id: Option<Uuid>,
}

impl AuthContext {
    pub fn can_read(&self) -> bool {
        self.scopes.iter().any(|scope| scope == SCOPE_READ)
    }

    pub fn can_write(&self) -> bool {
        self.scopes.iter().any(|scope| scope == SCOPE_WRITE)
    }

    pub fn require_write(&self) -> Result<(), ManageError> {
        if self.can_write() {
            Ok(())
        } else {
            Err(ManageError::forbidden(
                "this credential has no management write scope",
            ))
        }
    }
}

#[derive(Clone)]
pub struct ManageAuth {
    store: Arc<dyn Store>,
    tokens: ManagementTokenStore,
    oidc: Option<OidcClient>,
}

impl ManageAuth {
    pub fn new(store: Arc<dyn Store>, oidc: Option<OidcClient>) -> Self {
        Self {
            tokens: ManagementTokenStore::new(store.clone()),
            store,
            oidc,
        }
    }

    pub async fn authenticate(&self, headers: &HeaderMap) -> Result<AuthContext, ManageError> {
        let token =
            bearer(headers).ok_or_else(|| ManageError::unauthorized("missing bearer token"))?;
        let context = if token.starts_with(TOKEN_PREFIX) {
            self.authenticate_management_token(token).await?
        } else {
            self.authenticate_oidc(token).await?
        };
        if !context.can_read() {
            return Err(ManageError::forbidden(
                "this credential has no management read scope",
            ));
        }
        Ok(context)
    }

    async fn authenticate_management_token(&self, token: &str) -> Result<AuthContext, ManageError> {
        let record = self
            .tokens
            .authenticate(token)
            .await?
            .ok_or_else(|| ManageError::unauthorized("invalid or expired management token"))?;
        if record.role != "admin" {
            return Err(ManageError::forbidden(
                "management access requires an administrator account",
            ));
        }
        let token_id = record.token_id;
        let tokens = self.tokens.clone();
        tokio::spawn(async move {
            let _ = tokens.touch(token_id).await;
        });
        Ok(AuthContext {
            user_id: record.user_id,
            email: record.email,
            scopes: record.scopes,
            source: AuthSource::ManagementToken,
            token_id: Some(record.token_id),
        })
    }

    async fn authenticate_oidc(&self, token: &str) -> Result<AuthContext, ManageError> {
        let oidc = self.oidc.as_ref().ok_or_else(|| {
            ManageError::unauthorized("OIDC is not configured; use a management token")
        })?;
        let identity = oidc.verify_access_token(token).await?;
        let issuer = oidc.issuer().await?;
        let user = match oidc.provision_user(&self.store, &issuer, &identity).await {
            Ok(user) => user,
            Err(crate::oidc::OidcError::MissingEmail) => {
                let identity = oidc.userinfo(token, &identity.subject).await?;
                oidc.provision_user(&self.store, &issuer, &identity).await?
            }
            Err(error) => return Err(error.into()),
        };
        if user.role != "admin" {
            return Err(ManageError::forbidden(
                "management access requires an administrator account",
            ));
        }
        Ok(AuthContext {
            user_id: user.id,
            email: user.email,
            scopes: vec![SCOPE_READ.to_string(), SCOPE_WRITE.to_string()],
            source: AuthSource::Oidc,
            token_id: None,
        })
    }
}

fn bearer(headers: &HeaderMap) -> Option<&str> {
    let value = headers
        .get(axum::http::header::AUTHORIZATION)
        .and_then(|value| value.to_str().ok())?;
    let (scheme, token) = value.split_once(' ')?;
    if !scheme.eq_ignore_ascii_case("bearer") {
        return None;
    }
    let token = token.trim();
    (!token.is_empty()).then_some(token)
}
