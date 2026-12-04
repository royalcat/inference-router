use std::collections::HashMap;

use inference_api::error::ApiError;
use inference_api::types::{Capabilities, ModelCard, Pricing};
use inference_router::catalog::{
    Catalog, Deployment, ProviderConfig, ProviderKind, RoutingPolicy, VirtualModel,
};
use serde_json::Value;
use sqlx::{PgPool, Row};
use uuid::Uuid;

use crate::crypto::MasterKey;

/// Load the provider/model graph from Postgres.
pub async fn load_catalog(pool: &PgPool, master_key: &MasterKey) -> Result<Catalog, ApiError> {
    let mut catalog = Catalog::new();

    let providers = sqlx::query(
        r#"
        select id, name, kind, base_url, api_key_ciphertext, headers, timeout_ms
        from providers
        where enabled
        order by name
        "#,
    )
    .fetch_all(pool)
    .await
    .map_err(|error| ApiError::internal(format!("provider query failed: {error}")))?;

    for row in providers {
        let id: Uuid = row
            .try_get("id")
            .map_err(|error| ApiError::internal(format!("provider row: {error}")))?;
        let kind: String = row
            .try_get("kind")
            .map_err(|error| ApiError::internal(format!("provider row: {error}")))?;
        let kind = match kind.as_str() {
            "openai" => ProviderKind::OpenAi,
            "anthropic" => ProviderKind::Anthropic,
            "systemone" => ProviderKind::SystemOne,
            other => {
                return Err(ApiError::internal(format!(
                    "provider {id} has unknown kind {other}"
                )));
            }
        };
        let ciphertext: Option<Vec<u8>> = row
            .try_get("api_key_ciphertext")
            .map_err(|error| ApiError::internal(format!("provider row: {error}")))?;
        let api_key = match ciphertext {
            Some(ciphertext) => {
                let plaintext = master_key.decrypt(&ciphertext).map_err(|error| {
                    ApiError::internal(format!("could not decrypt provider {id}: {error}"))
                })?;
                String::from_utf8(plaintext).map_err(|error| {
                    ApiError::internal(format!("provider key is not UTF-8: {error}"))
                })?
            }
            None => String::new(),
        };
        let headers: HashMap<String, String> = row
            .try_get::<Value, _>("headers")
            .ok()
            .and_then(|value| serde_json::from_value(value).ok())
            .unwrap_or_default();
        let timeout_ms: Option<i32> = row
            .try_get("timeout_ms")
            .map_err(|error| ApiError::internal(format!("provider row: {error}")))?;
        let config = ProviderConfig {
            id: id.to_string(),
            name: row
                .try_get("name")
                .map_err(|error| ApiError::internal(format!("provider row: {error}")))?,
            kind,
            base_url: row
                .try_get("base_url")
                .map_err(|error| ApiError::internal(format!("provider row: {error}")))?,
            api_key,
            headers,
            timeout_ms: timeout_ms.map(|value| value.max(0) as u64),
        };
        catalog.add_provider(config);
    }

    let models = sqlx::query(
        r#"
        select id, name, description, context_length, max_completion_tokens,
               pricing, capabilities, supported_parameters, policy
        from virtual_models
        where enabled
        order by id
        "#,
    )
    .fetch_all(pool)
    .await
    .map_err(|error| ApiError::internal(format!("model query failed: {error}")))?;

    for row in models {
        let id: String = row
            .try_get("id")
            .map_err(|error| ApiError::internal(format!("model row: {error}")))?;
        let deployments = sqlx::query(
            r#"
            select id, provider_id, upstream_model, weight, priority,
                   capabilities, pricing, timeout_ms, enabled
            from deployments
            where model_id = $1 and enabled
            order by priority asc, weight desc
            "#,
        )
        .bind(&id)
        .fetch_all(pool)
        .await
        .map_err(|error| ApiError::internal(format!("deployment query failed: {error}")))?;

        let mut model_deployments = Vec::with_capacity(deployments.len());
        for deployment in deployments {
            let capabilities: Capabilities = deployment
                .try_get::<Value, _>("capabilities")
                .ok()
                .and_then(|value| serde_json::from_value(value).ok())
                .unwrap_or_default();
            let pricing: Option<Pricing> = deployment
                .try_get::<Option<Value>, _>("pricing")
                .ok()
                .flatten()
                .and_then(|value| serde_json::from_value(value).ok());
            let timeout_ms: Option<i32> = deployment
                .try_get("timeout_ms")
                .map_err(|error| ApiError::internal(format!("deployment row: {error}")))?;
            model_deployments.push(Deployment {
                id: deployment
                    .try_get::<Uuid, _>("id")
                    .map_err(|error| ApiError::internal(format!("deployment row: {error}")))?
                    .to_string(),
                provider_id: deployment
                    .try_get::<Uuid, _>("provider_id")
                    .map_err(|error| ApiError::internal(format!("deployment row: {error}")))?
                    .to_string(),
                upstream_model: deployment
                    .try_get("upstream_model")
                    .map_err(|error| ApiError::internal(format!("deployment row: {error}")))?,
                weight: deployment
                    .try_get::<i32, _>("weight")
                    .map_err(|error| ApiError::internal(format!("deployment row: {error}")))?
                    .max(0) as u32,
                priority: deployment
                    .try_get::<i32, _>("priority")
                    .map_err(|error| ApiError::internal(format!("deployment row: {error}")))?
                    .max(0) as u32,
                enabled: deployment
                    .try_get("enabled")
                    .map_err(|error| ApiError::internal(format!("deployment row: {error}")))?,
                capabilities,
                pricing,
                timeout_ms: timeout_ms.map(|value| value.max(0) as u64),
            });
        }

        let capabilities: Capabilities = row
            .try_get::<Value, _>("capabilities")
            .ok()
            .and_then(|value| serde_json::from_value(value).ok())
            .unwrap_or_default();
        let pricing: Option<Pricing> = row
            .try_get::<Option<Value>, _>("pricing")
            .ok()
            .flatten()
            .and_then(|value| serde_json::from_value(value).ok());
        let policy: RoutingPolicy = row
            .try_get::<Value, _>("policy")
            .ok()
            .and_then(|value| serde_json::from_value(value).ok())
            .unwrap_or_default();
        let supported_parameters: Vec<String> = row
            .try_get("supported_parameters")
            .map_err(|error| ApiError::internal(format!("model row: {error}")))?;
        let mut card = ModelCard::new(id.clone());
        card.name = row.try_get("name").unwrap_or_else(|_| id.clone());
        card.description = row.try_get("description").ok().flatten();
        card.context_length = row
            .try_get::<Option<i32>, _>("context_length")
            .ok()
            .flatten()
            .map(|value| value.max(0) as u32);
        card.max_completion_tokens = row
            .try_get::<Option<i32>, _>("max_completion_tokens")
            .ok()
            .flatten()
            .map(|value| value.max(0) as u32);
        card.pricing = pricing;
        card.capabilities = capabilities;
        card.supported_parameters = supported_parameters;
        catalog.add_model(VirtualModel {
            id,
            card,
            deployments: model_deployments,
            policy,
        });
    }

    Ok(catalog)
}
