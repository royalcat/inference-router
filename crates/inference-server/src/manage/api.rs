//! JSON management API mounted at `/manage/v1`.

use axum::extract::{DefaultBodyLimit, Extension, FromRequest, Path, Query, Request, State};
use axum::http::{HeaderValue, StatusCode, header};
use axum::middleware::{self, Next};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use axum::{Json, Router};
use serde::Deserialize;
use serde_json::{Value, json};
use time::OffsetDateTime;
use time::format_description::well_known::Rfc3339;
use uuid::Uuid;

use crate::manage::auth::{AuthContext, ManageAuth};
use crate::manage::error::ManageError;
use crate::manage::service::{
    Actor, Applied, ControlPlane, CreateDeployment, CreateModel, CreateProvider, UpdateDeployment,
    UpdateModel, UpdateProvider, parse_scopes,
};
use crate::store::{RequestLogFilter, UsageGroup};

/// JSON body extractor that uses the management error envelope.
pub struct ManageJson<T>(pub T);

impl<T, S> FromRequest<S> for ManageJson<T>
where
    T: serde::de::DeserializeOwned,
    S: Send + Sync,
{
    type Rejection = ManageError;

    async fn from_request(request: Request, state: &S) -> Result<Self, Self::Rejection> {
        let Json(value) = Json::<T>::from_request(request, state)
            .await
            .map_err(|rejection| ManageError::invalid(rejection.body_text()))?;
        Ok(Self(value))
    }
}

#[derive(Clone)]
pub struct ManageState {
    pub control: ControlPlane,
    pub auth: ManageAuth,
}

pub fn router(state: ManageState) -> Router {
    Router::new()
        .route("/manage/v1/status", get(status))
        .route("/manage/v1/catalog/reload", post(reload_catalog))
        .route(
            "/manage/v1/providers",
            get(list_providers).post(create_provider),
        )
        .route(
            "/manage/v1/providers/{id}",
            get(get_provider)
                .patch(update_provider)
                .delete(delete_provider),
        )
        .route("/manage/v1/models", get(list_models).post(create_model))
        .route(
            "/manage/v1/models/{*id}",
            get(get_model).patch(update_model).delete(delete_model),
        )
        .route(
            "/manage/v1/deployments",
            get(list_deployments).post(create_deployment),
        )
        .route(
            "/manage/v1/deployments/{id}",
            get(get_deployment)
                .patch(update_deployment)
                .delete(delete_deployment),
        )
        .route("/manage/v1/tokens", get(list_tokens).post(create_token))
        .route("/manage/v1/tokens/{id}", axum::routing::patch(update_token))
        .route("/manage/v1/tokens/{id}/revoke", post(revoke_token))
        .route(
            "/manage/v1/management-tokens",
            get(list_management_tokens).post(create_management_token),
        )
        .route(
            "/manage/v1/management-tokens/{id}/revoke",
            post(revoke_management_token),
        )
        .route("/manage/v1/users", get(list_users))
        .route("/manage/v1/users/{id}", axum::routing::patch(update_user))
        .route("/manage/v1/requests", get(list_requests))
        .route("/manage/v1/usage", get(usage))
        .route("/manage/v1/audit", get(list_audit))
        .route("/manage/v1/batches", get(list_batches))
        .route("/manage/v1/batches/{id}", get(get_batch))
        .route("/manage/v1/batches/{id}/cancel", post(cancel_batch))
        .layer(DefaultBodyLimit::max(2 * 1024 * 1024))
        .route_layer(middleware::from_fn_with_state(state.clone(), authenticate))
        .with_state(state)
}

async fn authenticate(
    State(state): State<ManageState>,
    mut request: Request,
    next: Next,
) -> Result<Response, ManageError> {
    let context = state.auth.authenticate(request.headers()).await?;
    request.extensions_mut().insert(context);
    Ok(next.run(request).await)
}

fn applied<T: serde::Serialize>(applied: Applied<T>) -> Json<Value> {
    let mut body = json!({"data": applied.value});
    if let Some(error) = applied.reload_error {
        body["meta"] = json!({
            "catalog_reload": "failed",
            "error": error,
        });
    }
    Json(body)
}

