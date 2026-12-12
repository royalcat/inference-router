//! Shared control-plane operations used by the UI, JSON API and MCP.
//!
//! Authorization is deliberately not implemented here: callers establish an
//! [`AuthContext`](crate::manage::auth::AuthContext) first. The service owns
//! validation, encryption, audit and catalog reload so all three surfaces
//! behave the same.

use std::sync::Arc;

use inference_api::types::Capabilities;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use time::OffsetDateTime;
use uuid::Uuid;

use crate::app::ReloadableEngine;
use crate::config::Config;
use crate::crypto::MasterKey;
use crate::manage::error::ManageError;
use crate::manage::tokens::{
    CreatedManagementToken, ManagementTokenStore, SCOPE_READ, SCOPE_WRITE,
};
use crate::store::{
    ApiTokenRecord, AuditRecord, BatchJobRecord, DeploymentRecord, ManagedRequestRow,
    ManagementTokenRecord, ModelRecord, ProviderRecord, RequestLogFilter, Store, UsageGroup,
    UsageSummaryRecord, UserRecord,
};
use crate::tokens::{CreatedToken, TokenStore};

const PROVIDER_KINDS: &[&str] = &["openai", "anthropic", "systemone", "ollama"];
const LOG_MODES: &[&str] = &["off", "metadata", "bodies"];

#[derive(Debug, Clone, Copy)]
pub struct Actor {
    pub user_id: Option<Uuid>,
    pub source: &'static str,
}

impl Actor {
    pub fn api(user_id: Uuid) -> Self {
        Self {
            user_id: Some(user_id),
            source: "api",
        }
    }

    pub fn mcp(user_id: Uuid) -> Self {
        Self {
            user_id: Some(user_id),
            source: "mcp",
        }
    }

    pub fn ui(user_id: Option<Uuid>) -> Self {
        Self {
            user_id,
            source: "ui",
        }
    }
}

#[derive(Debug, Clone)]
pub struct Applied<T> {
    pub value: T,
    pub reload_error: Option<String>,
}

#[derive(Clone)]
pub struct ControlPlane {
    pub store: Arc<dyn Store>,
    pub master_key: MasterKey,
    pub engine: Arc<ReloadableEngine>,
    pub tokens: TokenStore,
    pub management_tokens: ManagementTokenStore,
    pub config: Arc<Config>,
}

impl ControlPlane {
    pub fn new(
        store: Arc<dyn Store>,
        master_key: MasterKey,
        engine: Arc<ReloadableEngine>,
        config: Arc<Config>,
    ) -> Self {
        Self {
            tokens: TokenStore::new(store.clone()),
            management_tokens: ManagementTokenStore::new(store.clone()),
            store,
            master_key,
            engine,
            config,
        }
    }

    async fn reload(&self) -> Option<String> {
        match self.engine.reload().await {
            Ok(()) => None,
            Err(error) => {
                tracing::warn!(%error, "could not reload the routing catalog");
                Some(error.to_string())
            }
        }
    }

    async fn audit(&self, actor: Actor, action: &str, target: Option<&str>, detail: Value) {
        let mut detail = detail;
        if let Some(object) = detail.as_object_mut() {
            object.insert("source".to_string(), json!(actor.source));
        }
        if let Err(error) = self
            .store
            .audit(actor.user_id, action, target, Some(&detail))
            .await
        {
            tracing::warn!(%error, "could not write audit log");
        }
    }

    pub async fn status(&self) -> Result<StatusView, ManageError> {
        let stats = self.store.dashboard_stats(None).await?;
        Ok(StatusView {
            version: env!("CARGO_PKG_VERSION").to_string(),
            database: self.config.database_kind().to_string(),
            public_url: self.config.effective_public_url(),
            oidc: self.config.oidc.as_ref().map(|oidc| OidcStatus {
                issuer: oidc.issuer.clone(),
                audience: oidc
                    .audience
                    .clone()
                    .unwrap_or_else(|| oidc.client_id.clone()),
            }),
            mcp_enabled: self.config.mcp_enabled,
            management_enabled: self.config.manage_enabled,
            counts: StatusCounts {
                users: stats.users,
                models: stats.models,
                active_tokens: stats.active_tokens,
            },
        })
    }

    // ------------------------------------------------------------------
    // Providers
    // ------------------------------------------------------------------

    pub async fn list_providers(&self) -> Result<Vec<ProviderView>, ManageError> {
        Ok(self
            .store
            .list_providers()
            .await?
            .into_iter()
            .map(ProviderView::from)
            .collect())
    }

    pub async fn get_provider(&self, id: Uuid) -> Result<ProviderView, ManageError> {
        self.store
            .get_provider(id)
            .await?
            .map(ProviderView::from)
            .ok_or_else(|| ManageError::not_found("provider not found"))
    }

