use std::collections::HashMap;

use serde::{Deserialize, Serialize};

use inference_api::types::{Capabilities, ModelCard, Pricing};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum ProviderKind {
    #[serde(rename = "openai", alias = "open_ai", alias = "openai_compatible")]
    OpenAi,
    #[serde(rename = "anthropic")]
    Anthropic,
    #[serde(rename = "systemone")]
    SystemOne,
    #[serde(rename = "ollama")]
    Ollama,
}

/// Connection settings for one upstream provider.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ProviderConfig {
    pub id: String,
    pub name: String,
    pub kind: ProviderKind,
    pub base_url: String,
    #[serde(default)]
    pub api_key: String,
    #[serde(default)]
    pub headers: HashMap<String, String>,
    #[serde(default)]
    pub timeout_ms: Option<u64>,
    /// Abort a streaming response when no chunk arrives for this long.
    ///
    /// `None` disables the idle deadline. The value is already resolved by the
    /// host: a provider record without an explicit setting inherits the host
    /// default.
    #[serde(default)]
    pub stream_idle_timeout_ms: Option<u64>,
    /// Fetch remote media and send it upstream as base64.
    #[serde(default)]
    pub inline_media: bool,
}

impl ProviderConfig {
    pub fn new(id: impl Into<String>, kind: ProviderKind, base_url: impl Into<String>) -> Self {
        let id = id.into();
        Self {
            name: id.clone(),
            id,
            kind,
            base_url: base_url.into(),
            api_key: String::new(),
            headers: HashMap::new(),
            timeout_ms: None,
            stream_idle_timeout_ms: None,
            inline_media: false,
        }
    }

    pub fn with_inline_media(mut self, inline_media: bool) -> Self {
        self.inline_media = inline_media;
        self
    }

    pub fn with_stream_idle_timeout_ms(mut self, timeout_ms: u64) -> Self {
        self.stream_idle_timeout_ms = Some(timeout_ms);
        self
    }

    pub fn with_api_key(mut self, api_key: impl Into<String>) -> Self {
        self.api_key = api_key.into();
        self
    }

    pub fn with_header(mut self, name: impl Into<String>, value: impl Into<String>) -> Self {
        self.headers.insert(name.into(), value.into());
        self
    }
}

/// One upstream deployment of a public model.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Deployment {
    pub id: String,
    pub provider_id: String,
    pub upstream_model: String,
    #[serde(default = "default_weight")]
    pub weight: u32,
    #[serde(default)]
    pub priority: u32,
    #[serde(default = "default_enabled")]
    pub enabled: bool,
    #[serde(default)]
    pub capabilities: Capabilities,
    #[serde(default)]
    pub pricing: Option<Pricing>,
    #[serde(default)]
    pub timeout_ms: Option<u64>,
}

fn default_weight() -> u32 {
    1
}

fn default_enabled() -> bool {
    true
}

impl Deployment {
    pub fn new(
        id: impl Into<String>,
        provider_id: impl Into<String>,
        upstream_model: impl Into<String>,
    ) -> Self {
        let id = id.into();
        Self {
            id,
            provider_id: provider_id.into(),
            upstream_model: upstream_model.into(),
            weight: 1,
            priority: 0,
            enabled: true,
            capabilities: Capabilities::chat_only(),
            pricing: None,
            timeout_ms: None,
        }
    }

    pub fn with_capabilities(mut self, capabilities: Capabilities) -> Self {
        self.capabilities = capabilities;
        self
    }

    pub fn with_priority(mut self, priority: u32) -> Self {
        self.priority = priority;
        self
    }

    pub fn with_weight(mut self, weight: u32) -> Self {
        self.weight = weight;
        self
    }

    pub fn with_pricing(mut self, pricing: Pricing) -> Self {
        self.pricing = Some(pricing);
        self
    }
}

#[derive(Debug, Clone, Copy, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PolicyKind {
    #[default]
    Priority,
    Weighted,
    RoundRobin,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RoutingPolicy {
    #[serde(default)]
    pub kind: PolicyKind,
    #[serde(default = "default_max_attempts")]
    pub max_attempts: u32,
    /// Retry on any error the provider marked retryable. Non-retryable errors
    /// still fall through to the next deployment.
    #[serde(default = "default_true")]
    pub fallback_on_error: bool,
}

fn default_max_attempts() -> u32 {
    2
}

fn default_true() -> bool {
    true
}

impl Default for RoutingPolicy {
    fn default() -> Self {
        Self {
            kind: PolicyKind::Priority,
            max_attempts: 2,
            fallback_on_error: true,
        }
    }
}