async fn status(
    State(state): State<ManageState>,
    Extension(auth): Extension<AuthContext>,
) -> Result<Json<Value>, ManageError> {
    let _ = auth;
    Ok(Json(json!({"data": state.control.status().await?})))
}

async fn reload_catalog(
    State(state): State<ManageState>,
    Extension(auth): Extension<AuthContext>,
) -> Result<StatusCode, ManageError> {
    auth.require_write()?;
    state
        .control
        .reload_catalog(Actor::api(auth.user_id))
        .await?;
    Ok(StatusCode::NO_CONTENT)
}

// Providers ---------------------------------------------------------------

async fn list_providers(
    State(state): State<ManageState>,
    Extension(_auth): Extension<AuthContext>,
) -> Result<Json<Value>, ManageError> {
    Ok(Json(json!({"data": state.control.list_providers().await?})))
}

async fn get_provider(
    State(state): State<ManageState>,
    Extension(_auth): Extension<AuthContext>,
    Path(id): Path<Uuid>,
) -> Result<Json<Value>, ManageError> {
    Ok(Json(json!({"data": state.control.get_provider(id).await?})))
}

async fn create_provider(
    State(state): State<ManageState>,
    Extension(auth): Extension<AuthContext>,
    ManageJson(input): ManageJson<CreateProvider>,
) -> Result<Json<Value>, ManageError> {
    auth.require_write()?;
    Ok(applied(
        state
            .control
            .create_provider(Actor::api(auth.user_id), input)
            .await?,
    ))
}

async fn update_provider(
    State(state): State<ManageState>,
    Extension(auth): Extension<AuthContext>,
    Path(id): Path<Uuid>,
    ManageJson(input): ManageJson<UpdateProvider>,
) -> Result<Json<Value>, ManageError> {
    auth.require_write()?;
    Ok(applied(
        state
            .control
            .update_provider(Actor::api(auth.user_id), id, input)
            .await?,
    ))
}

async fn delete_provider(
    State(state): State<ManageState>,
    Extension(auth): Extension<AuthContext>,
    Path(id): Path<Uuid>,
) -> Result<Json<Value>, ManageError> {
    auth.require_write()?;
    Ok(applied(
        state
            .control
            .delete_provider(Actor::api(auth.user_id), id)
            .await?,
    ))
}

// Models ------------------------------------------------------------------

async fn list_models(
    State(state): State<ManageState>,
    Extension(_auth): Extension<AuthContext>,
) -> Result<Json<Value>, ManageError> {
    Ok(Json(json!({"data": state.control.list_models().await?})))
}

async fn get_model(
    State(state): State<ManageState>,
    Extension(_auth): Extension<AuthContext>,
    Path(id): Path<String>,
) -> Result<Json<Value>, ManageError> {
    Ok(Json(json!({"data": state.control.get_model(&id).await?})))
}

async fn create_model(
    State(state): State<ManageState>,
    Extension(auth): Extension<AuthContext>,
    ManageJson(input): ManageJson<CreateModel>,
) -> Result<Json<Value>, ManageError> {
    auth.require_write()?;
    Ok(applied(
        state
            .control
            .create_model(Actor::api(auth.user_id), input)
            .await?,
    ))
}

async fn update_model(
    State(state): State<ManageState>,
    Extension(auth): Extension<AuthContext>,
    Path(id): Path<String>,
    ManageJson(input): ManageJson<UpdateModel>,
) -> Result<Json<Value>, ManageError> {
    auth.require_write()?;
    Ok(applied(
        state
            .control
            .update_model(Actor::api(auth.user_id), &id, input)
            .await?,
    ))
}

async fn delete_model(
    State(state): State<ManageState>,
    Extension(auth): Extension<AuthContext>,
    Path(id): Path<String>,
) -> Result<Json<Value>, ManageError> {
    auth.require_write()?;
    Ok(applied(
        state
            .control
            .delete_model(Actor::api(auth.user_id), &id)
            .await?,
    ))
}

// Deployments -------------------------------------------------------------

async fn list_deployments(
    State(state): State<ManageState>,
    Extension(_auth): Extension<AuthContext>,
) -> Result<Json<Value>, ManageError> {
    Ok(Json(
        json!({"data": state.control.list_deployments().await?}),
    ))
}

