//! MCP tool surface for the control plane.

use inference_api::types::Capabilities;
use rmcp::ErrorData;
use rmcp::handler::server::router::tool::ToolRouter;
use rmcp::handler::server::wrapper::Parameters;
use rmcp::model::{CallToolResult, ContentBlock, ServerCapabilities, ServerConfig};
use rmcp::service::RequestContext;
use rmcp::{RoleServer, ServerHandler, tool, tool_handler, tool_router};
use schemars::JsonSchema;
use serde::Deserialize;
use serde_json::{Value, json};
use time::OffsetDateTime;
use time::format_description::well_known::Rfc3339;
use uuid::Uuid;

use crate::manage::service::{
    Actor, ControlPlane, CreateDeployment, CreateModel, CreateProvider, UpdateDeployment,
    UpdateModel, UpdateProvider,
};
use crate::mcp::{auth_from_context, tool_error};
use crate::store::{RequestLogFilter, UsageGroup};

#[derive(Clone)]
pub struct RouterHandler {
    control: ControlPlane,
    tool_router: ToolRouter<Self>,
}

impl RouterHandler {
    pub fn new(control: ControlPlane) -> Self {
        Self {
            control,
            tool_router: Self::tool_router(),
        }
    }
}

#[tool_handler(router = self.tool_router)]
impl ServerHandler for RouterHandler {
    fn get_info(&self) -> ServerConfig {
        ServerConfig::new(
            ServerCapabilities::builder()
                .enable_tools()
                .build(),
        )
        .with_server_info(rmcp::model::Implementation::new(
            "inference-router",
            env!("CARGO_PKG_VERSION"),
        ))
        .with_instructions(
            "Manage the inference-router control plane. All tools require an administrator credential. \
             Use read-only tools freely; destructive tools are marked and should be confirmed by a human.",
        )
    }
}

#[derive(Debug, Deserialize, JsonSchema, Default)]
struct CapabilitiesInput {
    chat: Option<bool>,
    embeddings: Option<bool>,
    decisions: Option<bool>,
    streaming: Option<bool>,
    tools: Option<bool>,
    vision: Option<bool>,
    video: Option<bool>,
    audio: Option<bool>,
    json_mode: Option<bool>,
    reasoning: Option<bool>,
}

impl From<CapabilitiesInput> for Capabilities {
    fn from(value: CapabilitiesInput) -> Self {
        Self {
            chat: value.chat.unwrap_or(false),
            embeddings: value.embeddings.unwrap_or(false),
            decisions: value.decisions.unwrap_or(false),
            streaming: value.streaming.unwrap_or(false),
            tools: value.tools.unwrap_or(false),
            vision: value.vision.unwrap_or(false),
            video: value.video.unwrap_or(false),
            audio: value.audio.unwrap_or(false),
            json_mode: value.json_mode.unwrap_or(false),
            reasoning: value.reasoning.unwrap_or(false),
        }
    }
}

#[derive(Debug, Deserialize, JsonSchema)]
struct ProviderCreateInput {
    name: String,
    kind: String,
    base_url: String,
    api_key: Option<String>,
    timeout_ms: Option<i32>,
    /// Per-provider stream idle deadline in ms: 0 disables it, omit to inherit
    /// INFERENCE_STREAM_IDLE_TIMEOUT_SECS.
    stream_idle_timeout_ms: Option<i32>,
    enabled: Option<bool>,
    inline_media: Option<bool>,
}

#[derive(Debug, Deserialize, JsonSchema, Default)]
struct ProviderUpdateInput {
    id: Uuid,
    name: Option<String>,
    kind: Option<String>,
    base_url: Option<String>,
    api_key: Option<String>,
    clear_api_key: Option<bool>,
    timeout_ms: Option<i32>,
    /// Per-provider stream idle deadline in ms: 0 disables it.
    stream_idle_timeout_ms: Option<i32>,
    /// Reset the provider to the host-wide stream idle default.
    clear_stream_idle_timeout: Option<bool>,
    enabled: Option<bool>,
    inline_media: Option<bool>,
}

#[derive(Debug, Deserialize, JsonSchema)]
struct ProviderIdInput {
    id: Uuid,
}