/// A public model and its deployments.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct VirtualModel {
    pub id: String,
    #[serde(default)]
    pub card: ModelCard,
    pub deployments: Vec<Deployment>,
    #[serde(default)]
    pub policy: RoutingPolicy,
}

impl VirtualModel {
    pub fn new(id: impl Into<String>, deployments: Vec<Deployment>) -> Self {
        let id = id.into();
        let capabilities =
            deployments
                .iter()
                .fold(Capabilities::new(), |mut capabilities, deployment| {
                    capabilities.chat |= deployment.capabilities.chat;
                    capabilities.embeddings |= deployment.capabilities.embeddings;
                    capabilities.decisions |= deployment.capabilities.decisions;
                    capabilities.streaming |= deployment.capabilities.streaming;
                    capabilities.tools |= deployment.capabilities.tools;
                    capabilities.vision |= deployment.capabilities.vision;
                    capabilities.video |= deployment.capabilities.video;
                    capabilities.audio |= deployment.capabilities.audio;
                    capabilities.json_mode |= deployment.capabilities.json_mode;
                    capabilities.reasoning |= deployment.capabilities.reasoning;
                    capabilities
                });
        let card = ModelCard {
            id: id.clone(),
            name: id.clone(),
            capabilities,
            ..ModelCard::default()
        };
        Self {
            id,
            card,
            deployments,
            policy: RoutingPolicy::default(),
        }
    }

    pub fn with_card(mut self, card: ModelCard) -> Self {
        self.card = card;
        self.card.id = self.id.clone();
        self
    }

    pub fn with_policy(mut self, policy: RoutingPolicy) -> Self {
        self.policy = policy;
        self
    }
}

/// Immutable provider and model registry.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct Catalog {
    #[serde(default)]
    pub providers: HashMap<String, ProviderConfig>,
    #[serde(default)]
    pub models: HashMap<String, VirtualModel>,
}

impl Catalog {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn add_provider(&mut self, provider: ProviderConfig) -> &mut Self {
        self.providers.insert(provider.id.clone(), provider);
        self
    }

    pub fn add_model(&mut self, model: VirtualModel) -> &mut Self {
        self.models.insert(model.id.clone(), model);
        self
    }

    pub fn provider(&self, id: &str) -> Option<&ProviderConfig> {
        self.providers.get(id)
    }

    pub fn model(&self, id: &str) -> Option<&VirtualModel> {
        self.models.get(id)
    }

    pub fn cards(&self) -> Vec<ModelCard> {
        let mut cards: Vec<ModelCard> = self
            .models
            .values()
            .map(|model| model.card.clone())
            .collect();
        cards.sort_by(|left, right| left.id.cmp(&right.id));
        cards
    }

    pub fn resolve(&self, id: &str) -> Option<ResolvedModel> {
        let model = self.models.get(id)?.clone();
        Some(ResolvedModel {
            deployments: model.deployments.clone(),
            model,
        })
    }

    /// Configuration mistakes that should fail startup rather than produce a
    /// mysterious 502 later.
    pub fn validate(&self) -> Result<(), String> {
        for (id, model) in &self.models {
            if model.deployments.is_empty() {
                return Err(format!("model {id} has no deployments"));
            }
            for deployment in &model.deployments {
                if !self.providers.contains_key(&deployment.provider_id) {
                    return Err(format!(
                        "model {id} deployment {} references unknown provider {}",
                        deployment.id, deployment.provider_id
                    ));
                }
                if deployment.upstream_model.is_empty() {
                    return Err(format!(
                        "model {id} deployment {} has an empty upstream model",
                        deployment.id
                    ));
                }
            }
        }
        Ok(())
    }
}

#[derive(Debug, Clone)]
pub struct ResolvedModel {
    pub model: VirtualModel,
    pub deployments: Vec<Deployment>,
}

impl ResolvedModel {
    /// Deployments that can serve the required capabilities, in policy order.
    pub fn candidates(&self, required: &Capabilities) -> Vec<Deployment> {
        let mut deployments: Vec<Deployment> = self
            .deployments
            .iter()
            .filter(|deployment| deployment.enabled)
            .filter(|deployment| deployment.capabilities.contains(required))
            .cloned()
            .collect();
        match self.model.policy.kind {
            PolicyKind::Priority => deployments.sort_by_key(|deployment| deployment.priority),
            PolicyKind::Weighted => deployments.sort_by(|left, right| {
                right
                    .weight
                    .cmp(&left.weight)
                    .then_with(|| left.priority.cmp(&right.priority))
            }),
            PolicyKind::RoundRobin => deployments.sort_by_key(|deployment| deployment.priority),
        }
        deployments
    }
}