async fn get_deployment(
    State(state): State<ManageState>,
    Extension(_auth): Extension<AuthContext>,
    Path(id): Path<Uuid>,
) -> Result<Json<Value>, ManageError> {
    Ok(Json(
        json!({"data": state.control.get_deployment(id).await?}),
    ))
}

async fn create_deployment(
    State(state): State<ManageState>,
    Extension(auth): Extension<AuthContext>,
    ManageJson(input): ManageJson<CreateDeployment>,
) -> Result<Json<Value>, ManageError> {
    auth.require_write()?;
    Ok(applied(
        state
            .control
            .create_deployment(Actor::api(auth.user_id), input)
            .await?,
    ))
}

async fn update_deployment(
    State(state): State<ManageState>,
    Extension(auth): Extension<AuthContext>,
    Path(id): Path<Uuid>,
    ManageJson(input): ManageJson<UpdateDeployment>,
) -> Result<Json<Value>, ManageError> {
    auth.require_write()?;
    Ok(applied(
        state
            .control
            .update_deployment(Actor::api(auth.user_id), id, input)
            .await?,
    ))
}

async fn delete_deployment(
    State(state): State<ManageState>,
    Extension(auth): Extension<AuthContext>,
    Path(id): Path<Uuid>,
) -> Result<Json<Value>, ManageError> {
    auth.require_write()?;
    Ok(applied(
        state
            .control
            .delete_deployment(Actor::api(auth.user_id), id)
            .await?,
    ))
}

// API tokens --------------------------------------------------------------

#[derive(Debug, Deserialize)]
struct CreateTokenRequest {
    #[serde(default)]
    user_id: Option<Uuid>,
    name: String,
    #[serde(default)]
    scopes: Option<Vec<String>>,
    #[serde(default)]
    allowed_models: Option<Vec<String>>,
    #[serde(default)]
    log_mode: Option<String>,
    #[serde(default)]
    sample_rate: Option<f64>,
    #[serde(default)]
    expires_at: Option<String>,
}

async fn list_tokens(
    State(state): State<ManageState>,
    Extension(auth): Extension<AuthContext>,
    Query(query): Query<UserQuery>,
) -> Result<Json<Value>, ManageError> {
    let user_id = query.user_id.unwrap_or(auth.user_id);
    Ok(Json(
        json!({"data": state.control.list_api_tokens(user_id).await?}),
    ))
}

async fn create_token(
    State(state): State<ManageState>,
    Extension(auth): Extension<AuthContext>,
    ManageJson(input): ManageJson<CreateTokenRequest>,
) -> Result<Response, ManageError> {
    auth.require_write()?;
    let user_id = input.user_id.unwrap_or(auth.user_id);
    let expires_at = input.expires_at.as_deref().map(parse_rfc3339).transpose()?;
    let created = state
        .control
        .create_api_token(
            Actor::api(auth.user_id),
            user_id,
            &input.name,
            input.scopes.unwrap_or_else(|| vec!["*".to_string()]),
            input.allowed_models,
            input.log_mode.as_deref().unwrap_or("metadata"),
            input.sample_rate.unwrap_or(1.0),
            expires_at,
        )
        .await?;
    Ok(no_store(
        Json(json!({
            "data": created.record,
            "token": created.plaintext,
            "warning": "this token is shown once",
        }))
        .into_response(),
    ))
}

async fn revoke_token(
    State(state): State<ManageState>,
    Extension(auth): Extension<AuthContext>,
    Path(id): Path<Uuid>,
    Query(query): Query<UserQuery>,
) -> Result<StatusCode, ManageError> {
    auth.require_write()?;
    let user_id = query.user_id.unwrap_or(auth.user_id);
    state
        .control
        .revoke_api_token(Actor::api(auth.user_id), user_id, id)
        .await?;
    Ok(StatusCode::NO_CONTENT)
}

#[derive(Debug, Deserialize)]
struct UpdateTokenRequest {
    log_mode: String,
}

async fn update_token(
    State(state): State<ManageState>,
    Extension(auth): Extension<AuthContext>,
    Path(id): Path<Uuid>,
    Query(query): Query<UserQuery>,
    ManageJson(input): ManageJson<UpdateTokenRequest>,
) -> Result<Json<Value>, ManageError> {
    auth.require_write()?;
    let user_id = query.user_id.unwrap_or(auth.user_id);
    let result = state
        .control
        .update_api_token_logging(Actor::api(auth.user_id), user_id, id, &input.log_mode)
        .await?;
    Ok(applied(result))
}