#[derive(Debug, Deserialize, JsonSchema)]
struct ModelCreateInput {
    id: String,
    name: String,
    description: Option<String>,
    context_length: Option<i32>,
    max_completion_tokens: Option<i32>,
    pricing: Option<Value>,
    capabilities: Option<CapabilitiesInput>,
    supported_parameters: Option<Vec<String>>,
    policy: Option<Value>,
    enabled: Option<bool>,
}

#[derive(Debug, Deserialize, JsonSchema)]
struct ModelUpdateInput {
    id: String,
    name: Option<String>,
    description: Option<String>,
    context_length: Option<i32>,
    max_completion_tokens: Option<i32>,
    pricing: Option<Value>,
    capabilities: Option<CapabilitiesInput>,
    supported_parameters: Option<Vec<String>>,
    policy: Option<Value>,
    enabled: Option<bool>,
}

#[derive(Debug, Deserialize, JsonSchema)]
struct ModelIdInput {
    id: String,
}

#[derive(Debug, Deserialize, JsonSchema)]
struct DeploymentCreateInput {
    model_id: String,
    provider_id: Uuid,
    upstream_model: String,
    weight: Option<i32>,
    priority: Option<i32>,
    capabilities: Option<CapabilitiesInput>,
    pricing: Option<Value>,
    timeout_ms: Option<i32>,
    enabled: Option<bool>,
}

#[derive(Debug, Deserialize, JsonSchema)]
struct DeploymentUpdateInput {
    id: Uuid,
    model_id: Option<String>,
    provider_id: Option<Uuid>,
    upstream_model: Option<String>,
    weight: Option<i32>,
    priority: Option<i32>,
    capabilities: Option<CapabilitiesInput>,
    pricing: Option<Value>,
    timeout_ms: Option<i32>,
    enabled: Option<bool>,
}

#[derive(Debug, Deserialize, JsonSchema)]
struct DeploymentIdInput {
    id: Uuid,
}

#[derive(Debug, Deserialize, JsonSchema)]
struct TokenCreateInput {
    user_id: Option<Uuid>,
    name: String,
    scopes: Option<Vec<String>>,
    allowed_models: Option<Vec<String>>,
    log_mode: Option<String>,
    sample_rate: Option<f64>,
    expires_at: Option<String>,
}

#[derive(Debug, Deserialize, JsonSchema)]
struct TokenIdInput {
    id: Uuid,
    user_id: Option<Uuid>,
}

#[derive(Debug, Deserialize, JsonSchema)]
struct TokenLoggingInput {
    id: Uuid,
    log_mode: String,
    user_id: Option<Uuid>,
}

#[derive(Debug, Deserialize, JsonSchema)]
struct UserUpdateInput {
    id: Uuid,
    role: Option<String>,
    disabled: Option<bool>,
}

#[derive(Debug, Deserialize, JsonSchema, Default)]
struct RequestListInput {
    limit: Option<i64>,
    offset: Option<i64>,
    model: Option<String>,
    status: Option<i32>,
    user_id: Option<Uuid>,
    token_id: Option<Uuid>,
    operation: Option<String>,
}

#[derive(Debug, Deserialize, JsonSchema, Default)]
struct UsageInput {
    since: Option<String>,
    group_by: Option<String>,
    limit: Option<i64>,
}

#[derive(Debug, Deserialize, JsonSchema, Default)]
struct PageInput {
    limit: Option<i64>,
    offset: Option<i64>,
}

#[derive(Debug, Deserialize, JsonSchema)]
struct BatchIdInput {
    id: Uuid,
}