    pub async fn create_provider(
        &self,
        actor: Actor,
        input: CreateProvider,
    ) -> Result<Applied<ProviderView>, ManageError> {
        let name = require_text(&input.name, "provider name")?;
        let kind = validate_provider_kind(&input.kind)?;
        let base_url = validate_base_url(&input.base_url)?;
        let timeout_ms = validate_timeout(input.timeout_ms)?;
        let stream_idle_timeout_ms = validate_stream_idle_timeout(input.stream_idle_timeout_ms)?;
        let api_key = input
            .api_key
            .as_deref()
            .map(str::trim)
            .filter(|key| !key.is_empty())
            .map(|key| self.master_key.encrypt(key.as_bytes()))
            .transpose()
            .map_err(|error| ManageError::internal(error.to_string()))?;
        let record = ProviderRecord {
            id: Uuid::now_v7(),
            name: name.clone(),
            kind: kind.to_string(),
            base_url,
            api_key_ciphertext: api_key,
            headers: json!({}),
            timeout_ms,
            stream_idle_timeout_ms,
            enabled: input.enabled.unwrap_or(true),
            inline_media: input.inline_media.unwrap_or(false),
            created_at: OffsetDateTime::now_utc(),
        };
        self.store.insert_provider(&record).await?;
        self.audit(
            actor,
            "provider.created",
            Some(&name),
            json!({"id": record.id}),
        )
        .await;
        let warning = self.reload().await;
        Ok(Applied {
            value: ProviderView::from(record),
            reload_error: warning,
        })
    }

    pub async fn update_provider(
        &self,
        actor: Actor,
        id: Uuid,
        input: UpdateProvider,
    ) -> Result<Applied<ProviderView>, ManageError> {
        let mut record = self
            .store
            .get_provider(id)
            .await?
            .ok_or_else(|| ManageError::not_found("provider not found"))?;
        if let Some(name) = input.name {
            record.name = require_text(&name, "provider name")?;
        }
        if let Some(kind) = input.kind {
            record.kind = validate_provider_kind(&kind)?.to_string();
        }
        if let Some(base_url) = input.base_url {
            record.base_url = validate_base_url(&base_url)?;
        }
        if let Some(timeout_ms) = input.timeout_ms {
            record.timeout_ms = validate_timeout(Some(timeout_ms))?;
        }
        if input.clear_stream_idle_timeout.unwrap_or(false) {
            record.stream_idle_timeout_ms = None;
        } else if let Some(stream_idle_timeout_ms) = input.stream_idle_timeout_ms {
            record.stream_idle_timeout_ms =
                validate_stream_idle_timeout(Some(stream_idle_timeout_ms))?;
        }
        if let Some(enabled) = input.enabled {
            record.enabled = enabled;
        }
        if let Some(inline_media) = input.inline_media {
            record.inline_media = inline_media;
        }
        if input.clear_api_key.unwrap_or(false) {
            record.api_key_ciphertext = None;
        } else if let Some(api_key) = input
            .api_key
            .as_deref()
            .map(str::trim)
            .filter(|key| !key.is_empty())
        {
            record.api_key_ciphertext = Some(
                self.master_key
                    .encrypt(api_key.as_bytes())
                    .map_err(|error| ManageError::internal(error.to_string()))?,
            );
        }
        self.store.update_provider(&record).await?;
        self.audit(
            actor,
            "provider.updated",
            Some(&record.name),
            json!({
                "id": record.id,
                "enabled": record.enabled,
                "inline_media": record.inline_media,
            }),
        )
        .await;
        let warning = self.reload().await;
        Ok(Applied {
            value: ProviderView::from(record),
            reload_error: warning,
        })
    }

    pub async fn delete_provider(
        &self,
        actor: Actor,
        id: Uuid,
    ) -> Result<Applied<()>, ManageError> {
        let provider = self
            .store
            .get_provider(id)
            .await?
            .ok_or_else(|| ManageError::not_found("provider not found"))?;
        let deployments = self.store.list_deployments().await?;
        if deployments
            .iter()
            .any(|deployment| deployment.provider_id == id)
        {
            return Err(ManageError::conflict(
                "provider is still referenced by deployments",
            ));
        }
        self.store.delete_provider(id).await?;
        self.audit(
            actor,
            "provider.deleted",
            Some(&provider.name),
            json!({"id": provider.id}),
        )
        .await;
        let warning = self.reload().await;
        Ok(Applied {
            value: (),
            reload_error: warning,
        })
    }

    // ------------------------------------------------------------------
    // Models
    // ------------------------------------------------------------------

    pub async fn list_models(&self) -> Result<Vec<ModelView>, ManageError> {
        let deployments = self.store.list_deployments().await?;
        Ok(self
            .store
            .list_models()
            .await?
            .into_iter()
            .map(|record| ModelView::from_record(record, &deployments))
            .collect())
    }

    pub async fn get_model(&self, id: &str) -> Result<ModelView, ManageError> {
        let record = self
            .store
            .get_model(id)
            .await?
            .ok_or_else(|| ManageError::not_found("model not found"))?;
        let deployments = self.store.list_deployments().await?;
        Ok(ModelView::from_record(record, &deployments))
    }

