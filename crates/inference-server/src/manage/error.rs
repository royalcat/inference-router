//! Errors for the management JSON API.

use axum::Json;
use axum::http::{HeaderValue, StatusCode, header};
use axum::response::{IntoResponse, Response};
use serde_json::json;

use crate::manage::tokens::TokenError;
use crate::oidc::OidcError;
use crate::store::StoreError;

#[derive(Debug, Clone)]
pub struct ManageError {
    pub status: StatusCode,
    pub error_type: &'static str,
    pub code: &'static str,
    pub message: String,
}

impl std::fmt::Display for ManageError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}: {}", self.status, self.message)
    }
}

impl std::error::Error for ManageError {}

impl ManageError {
    pub fn invalid(message: impl Into<String>) -> Self {
        Self {
            status: StatusCode::BAD_REQUEST,
            error_type: "invalid_request_error",
            code: "invalid_request",
            message: message.into(),
        }
    }

    pub fn unauthorized(message: impl Into<String>) -> Self {
        Self {
            status: StatusCode::UNAUTHORIZED,
            error_type: "authentication_error",
            code: "invalid_token",
            message: message.into(),
        }
    }

    pub fn forbidden(message: impl Into<String>) -> Self {
        Self {
            status: StatusCode::FORBIDDEN,
            error_type: "permission_error",
            code: "permission_denied",
            message: message.into(),
        }
    }

    pub fn not_found(message: impl Into<String>) -> Self {
        Self {
            status: StatusCode::NOT_FOUND,
            error_type: "not_found_error",
            code: "not_found",
            message: message.into(),
        }
    }

    pub fn conflict(message: impl Into<String>) -> Self {
        Self {
            status: StatusCode::CONFLICT,
            error_type: "invalid_request_error",
            code: "conflict",
            message: message.into(),
        }
    }

    pub fn internal(message: impl Into<String>) -> Self {
        Self {
            status: StatusCode::INTERNAL_SERVER_ERROR,
            error_type: "server_error",
            code: "internal",
            message: message.into(),
        }
    }
}

impl IntoResponse for ManageError {
    fn into_response(self) -> Response {
        let status = self.status;
        let mut response = (
            status,
            Json(json!({
                "message": self.message,
                "type": self.error_type,
                "param": null,
                "code": self.code,
            })),
        )
            .into_response();
        if status == StatusCode::UNAUTHORIZED {
            response
                .headers_mut()
                .insert(header::WWW_AUTHENTICATE, HeaderValue::from_static("Bearer"));
        }
        response
    }
}

impl From<inference_api::error::ApiError> for ManageError {
    fn from(error: inference_api::error::ApiError) -> Self {
        match error.status {
            400 => Self::invalid(error.message),
            401 => Self::unauthorized(error.message),
            403 => Self::forbidden(error.message),
            404 => Self::not_found(error.message),
            _ => Self::internal(error.message),
        }
    }
}

impl From<StoreError> for ManageError {
    fn from(error: StoreError) -> Self {
        match error {
            StoreError::NotFound => Self::not_found("resource not found"),
            StoreError::Conflict(message) => Self::conflict(message),
            StoreError::Invalid(message) => Self::invalid(message),
            StoreError::Database(message) => {
                tracing::error!(%message, "management database error");
                Self::internal("database error")
            }
        }
    }
}

impl From<TokenError> for ManageError {
    fn from(error: TokenError) -> Self {
        match error {
            TokenError::MissingName => Self::invalid("token name is required"),
            TokenError::InvalidScopes => {
                Self::invalid("token scopes must contain manage:read or manage:write")
            }
            TokenError::Store(error) => error.into(),
        }
    }
}

impl From<OidcError> for ManageError {
    fn from(error: OidcError) -> Self {
        match error {
            OidcError::Disabled => Self::unauthorized("OIDC is not configured"),
            OidcError::DisabledUser => Self::forbidden("user is disabled"),
            OidcError::MissingEmail => Self::forbidden(
                "the identity provider returned no email; sign in to the UI once or grant the email scope",
            ),
            OidcError::Database(error) => error.into(),
            other => Self::unauthorized(other.to_string()),
        }
    }
}
