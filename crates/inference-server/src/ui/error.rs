//! Branded error responses for the whole UI.
//!
//! The layout's error boundary covers pages, but form routes do not render a
//! layout at all. This layer catches their errors and rewrites to the `/error`
//! page so every UI failure is presented inside the console shell.

use topcoat::Result;
use topcoat::context::{Cx, try_context};
use topcoat::router::error::{RedirectError, RewriteError, SeeOther, rewrite};
use topcoat::router::request::uri;
use topcoat::router::{Body, Method, Next, StatusCode, layer, page, response::Response};
use topcoat::view::{View, view};

use crate::ui::components::error_card;

/// The status and copy carried from the error layer to the error page.
pub struct PageError {
    pub status: StatusCode,
    pub title: String,
    pub message: String,
}

/// Errors that represent a response (redirect or internal rewrite) rather than
/// a failed render. They must reach the router untouched.
pub fn is_response_error(error: &topcoat::Error) -> bool {
    error.downcast_ref::<RedirectError>().is_some()
        || error.downcast_ref::<RewriteError>().is_some()
        || error.downcast_ref::<SeeOther>().is_some()
}

/// Status, title and safe message for a UI failure.
pub fn error_details(error: &topcoat::Error) -> (StatusCode, String, String) {
    use topcoat::router::error::{
        BadRequestError, ContentTooLargeError, ForbiddenError, MethodNotAllowedError,
        NotFoundError, ServiceUnavailableError, TooManyRequestsError, UnauthorizedError,
    };

    if error.downcast_ref::<NotFoundError>().is_some() {
        (
            StatusCode::NOT_FOUND,
            "Page not found".to_string(),
            "The page you requested does not exist.".to_string(),
        )
    } else if error.downcast_ref::<ForbiddenError>().is_some() {
        (
            StatusCode::FORBIDDEN,
            "Access denied".to_string(),
            "You do not have permission to view this page.".to_string(),
        )
    } else if error.downcast_ref::<UnauthorizedError>().is_some() {
        (
            StatusCode::UNAUTHORIZED,
            "Sign in required".to_string(),
            "Sign in to continue.".to_string(),
        )
    } else if let Some(bad_request) = error.downcast_ref::<BadRequestError>() {
        (
            StatusCode::BAD_REQUEST,
            "Invalid request".to_string(),
            bad_request.description().to_string(),
        )
    } else if error.downcast_ref::<ContentTooLargeError>().is_some() {
        (
            StatusCode::PAYLOAD_TOO_LARGE,
            "Request too large".to_string(),
            "The request body is larger than this server accepts.".to_string(),
        )
    } else if error.downcast_ref::<MethodNotAllowedError>().is_some() {
        (
            StatusCode::METHOD_NOT_ALLOWED,
            "Method not allowed".to_string(),
            "This page does not support that request.".to_string(),
        )
    } else if error.downcast_ref::<TooManyRequestsError>().is_some() {
        (
            StatusCode::TOO_MANY_REQUESTS,
            "Too many requests".to_string(),
            "Slow down and try again shortly.".to_string(),
        )
    } else if error.downcast_ref::<ServiceUnavailableError>().is_some() {
        (
            StatusCode::SERVICE_UNAVAILABLE,
            "Service unavailable".to_string(),
            "The service is temporarily unavailable. Try again shortly.".to_string(),
        )
    } else {
        tracing::error!(%error, "page failed to render");
        (
            StatusCode::INTERNAL_SERVER_ERROR,
            "Something went wrong".to_string(),
            "The request could not be completed. Try again.".to_string(),
        )
    }
}

/// API, management and asset requests must keep their own error responses.
fn is_machine_path(path: &str) -> bool {
    const PREFIXES: [&str; 8] = [
        "/v1",
        "/api",
        "/manage",
        "/mcp",
        "/health",
        "/.well-known",
        "/assets",
        "/_topcoat",
    ];

    PREFIXES.iter().any(|prefix| {
        path.strip_prefix(prefix)
            .is_some_and(|rest| rest.is_empty() || rest.starts_with('/'))
    })
}

/// Turn any UI handler failure into the branded `/error` page.
#[layer("/")]
pub async fn branded(cx: &Cx, body: Body, next: Next<'_>) -> Result<Response> {
    match next.run(cx, body).await {
        Ok(response) => Ok(response),
        Err(error) => {
            let path = uri(cx).path();
            if is_response_error(&error) || path == "/error" || is_machine_path(path) {
                return Err(error);
            }
            let (status, title, message) = error_details(&error);
            Err(rewrite("/error", Body::empty())
                .method(Method::GET)
                .with(PageError {
                    status,
                    title,
                    message,
                })
                .into())
        }
    }
}

/// The branded error page the layer rewrites to.
#[page]
async fn page(cx: &Cx) -> Result<impl View> {
    let Some(error) = try_context::<PageError>(cx) else {
        return Err(topcoat::router::error::not_found().into());
    };
    Ok(view! {
        (error.status)
        error_card(
            status: error.status.as_u16(),
            title: error.title.clone(),
            message: error.message.clone(),
        )
    })
}