    pub async fn create_model(
        &self,
        actor: Actor,
        input: CreateModel,
    ) -> Result<Applied<ModelView>, ManageError> {
        let id = validate_model_id(&input.id)?;
        if self.store.get_model(id).await?.is_some() {
            return Err(ManageError::conflict("model id already exists"));
        }
        let record = ModelRecord {
            id: id.to_string(),
            name: require_text(&input.name, "model name")?,
            description: input.description,
            context_length: input.context_length.filter(|value| *value > 0),
            max_completion_tokens: input.max_completion_tokens.filter(|value| *value > 0),
            pricing: input.pricing,
            capabilities: capabilities_value(input.capabilities)?,
            supported_parameters: input.supported_parameters.unwrap_or_default(),
            policy: input.policy.unwrap_or_else(|| json!({})),
            enabled: input.enabled.unwrap_or(true),
            created_at: OffsetDateTime::now_utc(),
        };
        self.store.insert_model(&record).await?;
        self.audit(actor, "model.created", Some(&record.id), json!({}))
            .await;
        let warning = self.reload().await;
        let deployments = self.store.list_deployments().await?;
        Ok(Applied {
            value: ModelView::from_record(record, &deployments),
            reload_error: warning,
        })
    }

    pub async fn update_model(
        &self,
        actor: Actor,
        id: &str,
        input: UpdateModel,
    ) -> Result<Applied<ModelView>, ManageError> {
        let mut record = self
            .store
            .get_model(id)
            .await?
            .ok_or_else(|| ManageError::not_found("model not found"))?;
        if let Some(name) = input.name {
            record.name = require_text(&name, "model name")?;
        }
        if let Some(description) = input.description {
            record.description = Some(description);
        }
        if let Some(value) = input.context_length {
            record.context_length = (value > 0).then_some(value);
        }
        if let Some(value) = input.max_completion_tokens {
            record.max_completion_tokens = (value > 0).then_some(value);
        }
        if let Some(pricing) = input.pricing {
            record.pricing = Some(pricing);
        }
        if let Some(capabilities) = input.capabilities {
            record.capabilities = capabilities_value(capabilities)?;
        }
        if let Some(parameters) = input.supported_parameters {
            record.supported_parameters = parameters;
        }
        if let Some(policy) = input.policy {
            record.policy = policy;
        }
        if let Some(enabled) = input.enabled {
            record.enabled = enabled;
        }
        self.store.update_model(&record).await?;
        self.audit(
            actor,
            "model.updated",
            Some(&record.id),
            json!({"enabled": record.enabled}),
        )
        .await;
        let warning = self.reload().await;
        let deployments = self.store.list_deployments().await?;
        Ok(Applied {
            value: ModelView::from_record(record, &deployments),
            reload_error: warning,
        })
    }

    pub async fn delete_model(&self, actor: Actor, id: &str) -> Result<Applied<()>, ManageError> {
        let model = self
            .store
            .get_model(id)
            .await?
            .ok_or_else(|| ManageError::not_found("model not found"))?;
        let deployments = self.store.list_deployments().await?;
        if deployments
            .iter()
            .any(|deployment| deployment.model_id == id)
        {
            return Err(ManageError::conflict(
                "model is still referenced by deployments",
            ));
        }
        self.store.delete_model(id).await?;
        self.audit(actor, "model.deleted", Some(&model.id), json!({}))
            .await;
        let warning = self.reload().await;
        Ok(Applied {
            value: (),
            reload_error: warning,
        })
    }

    // ------------------------------------------------------------------
    // Deployments
    // ------------------------------------------------------------------

    pub async fn list_deployments(&self) -> Result<Vec<DeploymentView>, ManageError> {
        let providers = self.store.list_providers().await?;
        Ok(self
            .store
            .list_deployments()
            .await?
            .into_iter()
            .map(|record| DeploymentView::from_record(record, &providers))
            .collect())
    }

    pub async fn get_deployment(&self, id: Uuid) -> Result<DeploymentView, ManageError> {
        let record = self
            .store
            .get_deployment(id)
            .await?
            .ok_or_else(|| ManageError::not_found("deployment not found"))?;
        let providers = self.store.list_providers().await?;
        Ok(DeploymentView::from_record(record, &providers))
    }

    pub async fn create_deployment(
        &self,
        actor: Actor,
        input: CreateDeployment,
    ) -> Result<Applied<DeploymentView>, ManageError> {
        let model_id = require_text(&input.model_id, "model id")?;
        let upstream_model = require_text(&input.upstream_model, "upstream model")?;
        self.store
            .get_model(&model_id)
            .await?
            .ok_or_else(|| ManageError::invalid("model does not exist"))?;
        self.store
            .get_provider(input.provider_id)
            .await?
            .ok_or_else(|| ManageError::invalid("provider does not exist"))?;
        let record = DeploymentRecord {
            id: Uuid::now_v7(),
            model_id: model_id.clone(),
            provider_id: input.provider_id,
            upstream_model,
            weight: input.weight.unwrap_or(1).max(1),
            priority: input.priority.unwrap_or(0).max(0),
            capabilities: capabilities_value(input.capabilities)?,
            pricing: input.pricing,
            timeout_ms: validate_timeout(input.timeout_ms)?,
            enabled: input.enabled.unwrap_or(true),
            created_at: OffsetDateTime::now_utc(),
        };
        self.store.insert_deployment(&record).await?;
        self.audit(
            actor,
            "deployment.created",
            Some(&model_id),
            json!({"id": record.id, "provider_id": record.provider_id}),
        )
        .await;
        let warning = self.reload().await;
        let providers = self.store.list_providers().await?;
        Ok(Applied {
            value: DeploymentView::from_record(record, &providers),
            reload_error: warning,
        })
    }