// Management tokens -------------------------------------------------------

#[derive(Debug, Deserialize)]
struct CreateManagementTokenRequest {
    #[serde(default)]
    user_id: Option<Uuid>,
    name: String,
    #[serde(default)]
    scopes: Option<Vec<String>>,
    #[serde(default)]
    expires_at: Option<String>,
    #[serde(default)]
    expires_days: Option<i64>,
}

async fn list_management_tokens(
    State(state): State<ManageState>,
    Extension(_auth): Extension<AuthContext>,
    Query(query): Query<UserQuery>,
) -> Result<Json<Value>, ManageError> {
    Ok(Json(json!({
        "data": state.control.list_management_tokens(query.user_id).await?
    })))
}

async fn create_management_token(
    State(state): State<ManageState>,
    Extension(auth): Extension<AuthContext>,
    ManageJson(input): ManageJson<CreateManagementTokenRequest>,
) -> Result<Response, ManageError> {
    auth.require_write()?;
    let user_id = input.user_id.unwrap_or(auth.user_id);
    let expires_at = match (input.expires_at.as_deref(), input.expires_days) {
        (Some(value), _) => Some(parse_rfc3339(value)?),
        (None, Some(0)) => None,
        (None, Some(days)) => Some(OffsetDateTime::now_utc() + time::Duration::days(days)),
        (None, None) => Some(OffsetDateTime::now_utc() + time::Duration::days(90)),
    };
    let created = state
        .control
        .create_management_token(
            Actor::api(auth.user_id),
            user_id,
            &input.name,
            parse_scopes(input.scopes),
            expires_at,
        )
        .await?;
    Ok(no_store(
        Json(json!({
            "data": created.record,
            "token": created.plaintext,
            "warning": "this token is shown once",
        }))
        .into_response(),
    ))
}

async fn revoke_management_token(
    State(state): State<ManageState>,
    Extension(auth): Extension<AuthContext>,
    Path(id): Path<Uuid>,
) -> Result<StatusCode, ManageError> {
    auth.require_write()?;
    state
        .control
        .revoke_management_token(Actor::api(auth.user_id), id)
        .await?;
    Ok(StatusCode::NO_CONTENT)
}

// Users -------------------------------------------------------------------

#[derive(Debug, Deserialize)]
struct UpdateUserRequest {
    #[serde(default)]
    role: Option<String>,
    #[serde(default)]
    disabled: Option<bool>,
}

async fn list_users(
    State(state): State<ManageState>,
    Extension(_auth): Extension<AuthContext>,
) -> Result<Json<Value>, ManageError> {
    Ok(Json(json!({"data": state.control.list_users().await?})))
}

async fn update_user(
    State(state): State<ManageState>,
    Extension(auth): Extension<AuthContext>,
    Path(id): Path<Uuid>,
    ManageJson(input): ManageJson<UpdateUserRequest>,
) -> Result<Json<Value>, ManageError> {
    auth.require_write()?;
    Ok(applied(
        state
            .control
            .update_user(Actor::api(auth.user_id), id, input.role, input.disabled)
            .await?,
    ))
}

// Observability -----------------------------------------------------------

#[derive(Debug, Deserialize, Default)]
struct UserQuery {
    #[serde(default)]
    user_id: Option<Uuid>,
}

#[derive(Debug, Deserialize, Default)]
struct RequestQuery {
    #[serde(default)]
    limit: Option<i64>,
    #[serde(default)]
    offset: Option<i64>,
    #[serde(default)]
    model: Option<String>,
    #[serde(default)]
    status: Option<i32>,
    #[serde(default)]
    user_id: Option<Uuid>,
    #[serde(default)]
    token_id: Option<Uuid>,
    #[serde(default)]
    operation: Option<String>,
}

async fn list_requests(
    State(state): State<ManageState>,
    Extension(_auth): Extension<AuthContext>,
    Query(query): Query<RequestQuery>,
) -> Result<Json<Value>, ManageError> {
    let filter = RequestLogFilter {
        limit: query.limit.unwrap_or(50),
        offset: query.offset.unwrap_or(0),
        model: query.model,
        status: query.status,
        user_id: query.user_id,
        token_id: query.token_id,
        operation: query.operation,
    };
    Ok(Json(
        json!({"data": state.control.list_requests(filter).await?}),
    ))
}