#[tool_router]
impl RouterHandler {
    #[tool(
        name = "get_status",
        description = "Show router version, database, OIDC/MCP configuration and counts.",
        annotations(read_only_hint = true)
    )]
    async fn get_status(
        &self,
        context: RequestContext<RoleServer>,
    ) -> Result<CallToolResult, ErrorData> {
        let _auth = auth_from_context(&context)?;
        ok(self.control.status().await.map_err(tool_error)?)
    }

    #[tool(
        name = "reload_catalog",
        description = "Rebuild the live provider/model routing catalog from the database.",
        annotations(destructive_hint = false, idempotent_hint = true)
    )]
    async fn reload_catalog(
        &self,
        context: RequestContext<RoleServer>,
    ) -> Result<CallToolResult, ErrorData> {
        let auth = auth_from_context(&context)?;
        auth.require_write().map_err(tool_error)?;
        self.control
            .reload_catalog(Actor::mcp(auth.user_id))
            .await
            .map_err(tool_error)?;
        ok(json!({"reloaded": true}))
    }

    #[tool(
        name = "list_providers",
        description = "List upstream providers. API keys are never returned.",
        annotations(read_only_hint = true)
    )]
    async fn list_providers(
        &self,
        context: RequestContext<RoleServer>,
    ) -> Result<CallToolResult, ErrorData> {
        let _auth = auth_from_context(&context)?;
        ok(self.control.list_providers().await.map_err(tool_error)?)
    }

    #[tool(
        name = "create_provider",
        description = "Create an upstream provider. The API key is encrypted at rest. inline_media fetches remote media and sends base64 upstream.",
        annotations(destructive_hint = false)
    )]
    async fn create_provider(
        &self,
        context: RequestContext<RoleServer>,
        Parameters(input): Parameters<ProviderCreateInput>,
    ) -> Result<CallToolResult, ErrorData> {
        let auth = auth_from_context(&context)?;
        auth.require_write().map_err(tool_error)?;
        let applied = self
            .control
            .create_provider(
                Actor::mcp(auth.user_id),
                CreateProvider {
                    name: input.name,
                    kind: input.kind,
                    base_url: input.base_url,
                    api_key: input.api_key,
                    timeout_ms: input.timeout_ms,
                    stream_idle_timeout_ms: input.stream_idle_timeout_ms,
                    enabled: input.enabled,
                    inline_media: input.inline_media,
                },
            )
            .await
            .map_err(tool_error)?;
        ok(applied_value(applied))
    }

    #[tool(
        name = "update_provider",
        description = "Update a provider. Set clear_api_key to remove the stored key. stream_idle_timeout_ms bounds silent streams per provider (0 disables, clear_stream_idle_timeout restores the host default). inline_media fetches remote media and sends base64 upstream.",
        annotations(destructive_hint = false, idempotent_hint = true)
    )]
    async fn update_provider(
        &self,
        context: RequestContext<RoleServer>,
        Parameters(input): Parameters<ProviderUpdateInput>,
    ) -> Result<CallToolResult, ErrorData> {
        let auth = auth_from_context(&context)?;
        auth.require_write().map_err(tool_error)?;
        let applied = self
            .control
            .update_provider(
                Actor::mcp(auth.user_id),
                input.id,
                UpdateProvider {
                    name: input.name,
                    kind: input.kind,
                    base_url: input.base_url,
                    api_key: input.api_key,
                    clear_api_key: input.clear_api_key,
                    timeout_ms: input.timeout_ms,
                    stream_idle_timeout_ms: input.stream_idle_timeout_ms,
                    clear_stream_idle_timeout: input.clear_stream_idle_timeout,
                    enabled: input.enabled,
                    inline_media: input.inline_media,
                },
            )
            .await
            .map_err(tool_error)?;
        ok(applied_value(applied))
    }

    #[tool(
        name = "delete_provider",
        description = "Delete a provider. Refused while deployments reference it.",
        annotations(destructive_hint = true, idempotent_hint = true)
    )]
    async fn delete_provider(
        &self,
        context: RequestContext<RoleServer>,
        Parameters(input): Parameters<ProviderIdInput>,
    ) -> Result<CallToolResult, ErrorData> {
        let auth = auth_from_context(&context)?;
        auth.require_write().map_err(tool_error)?;
        let applied = self
            .control
            .delete_provider(Actor::mcp(auth.user_id), input.id)
            .await
            .map_err(tool_error)?;
        ok(applied_value(applied))
    }

    #[tool(
        name = "list_models",
        description = "List virtual models and their deployment counts.",
        annotations(read_only_hint = true)
    )]
    async fn list_models(
        &self,
        context: RequestContext<RoleServer>,
    ) -> Result<CallToolResult, ErrorData> {
        let _auth = auth_from_context(&context)?;
        ok(self.control.list_models().await.map_err(tool_error)?)
    }

    #[tool(
        name = "create_model",
        description = "Create a virtual model. Capabilities is an object of boolean flags.",
        annotations(destructive_hint = false)
    )]
    async fn create_model(
        &self,
        context: RequestContext<RoleServer>,
        Parameters(input): Parameters<ModelCreateInput>,
    ) -> Result<CallToolResult, ErrorData> {
        let auth = auth_from_context(&context)?;
        auth.require_write().map_err(tool_error)?;
        let applied = self
            .control
            .create_model(
                Actor::mcp(auth.user_id),
                CreateModel {
                    id: input.id,
                    name: input.name,
                    description: input.description,
                    context_length: input.context_length,
                    max_completion_tokens: input.max_completion_tokens,
                    pricing: input.pricing,
                    capabilities: input.capabilities.map(Into::into).unwrap_or_default(),
                    supported_parameters: input.supported_parameters,
                    policy: input.policy,
                    enabled: input.enabled,
                },
            )
            .await
            .map_err(tool_error)?;
        ok(applied_value(applied))
    }

    #[tool(
        name = "update_model",
        description = "Update a virtual model. Only supplied fields change.",
        annotations(destructive_hint = false, idempotent_hint = true)
    )]
    async fn update_model(
        &self,
        context: RequestContext<RoleServer>,
        Parameters(input): Parameters<ModelUpdateInput>,
    ) -> Result<CallToolResult, ErrorData> {
        let auth = auth_from_context(&context)?;
        auth.require_write().map_err(tool_error)?;
        let applied = self
            .control
            .update_model(
                Actor::mcp(auth.user_id),
                &input.id,
                UpdateModel {
                    name: input.name,
                    description: input.description,
                    context_length: input.context_length,
                    max_completion_tokens: input.max_completion_tokens,
                    pricing: input.pricing,
                    capabilities: input.capabilities.map(Into::into),
                    supported_parameters: input.supported_parameters,
                    policy: input.policy,
                    enabled: input.enabled,
                },
            )
            .await
            .map_err(tool_error)?;
        ok(applied_value(applied))
    }

    #[tool(
        name = "delete_model",
        description = "Delete a virtual model. Refused while deployments reference it.",
        annotations(destructive_hint = true, idempotent_hint = true)
    )]
    async fn delete_model(
        &self,
        context: RequestContext<RoleServer>,
        Parameters(input): Parameters<ModelIdInput>,
    ) -> Result<CallToolResult, ErrorData> {
        let auth = auth_from_context(&context)?;
        auth.require_write().map_err(tool_error)?;
        let applied = self
            .control
            .delete_model(Actor::mcp(auth.user_id), &input.id)
            .await
            .map_err(tool_error)?;
        ok(applied_value(applied))
    }

    #[tool(
        name = "list_deployments",
        description = "List deployments, including provider names.",
        annotations(read_only_hint = true)
    )]
    async fn list_deployments(
        &self,
        context: RequestContext<RoleServer>,
    ) -> Result<CallToolResult, ErrorData> {
        let _auth = auth_from_context(&context)?;
        ok(self.control.list_deployments().await.map_err(tool_error)?)
    }

    #[tool(
        name = "create_deployment",
        description = "Route a virtual model to an upstream provider.",
        annotations(destructive_hint = false)
    )]
    async fn create_deployment(
        &self,
        context: RequestContext<RoleServer>,
        Parameters(input): Parameters<DeploymentCreateInput>,
    ) -> Result<CallToolResult, ErrorData> {
        let auth = auth_from_context(&context)?;
        auth.require_write().map_err(tool_error)?;
        let applied = self
            .control
            .create_deployment(
                Actor::mcp(auth.user_id),
                CreateDeployment {
                    model_id: input.model_id,
                    provider_id: input.provider_id,
                    upstream_model: input.upstream_model,
                    weight: input.weight,
                    priority: input.priority,
                    capabilities: input.capabilities.map(Into::into).unwrap_or_default(),
                    pricing: input.pricing,
                    timeout_ms: input.timeout_ms,
                    enabled: input.enabled,
                },
            )
            .await
            .map_err(tool_error)?;
        ok(applied_value(applied))
    }

    #[tool(
        name = "update_deployment",
        description = "Update a deployment. Only supplied fields change.",
        annotations(destructive_hint = false, idempotent_hint = true)
    )]
    async fn update_deployment(
        &self,
        context: RequestContext<RoleServer>,
        Parameters(input): Parameters<DeploymentUpdateInput>,
    ) -> Result<CallToolResult, ErrorData> {
        let auth = auth_from_context(&context)?;
        auth.require_write().map_err(tool_error)?;
        let applied = self
            .control
            .update_deployment(
                Actor::mcp(auth.user_id),
                input.id,
                UpdateDeployment {
                    model_id: input.model_id,
                    provider_id: input.provider_id,
                    upstream_model: input.upstream_model,
                    weight: input.weight,
                    priority: input.priority,
                    capabilities: input.capabilities.map(Into::into),
                    pricing: input.pricing,
                    timeout_ms: input.timeout_ms,
                    enabled: input.enabled,
                },
            )
            .await
            .map_err(tool_error)?;
        ok(applied_value(applied))
    }

    #[tool(
        name = "delete_deployment",
        description = "Delete a deployment.",
        annotations(destructive_hint = true, idempotent_hint = true)
    )]
    async fn delete_deployment(
        &self,
        context: RequestContext<RoleServer>,
        Parameters(input): Parameters<DeploymentIdInput>,
    ) -> Result<CallToolResult, ErrorData> {
        let auth = auth_from_context(&context)?;
        auth.require_write().map_err(tool_error)?;
        let applied = self
            .control
            .delete_deployment(Actor::mcp(auth.user_id), input.id)
            .await
            .map_err(tool_error)?;
        ok(applied_value(applied))
    }

    #[tool(
        name = "list_api_tokens",
        description = "List inference API tokens for a user. Plaintext is never returned; tokens revoked 12 hours ago or earlier are omitted.",
        annotations(read_only_hint = true)
    )]
    async fn list_api_tokens(
        &self,
        context: RequestContext<RoleServer>,
        Parameters(input): Parameters<UserIdInput>,
    ) -> Result<CallToolResult, ErrorData> {
        let auth = auth_from_context(&context)?;
        let user_id = input.user_id.unwrap_or(auth.user_id);
        ok(self
            .control
            .list_api_tokens(user_id)
            .await
            .map_err(tool_error)?)
    }

    #[tool(
        name = "create_api_token",
        description = "Create an inference API token. The plaintext is returned once.",
        annotations(destructive_hint = false)
    )]
    async fn create_api_token(
        &self,
        context: RequestContext<RoleServer>,
        Parameters(input): Parameters<TokenCreateInput>,
    ) -> Result<CallToolResult, ErrorData> {
        let auth = auth_from_context(&context)?;
        auth.require_write().map_err(tool_error)?;
        let expires_at = input
            .expires_at
            .as_deref()
            .map(parse_timestamp)
            .transpose()?;
        let created = self
            .control
            .create_api_token(
                Actor::mcp(auth.user_id),
                input.user_id.unwrap_or(auth.user_id),
                &input.name,
                input.scopes.unwrap_or_else(|| vec!["*".to_string()]),
                input.allowed_models,
                input.log_mode.as_deref().unwrap_or("metadata"),
                input.sample_rate.unwrap_or(1.0),
                expires_at,
            )
            .await
            .map_err(tool_error)?;
        ok(json!({
            "token": created.plaintext,
            "record": created.record,
            "warning": "this token is shown once",
        }))
    }

    #[tool(
        name = "revoke_api_token",
        description = "Revoke an inference API token.",
        annotations(destructive_hint = true, idempotent_hint = true)
    )]
    async fn revoke_api_token(
        &self,
        context: RequestContext<RoleServer>,
        Parameters(input): Parameters<TokenIdInput>,
    ) -> Result<CallToolResult, ErrorData> {
        let auth = auth_from_context(&context)?;
        auth.require_write().map_err(tool_error)?;
        self.control
            .revoke_api_token(
                Actor::mcp(auth.user_id),
                input.user_id.unwrap_or(auth.user_id),
                input.id,
            )
            .await
            .map_err(tool_error)?;
        ok(json!({"revoked": true}))
    }

    #[tool(
        name = "set_api_token_logging",
        description = "Change a token's request logging mode: off, metadata or bodies.",
        annotations(destructive_hint = false, idempotent_hint = true)
    )]
    async fn set_api_token_logging(
        &self,
        context: RequestContext<RoleServer>,
        Parameters(input): Parameters<TokenLoggingInput>,
    ) -> Result<CallToolResult, ErrorData> {
        let auth = auth_from_context(&context)?;
        auth.require_write().map_err(tool_error)?;
        let applied = self
            .control
            .update_api_token_logging(
                Actor::mcp(auth.user_id),
                input.user_id.unwrap_or(auth.user_id),
                input.id,
                &input.log_mode,
            )
            .await
            .map_err(tool_error)?;
        ok(applied_value(applied))
    }

    #[tool(
        name = "list_management_tokens",
        description = "List management tokens. Manage these in the UI or CLI, not via MCP.",
        annotations(read_only_hint = true)
    )]
    async fn list_management_tokens(
        &self,
        context: RequestContext<RoleServer>,
        Parameters(input): Parameters<UserIdInput>,
    ) -> Result<CallToolResult, ErrorData> {
        let _auth = auth_from_context(&context)?;
        ok(self
            .control
            .list_management_tokens(input.user_id)
            .await
            .map_err(tool_error)?)
    }

    #[tool(
        name = "list_users",
        description = "List local users and their roles.",
        annotations(read_only_hint = true)
    )]
    async fn list_users(
        &self,
        context: RequestContext<RoleServer>,
    ) -> Result<CallToolResult, ErrorData> {
        let _auth = auth_from_context(&context)?;
        ok(self.control.list_users().await.map_err(tool_error)?)
    }

    #[tool(
        name = "update_user",
        description = "Change a user's role or disabled flag. The last active admin is protected.",
        annotations(destructive_hint = true, idempotent_hint = true)
    )]
    async fn update_user(
        &self,
        context: RequestContext<RoleServer>,
        Parameters(input): Parameters<UserUpdateInput>,
    ) -> Result<CallToolResult, ErrorData> {
        let auth = auth_from_context(&context)?;
        auth.require_write().map_err(tool_error)?;
        let applied = self
            .control
            .update_user(
                Actor::mcp(auth.user_id),
                input.id,
                input.role,
                input.disabled,
            )
            .await
            .map_err(tool_error)?;
        ok(applied_value(applied))
    }

    #[tool(
        name = "list_requests",
        description = "List recent inference requests with optional filters.",
        annotations(read_only_hint = true)
    )]
    async fn list_requests(
        &self,
        context: RequestContext<RoleServer>,
        Parameters(input): Parameters<RequestListInput>,
    ) -> Result<CallToolResult, ErrorData> {
        let _auth = auth_from_context(&context)?;
        let rows = self
            .control
            .list_requests(RequestLogFilter {
                limit: input.limit.unwrap_or(50),
                offset: input.offset.unwrap_or(0),
                model: input.model,
                status: input.status,
                user_id: input.user_id,
                token_id: input.token_id,
                operation: input.operation,
            })
            .await
            .map_err(tool_error)?;
        ok(rows)
    }

    #[tool(
        name = "get_usage",
        description = "Aggregate token and request usage since a duration or RFC 3339 time.",
        annotations(read_only_hint = true)
    )]
    async fn get_usage(
        &self,
        context: RequestContext<RoleServer>,
        Parameters(input): Parameters<UsageInput>,
    ) -> Result<CallToolResult, ErrorData> {
        let _auth = auth_from_context(&context)?;
        let since = parse_since(input.since.as_deref().unwrap_or("24h"))?;
        let group = match input.group_by.as_deref().unwrap_or("model") {
            "model" => UsageGroup::Model,
            "user" => UsageGroup::User,
            "token" => UsageGroup::Token,
            other => {
                return Err(ErrorData::invalid_params(
                    format!("unknown group_by {other}"),
                    None,
                ));
            }
        };
        ok(self
            .control
            .usage(since, group, input.limit.unwrap_or(50))
            .await
            .map_err(tool_error)?)
    }

    #[tool(
        name = "list_audit",
        description = "List recent control-plane audit entries.",
        annotations(read_only_hint = true)
    )]
    async fn list_audit(
        &self,
        context: RequestContext<RoleServer>,
        Parameters(input): Parameters<PageInput>,
    ) -> Result<CallToolResult, ErrorData> {
        let _auth = auth_from_context(&context)?;
        ok(self
            .control
            .list_audit(input.limit.unwrap_or(50), input.offset.unwrap_or(0))
            .await
            .map_err(tool_error)?)
    }

    #[tool(
        name = "list_batches",
        description = "List batch jobs across all users.",
        annotations(read_only_hint = true)
    )]
    async fn list_batches(
        &self,
        context: RequestContext<RoleServer>,
        Parameters(input): Parameters<PageInput>,
    ) -> Result<CallToolResult, ErrorData> {
        let _auth = auth_from_context(&context)?;
        ok(self
            .control
            .list_batches(input.limit.unwrap_or(50), input.offset.unwrap_or(0))
            .await
            .map_err(tool_error)?)
    }

    #[tool(
        name = "get_batch",
        description = "Show one batch job.",
        annotations(read_only_hint = true)
    )]
    async fn get_batch(
        &self,
        context: RequestContext<RoleServer>,
        Parameters(input): Parameters<BatchIdInput>,
    ) -> Result<CallToolResult, ErrorData> {
        let _auth = auth_from_context(&context)?;
        ok(self.control.get_batch(input.id).await.map_err(tool_error)?)
    }

    #[tool(
        name = "cancel_batch",
        description = "Request cancellation of a batch job.",
        annotations(destructive_hint = true, idempotent_hint = true)
    )]
    async fn cancel_batch(
        &self,
        context: RequestContext<RoleServer>,
        Parameters(input): Parameters<BatchIdInput>,
    ) -> Result<CallToolResult, ErrorData> {
        let auth = auth_from_context(&context)?;
        auth.require_write().map_err(tool_error)?;
        self.control
            .cancel_batch(Actor::mcp(auth.user_id), input.id)
            .await
            .map_err(tool_error)?;
        ok(json!({"cancelled": true}))
    }
}