    pub async fn update_deployment(
        &self,
        actor: Actor,
        id: Uuid,
        input: UpdateDeployment,
    ) -> Result<Applied<DeploymentView>, ManageError> {
        let mut record = self
            .store
            .get_deployment(id)
            .await?
            .ok_or_else(|| ManageError::not_found("deployment not found"))?;
        if let Some(model_id) = input.model_id {
            let model_id = require_text(&model_id, "model id")?;
            self.store
                .get_model(&model_id)
                .await?
                .ok_or_else(|| ManageError::invalid("model does not exist"))?;
            record.model_id = model_id;
        }
        if let Some(provider_id) = input.provider_id {
            self.store
                .get_provider(provider_id)
                .await?
                .ok_or_else(|| ManageError::invalid("provider does not exist"))?;
            record.provider_id = provider_id;
        }
        if let Some(upstream_model) = input.upstream_model {
            record.upstream_model = require_text(&upstream_model, "upstream model")?;
        }
        if let Some(weight) = input.weight {
            record.weight = weight.max(1);
        }
        if let Some(priority) = input.priority {
            record.priority = priority.max(0);
        }
        if let Some(capabilities) = input.capabilities {
            record.capabilities = capabilities_value(capabilities)?;
        }
        if let Some(pricing) = input.pricing {
            record.pricing = Some(pricing);
        }
        if let Some(timeout_ms) = input.timeout_ms {
            record.timeout_ms = validate_timeout(Some(timeout_ms))?;
        }
        if let Some(enabled) = input.enabled {
            record.enabled = enabled;
        }
        self.store.update_deployment(&record).await?;
        self.audit(
            actor,
            "deployment.updated",
            Some(&record.model_id),
            json!({"id": record.id, "enabled": record.enabled}),
        )
        .await;
        let warning = self.reload().await;
        let providers = self.store.list_providers().await?;
        Ok(Applied {
            value: DeploymentView::from_record(record, &providers),
            reload_error: warning,
        })
    }

    pub async fn delete_deployment(
        &self,
        actor: Actor,
        id: Uuid,
    ) -> Result<Applied<()>, ManageError> {
        let record = self
            .store
            .get_deployment(id)
            .await?
            .ok_or_else(|| ManageError::not_found("deployment not found"))?;
        self.store.delete_deployment(id).await?;
        self.audit(
            actor,
            "deployment.deleted",
            Some(&record.model_id),
            json!({"id": record.id}),
        )
        .await;
        let warning = self.reload().await;
        Ok(Applied {
            value: (),
            reload_error: warning,
        })
    }

    // ------------------------------------------------------------------
    // API tokens
    // ------------------------------------------------------------------

    pub async fn list_api_tokens(
        &self,
        user_id: Uuid,
    ) -> Result<Vec<crate::store::ApiTokenRecord>, ManageError> {
        Ok(self.tokens.list_visible(user_id, false).await?)
    }

    #[allow(clippy::too_many_arguments)]
    pub async fn create_api_token(
        &self,
        actor: Actor,
        user_id: Uuid,
        name: &str,
        scopes: Vec<String>,
        allowed_models: Option<Vec<String>>,
        log_mode: &str,
        sample_rate: f64,
        expires_at: Option<OffsetDateTime>,
    ) -> Result<CreatedToken, ManageError> {
        if !LOG_MODES.contains(&log_mode) {
            return Err(ManageError::invalid(
                "log_mode must be off, metadata or bodies",
            ));
        }
        if !(0.0..=1.0).contains(&sample_rate) {
            return Err(ManageError::invalid("sample_rate must be between 0 and 1"));
        }
        let user = self
            .store
            .user_by_id(user_id)
            .await?
            .ok_or_else(|| ManageError::invalid("user does not exist"))?;
        if user.disabled {
            return Err(ManageError::invalid("user is disabled"));
        }
        let created = self
            .tokens
            .create(
                user_id,
                name,
                scopes,
                allowed_models,
                log_mode,
                sample_rate,
                expires_at,
            )
            .await?;
        self.audit(
            actor,
            "token.created",
            Some(&created.record.name),
            json!({"user_id": user_id, "token_id": created.record.id}),
        )
        .await;
        Ok(created)
    }