#[derive(Debug, Deserialize, Default)]
struct UsageQuery {
    #[serde(default)]
    since: Option<String>,
    #[serde(default)]
    group_by: Option<String>,
    #[serde(default)]
    limit: Option<i64>,
}

async fn usage(
    State(state): State<ManageState>,
    Extension(_auth): Extension<AuthContext>,
    Query(query): Query<UsageQuery>,
) -> Result<Json<Value>, ManageError> {
    let since = parse_since(query.since.as_deref().unwrap_or("24h"))?;
    let group = match query.group_by.as_deref().unwrap_or("model") {
        "model" => UsageGroup::Model,
        "user" => UsageGroup::User,
        "token" => UsageGroup::Token,
        other => {
            return Err(ManageError::invalid(format!(
                "unknown group_by {other}; use model, user or token"
            )));
        }
    };
    Ok(Json(json!({
        "data": state.control.usage(since, group, query.limit.unwrap_or(50)).await?
    })))
}

async fn list_audit(
    State(state): State<ManageState>,
    Extension(_auth): Extension<AuthContext>,
    Query(query): Query<PageQuery>,
) -> Result<Json<Value>, ManageError> {
    Ok(Json(json!({
        "data": state.control.list_audit(
            query.limit.unwrap_or(50),
            query.offset.unwrap_or(0),
        ).await?
    })))
}

// Batches -----------------------------------------------------------------

#[derive(Debug, Deserialize, Default)]
struct PageQuery {
    #[serde(default)]
    limit: Option<i64>,
    #[serde(default)]
    offset: Option<i64>,
}

async fn list_batches(
    State(state): State<ManageState>,
    Extension(_auth): Extension<AuthContext>,
    Query(query): Query<PageQuery>,
) -> Result<Json<Value>, ManageError> {
    Ok(Json(json!({
        "data": state.control.list_batches(
            query.limit.unwrap_or(50),
            query.offset.unwrap_or(0),
        ).await?
    })))
}

async fn get_batch(
    State(state): State<ManageState>,
    Extension(_auth): Extension<AuthContext>,
    Path(id): Path<Uuid>,
) -> Result<Json<Value>, ManageError> {
    Ok(Json(json!({"data": state.control.get_batch(id).await?})))
}

async fn cancel_batch(
    State(state): State<ManageState>,
    Extension(auth): Extension<AuthContext>,
    Path(id): Path<Uuid>,
) -> Result<StatusCode, ManageError> {
    auth.require_write()?;
    state
        .control
        .cancel_batch(Actor::api(auth.user_id), id)
        .await?;
    Ok(StatusCode::NO_CONTENT)
}

// Helpers -----------------------------------------------------------------

fn no_store(response: axum::response::Response) -> Response {
    let mut response = response;
    response
        .headers_mut()
        .insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
    response
}

fn parse_rfc3339(value: &str) -> Result<OffsetDateTime, ManageError> {
    OffsetDateTime::parse(value, &Rfc3339)
        .map_err(|_| ManageError::invalid("expected an RFC 3339 timestamp"))
}

fn parse_since(value: &str) -> Result<OffsetDateTime, ManageError> {
    let value = value.trim();
    if let Some(number) = value.strip_suffix('m') {
        let minutes: i64 = number
            .parse()
            .map_err(|_| ManageError::invalid("invalid since duration"))?;
        return Ok(OffsetDateTime::now_utc() - time::Duration::minutes(minutes));
    }
    if let Some(number) = value.strip_suffix('h') {
        let hours: i64 = number
            .parse()
            .map_err(|_| ManageError::invalid("invalid since duration"))?;
        return Ok(OffsetDateTime::now_utc() - time::Duration::hours(hours));
    }
    if let Some(number) = value.strip_suffix('d') {
        let days: i64 = number
            .parse()
            .map_err(|_| ManageError::invalid("invalid since duration"))?;
        return Ok(OffsetDateTime::now_utc() - time::Duration::days(days));
    }
    parse_rfc3339(value)
}
