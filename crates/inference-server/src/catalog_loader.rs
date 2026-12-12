use std::collections::HashMap;
use std::sync::Arc;

use inference_api::error::ApiError;
use inference_api::types::{Capabilities, ModelCard, Pricing};
use inference_router::catalog::{
    Catalog, Deployment, ProviderConfig, ProviderKind, RoutingPolicy, VirtualModel,
};
use serde_json::Value;

use crate::crypto::MasterKey;
use crate::store::Store;

/// Load the provider/model graph from the selected database.
///
/// `default_stream_idle_ms` is the host-wide stream idle deadline used by
/// providers that do not set their own. `None` disables the default.
pub async fn load_catalog(
    store: &Arc<dyn Store>,
    master_key: &MasterKey,
    default_stream_idle_ms: Option<u64>,
) -> Result<Catalog, ApiError> {
    let mut catalog = Catalog::new();

    for provider in store
        .list_providers()
        .await
        .map_err(|error| ApiError::internal(format!("provider query failed: {error}")))?
    {
        let kind = match provider.kind.as_str() {
            "openai" => ProviderKind::OpenAi,
            "anthropic" => ProviderKind::Anthropic,
            "systemone" => ProviderKind::SystemOne,
            "ollama" => ProviderKind::Ollama,
            other => {
                return Err(ApiError::internal(format!(
                    "provider {} has unknown kind {other}",
                    provider.id
                )));
            }
        };
        let api_key = match provider.api_key_ciphertext {
            Some(ciphertext) => {
                let plaintext = master_key.decrypt(&ciphertext).map_err(|error| {
                    ApiError::internal(format!(
                        "could not decrypt provider {}: {error}",
                        provider.id
                    ))
                })?;
                String::from_utf8(plaintext).map_err(|error| {
                    ApiError::internal(format!("provider key is not UTF-8: {error}"))
                })?
            }
            None => String::new(),
        };
        let headers: HashMap<String, String> =
            serde_json::from_value(provider.headers).unwrap_or_default();
        // NULL inherits the host default; 0 disables the deadline for this
        // provider; a positive value is milliseconds.
        let stream_idle_timeout_ms = match provider.stream_idle_timeout_ms {
            Some(value) if value <= 0 => None,
            Some(value) => Some(value as u64),
            None => default_stream_idle_ms,
        };
        catalog.add_provider(ProviderConfig {
            id: provider.id.to_string(),
            name: provider.name,
            kind,
            base_url: provider.base_url,
            api_key,
            headers,
            timeout_ms: provider.timeout_ms.map(|value| value.max(0) as u64),
            stream_idle_timeout_ms,
            inline_media: provider.inline_media,
        });
    }

    let deployments = store
        .list_deployments()
        .await
        .map_err(|error| ApiError::internal(format!("deployment query failed: {error}")))?;
    let mut by_model: HashMap<String, Vec<Deployment>> = HashMap::new();
    for deployment in deployments {
        if !deployment.enabled {
            continue;
        }
        by_model
            .entry(deployment.model_id.clone())
            .or_default()
            .push(Deployment {
                id: deployment.id.to_string(),
                provider_id: deployment.provider_id.to_string(),
                upstream_model: deployment.upstream_model,
                weight: deployment.weight.max(0) as u32,
                priority: deployment.priority.max(0) as u32,
                enabled: deployment.enabled,
                capabilities: serde_json::from_value(deployment.capabilities).unwrap_or_default(),
                pricing: deployment
                    .pricing
                    .and_then(|value| serde_json::from_value::<Pricing>(value).ok()),
                timeout_ms: deployment.timeout_ms.map(|value| value.max(0) as u64),
            });
    }

    for model in store
        .list_models()
        .await
        .map_err(|error| ApiError::internal(format!("model query failed: {error}")))?
    {
        if !model.enabled {
            continue;
        }
        let model_deployments = by_model.remove(&model.id).unwrap_or_default();
        let capabilities: Capabilities =
            serde_json::from_value(model.capabilities).unwrap_or_default();
        let pricing: Option<Pricing> = model
            .pricing
            .and_then(|value| serde_json::from_value(value).ok());
        let policy: RoutingPolicy = serde_json::from_value(model.policy).unwrap_or_default();
        let mut card = ModelCard::new(model.id.clone());
        card.name = model.name;
        card.description = model.description;
        card.context_length = model.context_length.map(|value| value.max(0) as u32);
        card.max_completion_tokens = model.max_completion_tokens.map(|value| value.max(0) as u32);
        card.pricing = pricing;
        card.capabilities = capabilities;
        card.supported_parameters = model.supported_parameters;
        catalog.add_model(VirtualModel {
            id: model.id,
            card,
            deployments: model_deployments,
            policy,
        });
    }

    Ok(catalog)
}

/// Helper for provider/model forms.
pub fn value_or_null(value: Option<Value>) -> Value {
    value.unwrap_or(Value::Null)
}