    pub async fn revoke_api_token(
        &self,
        actor: Actor,
        user_id: Uuid,
        token_id: Uuid,
    ) -> Result<(), ManageError> {
        self.tokens.revoke(user_id, token_id).await?;
        self.audit(
            actor,
            "token.revoked",
            Some(&token_id.to_string()),
            json!({"user_id": user_id}),
        )
        .await;
        Ok(())
    }

    pub async fn update_api_token_logging(
        &self,
        actor: Actor,
        user_id: Uuid,
        token_id: Uuid,
        log_mode: &str,
    ) -> Result<Applied<ApiTokenRecord>, ManageError> {
        if !LOG_MODES.contains(&log_mode) {
            return Err(ManageError::invalid(
                "log_mode must be off, metadata or bodies",
            ));
        }
        let record = self
            .tokens
            .set_log_mode(user_id, token_id, log_mode)
            .await?
            .ok_or_else(|| ManageError::not_found("token not found"))?;
        self.audit(
            actor,
            "token.logging_updated",
            Some(&record.name),
            json!({
                "user_id": user_id,
                "token_id": token_id,
                "log_mode": log_mode,
            }),
        )
        .await;
        Ok(Applied {
            value: record,
            reload_error: None,
        })
    }

    // ------------------------------------------------------------------
    // Management tokens
    // ------------------------------------------------------------------

    pub async fn list_management_tokens(
        &self,
        user_id: Option<Uuid>,
    ) -> Result<Vec<ManagementTokenRecord>, ManageError> {
        Ok(self.management_tokens.list(user_id).await?)
    }

    pub async fn create_management_token(
        &self,
        actor: Actor,
        user_id: Uuid,
        name: &str,
        scopes: Vec<String>,
        expires_at: Option<OffsetDateTime>,
    ) -> Result<CreatedManagementToken, ManageError> {
        let user = self
            .store
            .user_by_id(user_id)
            .await?
            .ok_or_else(|| ManageError::invalid("user does not exist"))?;
        if user.disabled {
            return Err(ManageError::invalid("user is disabled"));
        }
        if user.role != "admin" {
            return Err(ManageError::invalid(
                "management tokens can only be issued to administrators",
            ));
        }
        let created = self
            .management_tokens
            .create(user_id, name, scopes, expires_at)
            .await?;
        self.audit(
            actor,
            "management_token.created",
            Some(&created.record.name),
            json!({"user_id": user_id, "token_id": created.record.id, "scopes": created.record.scopes}),
        )
        .await;
        Ok(created)
    }

    pub async fn revoke_management_token(
        &self,
        actor: Actor,
        token_id: Uuid,
    ) -> Result<(), ManageError> {
        self.management_tokens.revoke(token_id).await?;
        self.audit(
            actor,
            "management_token.revoked",
            Some(&token_id.to_string()),
            json!({}),
        )
        .await;
        Ok(())
    }

    // ------------------------------------------------------------------
    // Users
    // ------------------------------------------------------------------

    pub async fn list_users(&self) -> Result<Vec<UserView>, ManageError> {
        Ok(self
            .store
            .list_users()
            .await?
            .into_iter()
            .map(UserView::from)
            .collect())
    }

    pub async fn update_user(
        &self,
        actor: Actor,
        user_id: Uuid,
        role: Option<String>,
        disabled: Option<bool>,
    ) -> Result<Applied<UserView>, ManageError> {
        let mut user = self
            .store
            .user_by_id(user_id)
            .await?
            .ok_or_else(|| ManageError::not_found("user not found"))?;
        let new_role = role.clone().unwrap_or_else(|| user.role.clone());
        let new_disabled = disabled.unwrap_or(user.disabled);
        if !matches!(new_role.as_str(), "admin" | "user") {
            return Err(ManageError::invalid("role must be admin or user"));
        }
        if user.role == "admin" && (new_role != "admin" || new_disabled) {
            let users = self.store.list_users().await?;
            let other_admins = users
                .iter()
                .filter(|other| other.id != user.id && other.role == "admin" && !other.disabled)
                .count();
            if other_admins == 0 {
                return Err(ManageError::conflict(
                    "cannot demote or disable the last active administrator",
                ));
            }
        }
        self.store
            .set_user_role(user_id, &new_role, new_disabled)
            .await?;
        user.role = new_role;
        user.disabled = new_disabled;
        self.audit(
            actor,
            "user.updated",
            Some(&user.email),
            json!({"role": user.role, "disabled": user.disabled}),
        )
        .await;
        Ok(Applied {
            value: UserView::from(user),
            reload_error: None,
        })
    }

    // ------------------------------------------------------------------
    // Observability
    // ------------------------------------------------------------------

    pub async fn list_requests(
        &self,
        filter: RequestLogFilter,
    ) -> Result<Vec<RequestView>, ManageError> {
        let filter = RequestLogFilter {
            limit: filter.limit.clamp(1, 200),
            offset: filter.offset.max(0),
            ..filter
        };
        Ok(self
            .store
            .request_logs_filtered(&filter)
            .await?
            .into_iter()
            .map(RequestView::from)
            .collect())
    }