#[derive(Debug, Deserialize, JsonSchema)]
struct UserIdInput {
    user_id: Option<Uuid>,
}

fn ok(value: impl serde::Serialize) -> Result<CallToolResult, ErrorData> {
    let text = serde_json::to_string_pretty(&value)
        .map_err(|error| ErrorData::internal_error(error.to_string(), None))?;
    Ok(CallToolResult::success(vec![ContentBlock::text(text)]))
}

fn applied_value<T: serde::Serialize>(applied: crate::manage::service::Applied<T>) -> Value {
    let crate::manage::service::Applied {
        value,
        reload_error,
    } = applied;
    match reload_error {
        Some(error) => json!({
            "data": value,
            "meta": {"catalog_reload": "failed", "error": error},
        }),
        None => json!({"data": value}),
    }
}

fn parse_timestamp(value: &str) -> Result<OffsetDateTime, ErrorData> {
    OffsetDateTime::parse(value, &Rfc3339)
        .map_err(|_| ErrorData::invalid_params("expected an RFC 3339 timestamp", None))
}

fn parse_since(value: &str) -> Result<OffsetDateTime, ErrorData> {
    let value = value.trim();
    if let Some(number) = value.strip_suffix('m') {
        let minutes: i64 = number
            .parse()
            .map_err(|_| ErrorData::invalid_params("invalid since duration", None))?;
        return Ok(OffsetDateTime::now_utc() - time::Duration::minutes(minutes));
    }
    if let Some(number) = value.strip_suffix('h') {
        let hours: i64 = number
            .parse()
            .map_err(|_| ErrorData::invalid_params("invalid since duration", None))?;
        return Ok(OffsetDateTime::now_utc() - time::Duration::hours(hours));
    }
    if let Some(number) = value.strip_suffix('d') {
        let days: i64 = number
            .parse()
            .map_err(|_| ErrorData::invalid_params("invalid since duration", None))?;
        return Ok(OffsetDateTime::now_utc() - time::Duration::days(days));
    }
    parse_timestamp(value)
}