    pub async fn usage(
        &self,
        since: OffsetDateTime,
        group: UsageGroup,
        limit: i64,
    ) -> Result<Vec<UsageSummaryRecord>, ManageError> {
        Ok(self
            .store
            .usage_summary(since, group, limit.clamp(1, 100), None)
            .await?)
    }

    pub async fn list_audit(
        &self,
        limit: i64,
        offset: i64,
    ) -> Result<Vec<AuditRecord>, ManageError> {
        Ok(self
            .store
            .recent_audit(limit.clamp(1, 200), offset.max(0))
            .await?)
    }

    pub async fn list_batches(
        &self,
        limit: i64,
        offset: i64,
    ) -> Result<Vec<BatchJobRecord>, ManageError> {
        Ok(self
            .store
            .list_all_batch_jobs(limit.clamp(1, 200), offset.max(0))
            .await?)
    }

    pub async fn get_batch(&self, id: Uuid) -> Result<BatchJobRecord, ManageError> {
        self.store
            .get_batch_job_any(id)
            .await?
            .ok_or_else(|| ManageError::not_found("batch job not found"))
    }

    pub async fn cancel_batch(&self, actor: Actor, id: Uuid) -> Result<(), ManageError> {
        self.get_batch(id).await?;
        self.store.cancel_batch_job_any(id).await?;
        self.audit(actor, "batch.cancelled", Some(&id.to_string()), json!({}))
            .await;
        Ok(())
    }

    pub async fn reload_catalog(&self, actor: Actor) -> Result<(), ManageError> {
        let warning = self.reload().await;
        self.audit(
            actor,
            "catalog.reloaded",
            None,
            json!({"ok": warning.is_none()}),
        )
        .await;
        match warning {
            Some(error) => Err(ManageError::internal(format!(
                "catalog reload failed: {error}"
            ))),
            None => Ok(()),
        }
    }
}

// ----------------------------------------------------------------------
// Inputs and views
// ----------------------------------------------------------------------

#[derive(Debug, Clone, Deserialize)]
pub struct CreateProvider {
    pub name: String,
    pub kind: String,
    pub base_url: String,
    #[serde(default)]
    pub api_key: Option<String>,
    #[serde(default)]
    pub timeout_ms: Option<i32>,
    #[serde(default)]
    pub stream_idle_timeout_ms: Option<i32>,
    #[serde(default)]
    pub enabled: Option<bool>,
    #[serde(default)]
    pub inline_media: Option<bool>,
}

#[derive(Debug, Clone, Deserialize, Default)]
pub struct UpdateProvider {
    #[serde(default)]
    pub name: Option<String>,
    #[serde(default)]
    pub kind: Option<String>,
    #[serde(default)]
    pub base_url: Option<String>,
    #[serde(default)]
    pub api_key: Option<String>,
    #[serde(default)]
    pub clear_api_key: Option<bool>,
    #[serde(default)]
    pub timeout_ms: Option<i32>,
    #[serde(default)]
    pub stream_idle_timeout_ms: Option<i32>,
    #[serde(default)]
    pub clear_stream_idle_timeout: Option<bool>,
    #[serde(default)]
    pub enabled: Option<bool>,
    #[serde(default)]
    pub inline_media: Option<bool>,
}

#[derive(Debug, Clone, Serialize)]
pub struct ProviderView {
    pub id: Uuid,
    pub name: String,
    pub kind: String,
    pub base_url: String,
    pub timeout_ms: Option<i32>,
    pub stream_idle_timeout_ms: Option<i32>,
    pub enabled: bool,
    pub inline_media: bool,
    pub has_api_key: bool,
    pub created_at: String,
}

impl From<ProviderRecord> for ProviderView {
    fn from(record: ProviderRecord) -> Self {
        Self {
            id: record.id,
            name: record.name,
            kind: record.kind,
            base_url: record.base_url,
            timeout_ms: record.timeout_ms,
            stream_idle_timeout_ms: record.stream_idle_timeout_ms,
            enabled: record.enabled,
            inline_media: record.inline_media,
            has_api_key: record.api_key_ciphertext.is_some(),
            created_at: timestamp(record.created_at),
        }
    }
}

#[derive(Debug, Clone, Deserialize)]
pub struct CreateModel {
    pub id: String,
    pub name: String,
    #[serde(default)]
    pub description: Option<String>,
    #[serde(default)]
    pub context_length: Option<i32>,
    #[serde(default)]
    pub max_completion_tokens: Option<i32>,
    #[serde(default)]
    pub pricing: Option<Value>,
    #[serde(default)]
    pub capabilities: Capabilities,
    #[serde(default)]
    pub supported_parameters: Option<Vec<String>>,
    #[serde(default)]
    pub policy: Option<Value>,
    #[serde(default)]
    pub enabled: Option<bool>,
}

#[derive(Debug, Clone, Deserialize, Default)]
pub struct UpdateModel {
    #[serde(default)]
    pub name: Option<String>,
    #[serde(default)]
    pub description: Option<String>,
    #[serde(default)]
    pub context_length: Option<i32>,
    #[serde(default)]
    pub max_completion_tokens: Option<i32>,
    #[serde(default)]
    pub pricing: Option<Value>,
    #[serde(default)]
    pub capabilities: Option<Capabilities>,
    #[serde(default)]
    pub supported_parameters: Option<Vec<String>>,
    #[serde(default)]
    pub policy: Option<Value>,
    #[serde(default)]
    pub enabled: Option<bool>,
}

#[derive(Debug, Clone, Serialize)]
pub struct ModelView {
    pub id: String,
    pub name: String,
    pub description: Option<String>,
    pub context_length: Option<i32>,
    pub max_completion_tokens: Option<i32>,
    pub pricing: Option<Value>,
    pub capabilities: Capabilities,
    pub supported_parameters: Vec<String>,
    pub policy: Value,
    pub enabled: bool,
    pub deployments: i64,
    pub created_at: String,
}

impl ModelView {
    fn from_record(record: ModelRecord, deployments: &[DeploymentRecord]) -> Self {
        Self {
            id: record.id.clone(),
            name: record.name,
            description: record.description,
            context_length: record.context_length,
            max_completion_tokens: record.max_completion_tokens,
            pricing: record.pricing,
            capabilities: serde_json::from_value(record.capabilities).unwrap_or_default(),
            supported_parameters: record.supported_parameters,
            policy: record.policy,
            enabled: record.enabled,
            deployments: deployments
                .iter()
                .filter(|deployment| deployment.model_id == record.id)
                .count() as i64,
            created_at: timestamp(record.created_at),
        }
    }
}

#[derive(Debug, Clone, Deserialize)]
pub struct CreateDeployment {
    pub model_id: String,
    pub provider_id: Uuid,
    pub upstream_model: String,
    #[serde(default)]
    pub weight: Option<i32>,
    #[serde(default)]
    pub priority: Option<i32>,
    #[serde(default)]
    pub capabilities: Capabilities,
    #[serde(default)]
    pub pricing: Option<Value>,
    #[serde(default)]
    pub timeout_ms: Option<i32>,
    #[serde(default)]
    pub enabled: Option<bool>,
}

#[derive(Debug, Clone, Deserialize, Default)]
pub struct UpdateDeployment {
    #[serde(default)]
    pub model_id: Option<String>,
    #[serde(default)]
    pub provider_id: Option<Uuid>,
    #[serde(default)]
    pub upstream_model: Option<String>,
    #[serde(default)]
    pub weight: Option<i32>,
    #[serde(default)]
    pub priority: Option<i32>,
    #[serde(default)]
    pub capabilities: Option<Capabilities>,
    #[serde(default)]
    pub pricing: Option<Value>,
    #[serde(default)]
    pub timeout_ms: Option<i32>,
    #[serde(default)]
    pub enabled: Option<bool>,
}

#[derive(Debug, Clone, Serialize)]
pub struct DeploymentView {
    pub id: Uuid,
    pub model_id: String,
    pub provider_id: Uuid,
    pub provider: Option<String>,
    pub upstream_model: String,
    pub weight: i32,
    pub priority: i32,
    pub capabilities: Capabilities,
    pub pricing: Option<Value>,
    pub timeout_ms: Option<i32>,
    pub enabled: bool,
    pub created_at: String,
}

impl DeploymentView {
    fn from_record(record: DeploymentRecord, providers: &[ProviderRecord]) -> Self {
        Self {
            id: record.id,
            model_id: record.model_id,
            provider_id: record.provider_id,
            provider: providers
                .iter()
                .find(|provider| provider.id == record.provider_id)
                .map(|provider| provider.name.clone()),
            upstream_model: record.upstream_model,
            weight: record.weight,
            priority: record.priority,
            capabilities: serde_json::from_value(record.capabilities).unwrap_or_default(),
            pricing: record.pricing,
            timeout_ms: record.timeout_ms,
            enabled: record.enabled,
            created_at: timestamp(record.created_at),
        }
    }
}

#[derive(Debug, Clone, Serialize)]
pub struct UserView {
    pub id: Uuid,
    pub email: String,
    pub name: String,
    pub role: String,
    pub disabled: bool,
    pub created_at: String,
    pub last_login_at: Option<String>,
}

impl From<UserRecord> for UserView {
    fn from(record: UserRecord) -> Self {
        Self {
            id: record.id,
            email: record.email,
            name: record.name,
            role: record.role,
            disabled: record.disabled,
            created_at: timestamp(record.created_at),
            last_login_at: record.last_login_at.map(timestamp),
        }
    }
}

#[derive(Debug, Clone, Serialize)]
pub struct RequestView {
    pub id: Uuid,
    pub request_id: String,
    pub model: String,
    pub provider: Option<String>,
    pub operation: String,
    pub status: i32,
    pub error_kind: Option<String>,
    pub error_message: Option<String>,
    pub latency_ms: i64,
    pub prompt_tokens: i32,
    pub completion_tokens: i32,
    pub total_tokens: i32,
    pub cost: Option<f64>,
    pub cancelled: bool,
    pub user_id: Option<Uuid>,
    pub token_id: Option<Uuid>,
    pub token_prefix: Option<String>,
    pub created_at: String,
}

impl From<ManagedRequestRow> for RequestView {
    fn from(row: ManagedRequestRow) -> Self {
        Self {
            id: row.id,
            request_id: row.request_id,
            model: row.model,
            provider: row.provider,
            operation: row.operation,
            status: row.status,
            error_kind: row.error_kind,
            error_message: row.error_message,
            latency_ms: row.latency_ms,
            prompt_tokens: row.prompt_tokens,
            completion_tokens: row.completion_tokens,
            total_tokens: row.total_tokens,
            cost: row.cost,
            cancelled: row.cancelled,
            user_id: row.user_id,
            token_id: row.token_id,
            token_prefix: row.token_prefix,
            created_at: timestamp(row.created_at),
        }
    }
}

#[derive(Debug, Clone, Serialize)]
pub struct StatusView {
    pub version: String,
    pub database: String,
    pub public_url: String,
    pub oidc: Option<OidcStatus>,
    pub mcp_enabled: bool,
    pub management_enabled: bool,
    pub counts: StatusCounts,
}

#[derive(Debug, Clone, Serialize)]
pub struct OidcStatus {
    pub issuer: String,
    pub audience: String,
}

#[derive(Debug, Clone, Serialize)]
pub struct StatusCounts {
    pub users: i64,
    pub models: i64,
    pub active_tokens: i64,
}

// ----------------------------------------------------------------------
// Validation helpers
// ----------------------------------------------------------------------

fn require_text(value: &str, label: &str) -> Result<String, ManageError> {
    let trimmed = value.trim();
    if trimmed.is_empty() {
        return Err(ManageError::invalid(format!("{label} is required")));
    }
    if trimmed.len() > 200 {
        return Err(ManageError::invalid(format!("{label} is too long")));
    }
    Ok(trimmed.to_string())
}

fn validate_provider_kind(value: &str) -> Result<&str, ManageError> {
    let value = value.trim();
    PROVIDER_KINDS
        .iter()
        .copied()
        .find(|kind| *kind == value)
        .ok_or_else(|| ManageError::invalid("unknown provider kind"))
}

fn validate_base_url(value: &str) -> Result<String, ManageError> {
    let value = value.trim();
    let url = url::Url::parse(value)
        .map_err(|_| ManageError::invalid("base_url must be an absolute URL"))?;
    if !matches!(url.scheme(), "http" | "https") {
        return Err(ManageError::invalid("base_url must use http or https"));
    }
    if url.host_str().is_none() {
        return Err(ManageError::invalid("base_url must include a host"));
    }
    Ok(value.to_string())
}

/// Upper bound for a provider/deployment timeout: 24 hours. Long local
/// inference calls (multi-minute prefills, batched decisions, video
/// embeddings) need more than the old 10-minute cap.
const MAX_TIMEOUT_MS: i32 = 86_400_000;

fn validate_timeout(value: Option<i32>) -> Result<Option<i32>, ManageError> {
    match value {
        Some(value) if !(1..=MAX_TIMEOUT_MS).contains(&value) => Err(ManageError::invalid(
            "timeout_ms must be between 1 and 86400000",
        )),
        other => Ok(other),
    }
}

/// `0` disables the per-provider stream idle deadline; `None` inherits the
/// host default.
fn validate_stream_idle_timeout(value: Option<i32>) -> Result<Option<i32>, ManageError> {
    match value {
        Some(value) if !(0..=MAX_TIMEOUT_MS).contains(&value) => Err(ManageError::invalid(
            "stream_idle_timeout_ms must be between 0 and 86400000",
        )),
        other => Ok(other),
    }
}

fn validate_model_id(value: &str) -> Result<&str, ManageError> {
    let value = value.trim();
    if value.is_empty() {
        return Err(ManageError::invalid("model id is required"));
    }
    if value.len() > 200 || value.chars().any(char::is_control) {
        return Err(ManageError::invalid("model id is invalid"));
    }
    Ok(value)
}

fn capabilities_value(capabilities: Capabilities) -> Result<Value, ManageError> {
    serde_json::to_value(capabilities).map_err(|error| ManageError::internal(error.to_string()))
}

fn timestamp(value: OffsetDateTime) -> String {
    value
        .format(&time::format_description::well_known::Rfc3339)
        .unwrap_or_default()
}

pub fn parse_scopes(value: Option<Vec<String>>) -> Vec<String> {
    let mut scopes = value.unwrap_or_else(|| vec![SCOPE_READ.to_string(), SCOPE_WRITE.to_string()]);
    scopes.retain(|scope| scope == SCOPE_READ || scope == SCOPE_WRITE);
    if scopes.is_empty() {
        scopes.push(SCOPE_READ.to_string());
    }
    scopes.sort();
    scopes.dedup();
    scopes
}
