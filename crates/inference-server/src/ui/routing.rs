//! Admin routing: upstream providers, virtual models and deployments.

use serde::Deserialize;
use topcoat::Result;
use topcoat::context::{Cx, context, try_context};
use topcoat::router::content::Form;
use topcoat::router::error::{not_found, rewrite, see_other};
use topcoat::router::{Body, Method, page, query_params, route};
use topcoat::view::{View, attributes, component, view};
use uuid::Uuid;

use inference_api::types::Capabilities;
use inference_router::catalog::{PolicyKind, RoutingPolicy};

use crate::manage::service::{
    Actor, CreateDeployment, CreateModel, CreateProvider, UpdateDeployment, UpdateModel,
    UpdateProvider,
};
use crate::sessions::{oops, require_admin};
use crate::ui::components::{
    BadgeTone, ButtonSize, ButtonVariant, badge, button, button_variants, card, card_content,
    card_description, card_header, card_title, modal, page_header, stat_card, table, table_body,
    table_cell, table_head, table_header, table_row,
};
use crate::ui::icons::feather;
use crate::ui::{WebApp, internal, manage_error, millis, page_error, relative, thousands};

#[derive(Debug, Deserialize)]
pub struct ProviderForm {
    name: String,
    kind: String,
    base_url: String,
    #[serde(default)]
    api_key: Option<String>,
    #[serde(default)]
    timeout_ms: Option<i64>,
    #[serde(default)]
    stream_idle_timeout_ms: Option<i64>,
    #[serde(default)]
    inline_media: Option<String>,
}

#[derive(Debug, Deserialize)]
pub struct StreamIdleForm {
    id: Uuid,
    #[serde(default)]
    stream_idle_timeout_ms: String,
}

#[derive(Debug, Deserialize)]
pub struct ProviderToggleForm {
    id: Uuid,
    enabled: String,
}

#[derive(Debug, Deserialize)]
pub struct InlineMediaForm {
    id: Uuid,
    inline_media: String,
}

/// A create-form error carried back to the routing page.
struct RoutingFormError {
    modal: &'static str,
    message: String,
}

/// Re-render the routing page as a GET after a failed create.
fn show_routing(error: RoutingFormError) -> Result<()> {
    Err(rewrite("/routing", Body::empty())
        .method(Method::GET)
        .with(error)
        .into())
}

/// Resolve the error banner and auto-open flag for one modal.
fn modal_state(error: &Option<(String, String)>, modal: &str) -> (bool, String) {
    match error {
        Some((target, message)) if target == modal => (true, message.clone()),
        _ => (false, String::new()),
    }
}

#[derive(Debug, Deserialize)]
pub struct ModelForm {
    id: String,
    name: String,
    #[serde(default)]
    context_length: Option<u32>,
    #[serde(default)]
    chat: Option<String>,
    #[serde(default)]
    embeddings: Option<String>,
    #[serde(default)]
    decisions: Option<String>,
    #[serde(default)]
    streaming: Option<String>,
    #[serde(default)]
    tools: Option<String>,
    #[serde(default)]
    vision: Option<String>,
    #[serde(default)]
    video: Option<String>,
    #[serde(default)]
    audio: Option<String>,
    #[serde(default)]
    json_mode: Option<String>,
    #[serde(default)]
    reasoning: Option<String>,
}

#[derive(Debug, Deserialize)]
pub struct DeploymentForm {
    model_id: String,
    provider_id: Uuid,
    upstream_model: String,
    #[serde(default)]
    priority: Option<u32>,
    #[serde(default)]
    weight: Option<u32>,
    #[serde(default)]
    chat: Option<String>,
    #[serde(default)]
    embeddings: Option<String>,
    #[serde(default)]
    decisions: Option<String>,
    #[serde(default)]
    streaming: Option<String>,
    #[serde(default)]
    tools: Option<String>,
    #[serde(default)]
    vision: Option<String>,
    #[serde(default)]
    video: Option<String>,
    #[serde(default)]
    audio: Option<String>,
    #[serde(default)]
    json_mode: Option<String>,
    #[serde(default)]
    reasoning: Option<String>,
}

#[query_params(error = not_found)]
pub struct ModelEditQuery {
    pub model: String,
}

#[query_params(error = not_found)]
pub struct DeploymentEditQuery {
    pub id: Uuid,
}

#[derive(Debug, Deserialize)]
pub struct ModelEditForm {
    model_id: String,
    name: String,
    #[serde(default)]
    context_length: Option<i32>,
    #[serde(default)]
    max_completion_tokens: Option<i32>,
    #[serde(default)]
    chat: Option<String>,
    #[serde(default)]
    embeddings: Option<String>,
    #[serde(default)]
    decisions: Option<String>,
    #[serde(default)]
    streaming: Option<String>,
    #[serde(default)]
    tools: Option<String>,
    #[serde(default)]
    vision: Option<String>,
    #[serde(default)]
    video: Option<String>,
    #[serde(default)]
    audio: Option<String>,
    #[serde(default)]
    json_mode: Option<String>,
    #[serde(default)]
    reasoning: Option<String>,
    enabled: String,
    policy_kind: String,
    #[serde(default)]
    max_attempts: Option<u32>,
    #[serde(default)]
    fallback_on_error: Option<String>,
}

#[derive(Debug, Deserialize)]
pub struct DeploymentEditForm {
    id: Uuid,
    provider_id: Uuid,
    upstream_model: String,
    #[serde(default)]
    priority: Option<i32>,
    #[serde(default)]
    weight: Option<i32>,
    #[serde(default)]
    timeout_ms: Option<i32>,
    #[serde(default)]
    chat: Option<String>,
    #[serde(default)]
    embeddings: Option<String>,
    #[serde(default)]
    decisions: Option<String>,
    #[serde(default)]
    streaming: Option<String>,
    #[serde(default)]
    tools: Option<String>,
    #[serde(default)]
    vision: Option<String>,
    #[serde(default)]
    video: Option<String>,
    #[serde(default)]
    audio: Option<String>,
    #[serde(default)]
    json_mode: Option<String>,
    #[serde(default)]
    reasoning: Option<String>,
    enabled: String,
}

#[derive(Debug, Deserialize)]
pub struct ModelToggleForm {
    model_id: String,
    enabled: String,
}

#[derive(Debug, Deserialize)]
pub struct ModelDeleteForm {
    model_id: String,
}

#[derive(Debug, Deserialize)]
pub struct DeploymentToggleForm {
    id: Uuid,
    enabled: String,
}

#[derive(Debug, Deserialize)]
pub struct DeploymentDeleteForm {
    id: Uuid,
}

/// Capability checkboxes shared by the create and edit forms.
#[component]
async fn capability_fields(
    cx: &Cx,
    #[into] title: String,
    #[default] capabilities: Capabilities,
) -> Result<impl View> {
    Ok(view! {
        <div class="sm:col-span-2">
            <p class="label">(title)</p>
            <div class="grid gap-2 sm:grid-cols-3">
                <label class="flex items-center gap-2 text-sm"><input class="checkbox" type="checkbox" name="chat" checked=(capabilities.chat)> "chat"</label>
                <label class="flex items-center gap-2 text-sm"><input class="checkbox" type="checkbox" name="streaming" checked=(capabilities.streaming)> "streaming"</label>
                <label class="flex items-center gap-2 text-sm"><input class="checkbox" type="checkbox" name="embeddings" checked=(capabilities.embeddings)> "embeddings"</label>
                <label class="flex items-center gap-2 text-sm"><input class="checkbox" type="checkbox" name="decisions" checked=(capabilities.decisions)> "decisions"</label>
                <label class="flex items-center gap-2 text-sm"><input class="checkbox" type="checkbox" name="tools" checked=(capabilities.tools)> "tools"</label>
                <label class="flex items-center gap-2 text-sm"><input class="checkbox" type="checkbox" name="vision" checked=(capabilities.vision)> "vision"</label>
                <label class="flex items-center gap-2 text-sm"><input class="checkbox" type="checkbox" name="video" checked=(capabilities.video)> "video"</label>
                <label class="flex items-center gap-2 text-sm"><input class="checkbox" type="checkbox" name="audio" checked=(capabilities.audio)> "audio"</label>
                <label class="flex items-center gap-2 text-sm"><input class="checkbox" type="checkbox" name="json_mode" checked=(capabilities.json_mode)> "JSON mode"</label>
                <label class="flex items-center gap-2 text-sm"><input class="checkbox" type="checkbox" name="reasoning" checked=(capabilities.reasoning)> "reasoning"</label>
            </div>
        </div>
    })
}

struct ProviderRow {
    id: Uuid,
    name: String,
    kind: String,
    base_url: String,
    enabled: bool,
    inline_media: bool,
    has_key: bool,
    created_at: time::OffsetDateTime,
    stream_idle_label: String,
    stream_idle_value: String,
    next_state: &'static str,
    next_inline_media: &'static str,
}

/// Human label for the resolved per-provider stream idle deadline.
fn stream_idle_label(value: Option<i32>, default_ms: Option<u64>) -> String {
    match value {
        None => match default_ms {
            Some(ms) => format!("default ({})", millis(ms as i64)),
            None => "default (off)".to_string(),
        },
        Some(0) => "off".to_string(),
        Some(ms) => millis(ms as i64),
    }
}

fn provider_tone(kind: &str) -> BadgeTone {
    match kind {
        "openai" => BadgeTone::Info,
        "anthropic" => BadgeTone::Warning,
        "ollama" => BadgeTone::Success,
        "systemone" => BadgeTone::Neutral,
        _ => BadgeTone::Outline,
    }
}

fn provider_label(kind: &str) -> &str {
    match kind {
        "openai" => "OpenAI",
        "anthropic" => "Anthropic",
        "ollama" => "Ollama",
        "systemone" => "SystemOne",
        other => other,
    }
}

struct ModelRow {
    id: String,
    name: String,
    context_length: Option<i32>,
    labels: Vec<&'static str>,
    enabled: bool,
    deployments: i64,
}

struct DeploymentRow {
    id: Uuid,
    model_id: String,
    provider: String,
    upstream_model: String,
    priority: i32,
    weight: i32,
    enabled: bool,
}

#[page]
async fn page(cx: &Cx) -> Result<impl View> {
    let app = context::<WebApp>(cx);
    require_admin(cx, &app.store).await?;
    let error = try_context::<RoutingFormError>(cx)
        .map(|error| (error.modal.to_string(), error.message.clone()));
    let (provider_auto_open, provider_error) = modal_state(&error, "add-provider");
    let (model_auto_open, model_error) = modal_state(&error, "add-model");
    let (deployment_auto_open, deployment_error) = modal_state(&error, "add-deployment");

    let default_stream_idle_ms = app
        .config
        .limits()
        .stream_idle_timeout
        .and_then(|duration| u64::try_from(duration.as_millis()).ok());
    let provider_records = app.store.list_providers().await.map_err(oops)?;
    let mut provider_names = std::collections::HashMap::new();
    let mut providers = Vec::with_capacity(provider_records.len());
    for provider in provider_records {
        provider_names.insert(provider.id, provider.name.clone());
        providers.push(ProviderRow {
            id: provider.id,
            name: provider.name,
            kind: provider.kind,
            base_url: provider.base_url,
            enabled: provider.enabled,
            inline_media: provider.inline_media,
            has_key: provider.api_key_ciphertext.is_some(),
            created_at: provider.created_at,
            stream_idle_label: stream_idle_label(
                provider.stream_idle_timeout_ms,
                default_stream_idle_ms,
            ),
            stream_idle_value: provider
                .stream_idle_timeout_ms
                .map(|value| value.to_string())
                .unwrap_or_default(),
            next_state: if provider.enabled { "false" } else { "true" },
            next_inline_media: if provider.inline_media {
                "false"
            } else {
                "true"
            },
        });
    }
    let enabled_providers = providers.iter().filter(|provider| provider.enabled).count();
    let with_key = providers.iter().filter(|provider| provider.has_key).count();

    let deployment_records = app.store.list_deployments().await.map_err(oops)?;
    let mut deployment_counts: std::collections::HashMap<String, i64> =
        std::collections::HashMap::new();
    let mut deployments = Vec::with_capacity(deployment_records.len());
    for deployment in deployment_records {
        *deployment_counts
            .entry(deployment.model_id.clone())
            .or_insert(0) += 1;
        deployments.push(DeploymentRow {
            id: deployment.id,
            model_id: deployment.model_id.clone(),
            provider: provider_names
                .get(&deployment.provider_id)
                .cloned()
                .unwrap_or_else(|| "-".to_string()),
            upstream_model: deployment.upstream_model,
            priority: deployment.priority,
            weight: deployment.weight,
            enabled: deployment.enabled,
        });
    }
    let enabled_deployments = deployments
        .iter()
        .filter(|deployment| deployment.enabled)
        .count();

    let model_records = app.store.list_models().await.map_err(oops)?;
    let mut models = Vec::with_capacity(model_records.len());
    for model in model_records {
        let capabilities: Capabilities =
            serde_json::from_value(model.capabilities).unwrap_or_default();
        models.push(ModelRow {
            labels: capability_names(&capabilities),
            id: model.id.clone(),
            name: model.name,
            context_length: model.context_length,
            enabled: model.enabled,
            deployments: *deployment_counts.get(&model.id).unwrap_or(&0),
        });
    }
    let enabled_models = models.iter().filter(|model| model.enabled).count();

    let mut provider_choices: Vec<(Uuid, String)> = providers
        .iter()
        .filter(|provider| provider.enabled)
        .map(|provider| (provider.id, provider.name.clone()))
        .collect();
    provider_choices.sort_by(|left, right| left.1.cmp(&right.1));

    let model_choices = models
        .iter()
        .map(|model| (model.id.clone(), model.name.clone()))
        .collect::<Vec<_>>();

    Ok(view! {
        page_header(
            title: "Routing",
            description: "Public models, their deployments and the upstream providers that serve them."
        )

        <div class="grid grid-cols-2 gap-4 xl:grid-cols-4">
            stat_card(
                label: "Providers",
                value: providers.len().to_string(),
                icon: Some(feather::SERVER),
                hint: format!("{} enabled", enabled_providers)
            )
            stat_card(
                label: "Virtual models",
                value: models.len().to_string(),
                icon: Some(feather::BOX),
                hint: format!("{} enabled", enabled_models)
            )
            stat_card(
                label: "Deployments",
                value: deployments.len().to_string(),
                icon: Some(feather::LAYERS),
                hint: format!("{} enabled", enabled_deployments)
            )
            stat_card(
                label: "API keys",
                value: with_key.to_string(),
                icon: Some(feather::KEY),
                hint: "Encrypted at rest"
            )
        </div>

        <div class="mt-4">
            card(
                card_header(
                    <div class="flex flex-col gap-3 sm:flex-row sm:items-start sm:justify-between">
                        <div class="flex flex-col gap-1.5">
                            card_title("Providers")
                            card_description("Upstream inference services. API keys are encrypted at rest.")
                        </div>
                        button(
                            variant: ButtonVariant::Outline,
                            size: ButtonSize::Sm,
                            attrs: attributes! { type="button" data-open="add-provider" },
                            "Add provider"
                        )
                    </div>
                )
                if providers.is_empty() {
                    card_content(
                        <p class="py-6 text-center text-sm text-muted-foreground">
                            "No providers yet. Add one from the button above."
                        </p>
                    )
                } else {
                    table(
                        table_header(
                            table_row(
                                table_head("Provider")
                                table_head("API root")
                                table_head("Key")
                                table_head("Media")
                                table_head("Stream idle")
                                table_head("Created")
                                table_head("Status")
                                table_head(attrs: attributes! { class="text-right" }, "")
                            )
                        )
                        table_body(
                            for provider in providers {
                                table_row(
                                    table_cell(
                                        <div class="flex flex-col gap-1">
                                            <span class="font-medium">(provider.name.clone())</span>
                                            badge(tone: provider_tone(&provider.kind), (provider_label(&provider.kind)))
                                        </div>
                                    )
                                    table_cell(
                                        <span
                                            class="block max-w-[20rem] truncate font-mono text-xs text-muted-foreground"
                                            title=(provider.base_url.clone())
                                        >
                                            (provider.base_url.clone())
                                        </span>
                                    )
                                    table_cell(
                                        if provider.has_key {
                                            badge(tone: BadgeTone::Outline, "set")
                                        } else {
                                            badge(tone: BadgeTone::Neutral, "none")
                                        }
                                    )
                                    table_cell(
                                        <div class="flex items-center gap-2">
                                            if provider.inline_media {
                                                badge(tone: BadgeTone::Info, "base64")
                                            } else {
                                                badge(tone: BadgeTone::Neutral, "pass-through")
                                            }
                                            <form method="post" action="/routing/providers/inline-media">
                                                <input type="hidden" name="id" value=(provider.id.to_string())>
                                                <input type="hidden" name="inline_media" value=(provider.next_inline_media)>
                                                button(
                                                    variant: ButtonVariant::Ghost,
                                                    size: ButtonSize::Sm,
                                                    attrs: attributes! { type="submit" },
                                                    if provider.inline_media { "Disable" } else { "Enable" }
                                                )
                                            </form>
                                        </div>
                                    )
                                    table_cell(
                                        <div class="flex flex-col gap-1">
                                            <span class="text-xs text-muted-foreground">
                                                (provider.stream_idle_label.clone())
                                            </span>
                                            <form
                                                class="flex items-center gap-1"
                                                method="post"
                                                action="/routing/providers/stream-idle-timeout"
                                            >
                                                <input type="hidden" name="id" value=(provider.id.to_string())>
                                                <input
                                                    class="input w-24"
                                                    name="stream_idle_timeout_ms"
                                                    type="number"
                                                    min="0"
                                                    max="86400000"
                                                    placeholder="default"
                                                    value=(provider.stream_idle_value.clone())
                                                >
                                                button(
                                                    variant: ButtonVariant::Ghost,
                                                    size: ButtonSize::Sm,
                                                    attrs: attributes! { type="submit" },
                                                    "Save"
                                                )
                                            </form>
                                        </div>
                                    )
                                    table_cell(attrs: attributes! { class="text-muted-foreground" }, (relative(provider.created_at)))
                                    table_cell(
                                        if provider.enabled {
                                            badge(tone: BadgeTone::Success, "enabled")
                                        } else {
                                            badge(tone: BadgeTone::Neutral, "disabled")
                                        }
                                    )
                                    table_cell(
                                        attrs: attributes! { class="text-right" },
                                        <form method="post" action="/routing/providers/toggle">
                                            <input type="hidden" name="id" value=(provider.id.to_string())>
                                            <input type="hidden" name="enabled" value=(provider.next_state)>
                                            if provider.enabled {
                                                button(
                                                    variant: ButtonVariant::Outline,
                                                    size: ButtonSize::Sm,
                                                    attrs: attributes! { type="submit" },
                                                    "Disable"
                                                )
                                            } else {
                                                button(
                                                    variant: ButtonVariant::Outline,
                                                    size: ButtonSize::Sm,
                                                    attrs: attributes! { type="submit" },
                                                    "Enable"
                                                )
                                            }
                                        </form>
                                    )
                                )
                            }
                        )
                    )
                }
            )
        </div>

        <div class="mt-4">
            card(
                card_header(
                    <div class="flex flex-col gap-3 sm:flex-row sm:items-start sm:justify-between">
                        <div class="flex flex-col gap-1.5">
                            card_title("Virtual models")
                            card_description("Public ids, context windows, capabilities and deployment counts.")
                        </div>
                        button(
                            variant: ButtonVariant::Outline,
                            size: ButtonSize::Sm,
                            attrs: attributes! { type="button" data-open="add-model" },
                            "Add model"
                        )
                    </div>
                )
                if models.is_empty() {
                    card_content(
                        <p class="py-6 text-center text-sm text-muted-foreground">
                            "No virtual models yet. Add one from the button above."
                        </p>
                    )
                } else {
                    table(
                        table_header(
                            table_row(
                                table_head("Model")
                                table_head(attrs: attributes! { class="text-right" }, "Context")
                                table_head("Capabilities")
                                table_head(attrs: attributes! { class="text-right" }, "Deployments")
                                table_head("Status")
                                table_head(attrs: attributes! { class="text-right" }, "")
                            )
                        )
                        table_body(
                            for model in models {
                                let model_id = model.id.clone();
                                let edit_href = format!(
                                    "/routing/models/edit?model={}",
                                    url::form_urlencoded::byte_serialize(model_id.as_bytes())
                                        .collect::<String>()
                                );
                                let next_state = if model.enabled { "false" } else { "true" };
                                table_row(
                                    table_cell(
                                        <div class="flex flex-col gap-0.5">
                                            <span class="font-mono text-xs">(model_id.clone())</span>
                                            <span class="text-xs text-muted-foreground">(model.name.clone())</span>
                                        </div>
                                    )
                                    table_cell(
                                        attrs: attributes! { class="text-right tabular-nums" },
                                        (model.context_length.map(|value| thousands(value as i64)).unwrap_or_else(|| "-".to_string()))
                                    )
                                    table_cell(
                                        if model.labels.is_empty() {
                                            <span class="text-xs text-muted-foreground">"-"</span>
                                        } else {
                                            <div class="flex max-w-xs flex-wrap gap-1">
                                                for capability in model.labels.iter().take(4) {
                                                    badge(tone: BadgeTone::Outline, (capability))
                                                }
                                                if model.labels.len() > 4 {
                                                    badge(
                                                        tone: BadgeTone::Neutral,
                                                        (format!("+{}", model.labels.len() - 4))
                                                    )
                                                }
                                            </div>
                                        }
                                    )
                                    table_cell(
                                        attrs: attributes! { class="text-right tabular-nums" },
                                        (model.deployments)
                                    )
                                    table_cell(
                                        if model.enabled {
                                            badge(tone: BadgeTone::Success, "enabled")
                                        } else {
                                            badge(tone: BadgeTone::Neutral, "disabled")
                                        }
                                    )
                                    table_cell(
                                        attrs: attributes! { class="text-right" },
                                        <div class="flex items-center justify-end gap-2">
                                            <a
                                                class=(button_variants(ButtonVariant::Outline, ButtonSize::Sm))
                                                href=(edit_href)
                                            >
                                                "Edit"
                                            </a>
                                            <form method="post" action="/routing/models/toggle">
                                                <input type="hidden" name="model_id" value=(model.id.clone())>
                                                <input type="hidden" name="enabled" value=(next_state)>
                                                if model.enabled {
                                                    button(
                                                        variant: ButtonVariant::Outline,
                                                        size: ButtonSize::Sm,
                                                        attrs: attributes! { type="submit" },
                                                        "Disable"
                                                    )
                                                } else {
                                                    button(
                                                        variant: ButtonVariant::Outline,
                                                        size: ButtonSize::Sm,
                                                        attrs: attributes! { type="submit" },
                                                        "Enable"
                                                    )
                                                }
                                            </form>
                                        </div>
                                    )
                                )
                            }
                        )
                    )
                }
            )
        </div>

        <div class="mt-4">
            card(
                card_header(
                    <div class="flex flex-col gap-3 sm:flex-row sm:items-start sm:justify-between">
                        <div class="flex flex-col gap-1.5">
                            card_title("Deployments")
                            card_description("Where each virtual model runs and how traffic is balanced.")
                        </div>
                        button(
                            variant: ButtonVariant::Outline,
                            size: ButtonSize::Sm,
                            attrs: attributes! { type="button" data-open="add-deployment" },
                            "Add deployment"
                        )
                    </div>
                )
                if deployments.is_empty() {
                    card_content(
                        <p class="py-6 text-center text-sm text-muted-foreground">
                            "No deployments yet. Add one from the button above."
                        </p>
                    )
                } else {
                    table(
                        table_header(
                            table_row(
                                table_head("Model")
                                table_head("Provider")
                                table_head("Upstream")
                                table_head(attrs: attributes! { class="text-right" }, "Priority / weight")
                                table_head("Status")
                                table_head(attrs: attributes! { class="text-right" }, "")
                            )
                        )
                        table_body(
                            for deployment in deployments {
                                let deployment_id = deployment.id;
                                let edit_href =
                                    format!("/routing/deployments/edit?id={deployment_id}");
                                let next_state = if deployment.enabled { "false" } else { "true" };
                                table_row(
                                    table_cell(<span class="font-mono text-xs">(deployment.model_id.clone())</span>)
                                    table_cell((deployment.provider.clone()))
                                    table_cell(<span class="font-mono text-xs">(deployment.upstream_model.clone())</span>)
                                    table_cell(
                                        attrs: attributes! { class="text-right tabular-nums" },
                                        (format!("{} / {}", deployment.priority, deployment.weight))
                                    )
                                    table_cell(
                                        if deployment.enabled {
                                            badge(tone: BadgeTone::Success, "enabled")
                                        } else {
                                            badge(tone: BadgeTone::Neutral, "disabled")
                                        }
                                    )
                                    table_cell(
                                        attrs: attributes! { class="text-right" },
                                        <div class="flex items-center justify-end gap-2">
                                            <a
                                                class=(button_variants(ButtonVariant::Outline, ButtonSize::Sm))
                                                href=(edit_href)
                                            >
                                                "Edit"
                                            </a>
                                            <form method="post" action="/routing/deployments/toggle">
                                                <input type="hidden" name="id" value=(deployment_id.to_string())>
                                                <input type="hidden" name="enabled" value=(next_state)>
                                                if deployment.enabled {
                                                    button(
                                                        variant: ButtonVariant::Outline,
                                                        size: ButtonSize::Sm,
                                                        attrs: attributes! { type="submit" },
                                                        "Disable"
                                                    )
                                                } else {
                                                    button(
                                                        variant: ButtonVariant::Outline,
                                                        size: ButtonSize::Sm,
                                                        attrs: attributes! { type="submit" },
                                                        "Enable"
                                                    )
                                                }
                                            </form>
                                        </div>
                                    )
                                )
                            }
                        )
                    )
                }
            )
        </div>

        modal(
            id: "add-provider",
            title: "Add a provider",
            description: "OpenAI-compatible, Anthropic, SystemOne or native Ollama.",
            auto_open: provider_auto_open,
            if !provider_error.is_empty() {
                <div class="mb-4 rounded-lg border border-destructive/40 bg-destructive/5 px-4 py-3 text-sm text-destructive">
                    (provider_error)
                </div>
            }
            <form class="grid gap-4 sm:grid-cols-2" method="post" action="/routing/providers">
                <div>
                    <label class="label" for="provider-name">"Name"</label>
                    <input class="input" id="provider-name" name="name" placeholder="rocket-inference" required=(true)>
                </div>
                <div>
                    <label class="label" for="provider-kind">"Kind"</label>
                    <select class="input" id="provider-kind" name="kind">
                        <option value="openai">"OpenAI-compatible"</option>
                        <option value="anthropic">"Anthropic"</option>
                        <option value="systemone">"SystemOne"</option>
                        <option value="ollama">"Ollama (native)"</option>
                    </select>
                </div>
                <div class="sm:col-span-2">
                    <label class="label" for="provider-base-url">"API root URL"</label>
                    <input class="input" id="provider-base-url" name="base_url" placeholder="http://rocket-inference:8383/v1" required=(true)>
                </div>
                <div>
                    <label class="label" for="provider-api-key">"API key (optional)"</label>
                    <input class="input" id="provider-api-key" name="api_key" type="password" autocomplete="off">
                </div>
                <div>
                    <label class="label" for="provider-timeout">"Timeout in ms (optional)"</label>
                    <input class="input" id="provider-timeout" name="timeout_ms" type="number" min="1">
                </div>
                <div>
                    <label class="label" for="provider-stream-idle">"Stream idle timeout in ms (optional)"</label>
                    <input
                        class="input"
                        id="provider-stream-idle"
                        name="stream_idle_timeout_ms"
                        type="number"
                        min="0"
                        max="86400000"
                        placeholder="Server default"
                    >
                    <p class="mt-1 text-xs text-muted-foreground">
                        "Blank uses the server default; 0 disables the idle deadline."
                    </p>
                </div>
                <div class="sm:col-span-2">
                    <label class="flex items-center gap-2 text-sm">
                        <input class="checkbox" type="checkbox" name="inline_media" value="true">
                        <span>"Always inline remote media as base64"</span>
                    </label>
                    <p class="mt-1 text-xs text-muted-foreground">
                        "Fetch image, video and file URLs and provider file ids before calling this upstream."
                    </p>
                </div>
                <div class="sm:col-span-2">
                    button(variant: ButtonVariant::Primary, attrs: attributes! { type="submit" }, "Add provider")
                </div>
            </form>
        )

        modal(
            id: "add-model",
            title: "Add a virtual model",
            description: "The public model id clients call, with its capability set.",
            auto_open: model_auto_open,
            if !model_error.is_empty() {
                <div class="mb-4 rounded-lg border border-destructive/40 bg-destructive/5 px-4 py-3 text-sm text-destructive">
                    (model_error)
                </div>
            }
            <form class="grid gap-4 sm:grid-cols-2" method="post" action="/routing/models">
                <div>
                    <label class="label" for="model-id">"Public model id"</label>
                    <input class="input" id="model-id" name="id" placeholder="rocket/gemma-2" required=(true)>
                </div>
                <div>
                    <label class="label" for="model-name">"Display name"</label>
                    <input class="input" id="model-name" name="name" placeholder="Gemma 2" required=(true)>
                </div>
                <div>
                    <label class="label" for="model-context">"Context length"</label>
                    <input class="input" id="model-context" name="context_length" type="number" min="1">
                </div>
                capability_fields(title: "Capabilities", capabilities: Capabilities::chat_only())
                <div class="sm:col-span-2">
                    button(variant: ButtonVariant::Primary, attrs: attributes! { type="submit" }, "Add model")
                </div>
            </form>
        )

        modal(
            id: "add-deployment",
            title: "Add a deployment",
            description: "Route a virtual model to a provider and upstream model.",
            auto_open: deployment_auto_open,
            if !deployment_error.is_empty() {
                <div class="mb-4 rounded-lg border border-destructive/40 bg-destructive/5 px-4 py-3 text-sm text-destructive">
                    (deployment_error)
                </div>
            }
            if model_choices.is_empty() || provider_choices.is_empty() {
                <p class="text-sm text-muted-foreground">
                    "Create a virtual model and an enabled provider first."
                </p>
            } else {
                <form class="grid gap-4 sm:grid-cols-2" method="post" action="/routing/deployments">
                    <div>
                        <label class="label" for="deployment-model">"Virtual model"</label>
                        <select class="input" id="deployment-model" name="model_id">
                            for (id, name) in model_choices {
                                <option value=(id.to_string())>(name)</option>
                            }
                        </select>
                    </div>
                    <div>
                        <label class="label" for="deployment-provider">"Provider"</label>
                        <select class="input" id="deployment-provider" name="provider_id">
                            for (id, name) in provider_choices {
                                <option value=(id.to_string())>(name)</option>
                            }
                        </select>
                    </div>
                    <div>
                        <label class="label" for="deployment-upstream">"Upstream model"</label>
                        <input class="input" id="deployment-upstream" name="upstream_model" placeholder="gemma-2" required=(true)>
                    </div>
                    <div class="grid grid-cols-2 gap-2">
                        <div>
                            <label class="label" for="deployment-priority">"Priority"</label>
                            <input class="input" id="deployment-priority" name="priority" type="number" min="0" value="0">
                        </div>
                        <div>
                            <label class="label" for="deployment-weight">"Weight"</label>
                            <input class="input" id="deployment-weight" name="weight" type="number" min="1" value="1">
                        </div>
                    </div>
                    capability_fields(
                        title: "Deployment capabilities",
                        capabilities: Capabilities::chat_only()
                    )
                    <div class="sm:col-span-2">
                        button(variant: ButtonVariant::Primary, attrs: attributes! { type="submit" }, "Add deployment")
                    </div>
                </form>
            }
        )
    })
}

#[page("/routing/models/edit")]
pub async fn edit_model(cx: &Cx) -> Result<impl View> {
    let app = context::<WebApp>(cx);
    require_admin(cx, &app.store).await?;
    let query = query_params::<ModelEditQuery>(cx)?;
    let model_id = query.model.trim();
    if model_id.is_empty() {
        return Err(not_found().into());
    }
    let model = app
        .control
        .get_model(model_id)
        .await
        .map_err(manage_error)?;
    let capabilities = model.capabilities;
    let policy: RoutingPolicy = serde_json::from_value(model.policy.clone()).unwrap_or_default();
    let context_length = model
        .context_length
        .map(|value| value.to_string())
        .unwrap_or_default();
    let max_completion_tokens = model
        .max_completion_tokens
        .map(|value| value.to_string())
        .unwrap_or_default();
    let deployment_note = if model.deployments > 0 {
        format!(
            "This model still has {} deployment{}. Delete them before removing the model.",
            model.deployments,
            if model.deployments == 1 { "" } else { "s" }
        )
    } else {
        String::new()
    };

    Ok(view! {
        page_header(
            title: "Edit model",
            description: format!("{} · {}", model.id, model.name),
            <a
                class=(button_variants(ButtonVariant::Outline, ButtonSize::Sm))
                href="/routing"
            >
                "Back to routing"
            </a>
        )

        <div class="max-w-3xl">
            card(
                card_header(
                    card_title("Model settings")
                    card_description("The public id is fixed; clients call it. Only the fields below change; description, pricing and supported parameters keep their current values.")
                )
                card_content(
                    <form class="grid gap-4 sm:grid-cols-2" method="post" action="/routing/models/update">
                        <input type="hidden" name="model_id" value=(model.id.clone())>
                        <div>
                            <label class="label" for="model-id">"Public model id"</label>
                            <input
                                class="input font-mono"
                                id="model-id"
                                value=(model.id.clone())
                                readonly=(true)
                            >
                            <p class="hint">"Ids cannot be renamed."</p>
                        </div>
                        <div>
                            <label class="label" for="name">"Display name"</label>
                            <input class="input" id="name" name="name" value=(model.name.clone()) required=(true)>
                        </div>
                        <div>
                            <label class="label" for="context_length">"Context length"</label>
                            <input
                                class="input"
                                id="context_length"
                                name="context_length"
                                type="number"
                                min="0"
                                value=(context_length)
                            >
                            <p class="hint">"0 clears the limit."</p>
                        </div>
                        <div>
                            <label class="label" for="max_completion_tokens">"Max completion tokens"</label>
                            <input
                                class="input"
                                id="max_completion_tokens"
                                name="max_completion_tokens"
                                type="number"
                                min="0"
                                value=(max_completion_tokens)
                            >
                            <p class="hint">"0 clears the limit."</p>
                        </div>
                        capability_fields(title: "Capabilities", capabilities: capabilities)
                        <div>
                            <label class="label" for="enabled">"Status"</label>
                            <select class="input" id="enabled" name="enabled">
                                <option value="true" selected=(model.enabled)>"Enabled"</option>
                                <option value="false" selected=(!model.enabled)>"Disabled"</option>
                            </select>
                        </div>
                        <div>
                            <label class="label" for="policy_kind">"Routing policy"</label>
                            <select class="input" id="policy_kind" name="policy_kind">
                                <option value="priority" selected=(matches!(policy.kind, PolicyKind::Priority))>"Priority"</option>
                                <option value="weighted" selected=(matches!(policy.kind, PolicyKind::Weighted))>"Weighted"</option>
                                <option value="round_robin" selected=(matches!(policy.kind, PolicyKind::RoundRobin))>"Round robin"</option>
                            </select>
                            <p class="hint">"Priority drains lower numbers first; weighted balances by weight; round robin rotates deployments."</p>
                        </div>
                        <div>
                            <label class="label" for="max_attempts">"Max attempts"</label>
                            <input
                                class="input"
                                id="max_attempts"
                                name="max_attempts"
                                type="number"
                                min="1"
                                value=(policy.max_attempts)
                            >
                        </div>
                        <div class="flex items-end pb-1.5">
                            <label class="flex items-center gap-2 text-sm">
                                <input
                                    class="checkbox"
                                    type="checkbox"
                                    name="fallback_on_error"
                                    checked=(policy.fallback_on_error)
                                >
                                "Fall back on error"
                            </label>
                        </div>
                        <div class="sm:col-span-2">
                            button(
                                variant: ButtonVariant::Primary,
                                attrs: attributes! { type="submit" },
                                "Save changes"
                            )
                        </div>
                    </form>
                )
            )
        </div>

        <div class="mt-4 max-w-3xl">
            card(
                attrs: attributes! { class="border-destructive/40" },
                card_header(
                    card_title("Danger zone")
                    card_description("Deleting a model removes its public id. This cannot be undone.")
                )
                card_content(
                    if model.deployments > 0 {
                        <div class="flex flex-col gap-3">
                            <p class="text-sm text-muted-foreground">(deployment_note)</p>
                            button(
                                variant: ButtonVariant::Outline,
                                attrs: attributes! { type="button" disabled=(true) },
                                "Delete model"
                            )
                        </div>
                    } else {
                        <form
                            method="post"
                            action="/routing/models/delete"
                            data-confirm="Delete this model? Clients calling it will start failing."
                        >
                            <input type="hidden" name="model_id" value=(model.id.clone())>
                            button(
                                variant: ButtonVariant::Destructive,
                                attrs: attributes! { type="submit" },
                                "Delete model"
                            )
                        </form>
                    }
                )
            )
        </div>
    })
}

#[page("/routing/deployments/edit")]
pub async fn edit_deployment(cx: &Cx) -> Result<impl View> {
    let app = context::<WebApp>(cx);
    require_admin(cx, &app.store).await?;
    let query = query_params::<DeploymentEditQuery>(cx)?;
    let deployment = app
        .control
        .get_deployment(query.id)
        .await
        .map_err(manage_error)?;
    let deployment_id = deployment.id;
    let model_id = deployment.model_id.clone();
    let provider_id = deployment.provider_id;
    let upstream_model = deployment.upstream_model.clone();
    let priority = deployment.priority;
    let weight = deployment.weight;
    let timeout_ms = deployment
        .timeout_ms
        .map(|value| value.to_string())
        .unwrap_or_default();
    let enabled = deployment.enabled;
    let capabilities = deployment.capabilities;
    let provider_name = deployment
        .provider
        .clone()
        .unwrap_or_else(|| "-".to_string());
    let mut providers: Vec<(Uuid, String)> = app
        .store
        .list_providers()
        .await
        .map_err(oops)?
        .into_iter()
        .filter(|provider| provider.enabled || provider.id == provider_id)
        .map(|provider| {
            let label = if provider.enabled {
                provider.name
            } else {
                format!("{} (disabled)", provider.name)
            };
            (provider.id, label)
        })
        .collect();
    providers.sort_by(|left, right| left.1.cmp(&right.1));

    Ok(view! {
        page_header(
            title: "Edit deployment",
            description: format!("{model_id} · {provider_name} · {upstream_model}"),
            <a
                class=(button_variants(ButtonVariant::Outline, ButtonSize::Sm))
                href="/routing"
            >
                "Back to routing"
            </a>
        )

        <div class="max-w-3xl">
            card(
                card_header(
                    card_title("Deployment settings")
                    card_description("The virtual model is fixed. Delete and re-create the deployment to move it to another model.")
                )
                card_content(
                    <form
                        class="grid gap-4 sm:grid-cols-2"
                        method="post"
                        action="/routing/deployments/update"
                    >
                        <input type="hidden" name="id" value=(deployment_id.to_string())>
                        <div>
                            <label class="label" for="model_id">"Virtual model"</label>
                            <input
                                class="input font-mono"
                                id="model_id"
                                value=(model_id)
                                readonly=(true)
                            >
                        </div>
                        <div>
                            <label class="label" for="provider_id">"Provider"</label>
                            <select class="input" id="provider_id" name="provider_id">
                                for (id, label) in providers {
                                    <option value=(id.to_string()) selected=(id == provider_id)>(label)</option>
                                }
                            </select>
                        </div>
                        <div>
                            <label class="label" for="upstream_model">"Upstream model"</label>
                            <input
                                class="input"
                                id="upstream_model"
                                name="upstream_model"
                                value=(upstream_model)
                                required=(true)
                            >
                        </div>
                        <div>
                            <label class="label" for="timeout_ms">"Timeout in ms"</label>
                            <input
                                class="input"
                                id="timeout_ms"
                                name="timeout_ms"
                                type="number"
                                min="1"
                                value=(timeout_ms)
                            >
                            <p class="hint">"Empty keeps the current timeout."</p>
                        </div>
                        <div>
                            <label class="label" for="priority">"Priority"</label>
                            <input
                                class="input"
                                id="priority"
                                name="priority"
                                type="number"
                                min="0"
                                value=(priority)
                            >
                        </div>
                        <div>
                            <label class="label" for="weight">"Weight"</label>
                            <input
                                class="input"
                                id="weight"
                                name="weight"
                                type="number"
                                min="1"
                                value=(weight)
                            >
                        </div>
                        capability_fields(
                            title: "Deployment capabilities",
                            capabilities: capabilities
                        )
                        <div>
                            <label class="label" for="enabled">"Status"</label>
                            <select class="input" id="enabled" name="enabled">
                                <option value="true" selected=(enabled)>"Enabled"</option>
                                <option value="false" selected=(!enabled)>"Disabled"</option>
                            </select>
                        </div>
                        <div class="sm:col-span-2">
                            button(
                                variant: ButtonVariant::Primary,
                                attrs: attributes! { type="submit" },
                                "Save changes"
                            )
                        </div>
                    </form>
                )
            )
        </div>

        <div class="mt-4 max-w-3xl">
            card(
                attrs: attributes! { class="border-destructive/40" },
                card_header(
                    card_title("Danger zone")
                    card_description("Deleting this deployment stops routing to this provider.")
                )
                card_content(
                    <form
                        method="post"
                        action="/routing/deployments/delete"
                        data-confirm="Delete this deployment? Traffic will fail over to the remaining deployments."
                    >
                        <input type="hidden" name="id" value=(deployment_id.to_string())>
                        button(
                            variant: ButtonVariant::Destructive,
                            attrs: attributes! { type="submit" },
                            "Delete deployment"
                        )
                    </form>
                )
            )
        </div>
    })
}

#[route(POST "/routing/models")]
pub async fn create_model(cx: &Cx, Form(form): Form<ModelForm>) -> Result<()> {
    let app = context::<WebApp>(cx);
    let user = require_admin(cx, &app.store).await?;
    let id = form.id.trim();
    if id.is_empty() || form.name.trim().is_empty() {
        return show_routing(RoutingFormError {
            modal: "add-model",
            message: "Model id and name are required.".to_string(),
        });
    }
    let capabilities = capabilities_from(
        &form.chat,
        &form.embeddings,
        &form.decisions,
        &form.streaming,
        &form.tools,
        &form.vision,
        &form.video,
        &form.audio,
        &form.json_mode,
        &form.reasoning,
    );
    match app
        .control
        .create_model(
            Actor::ui(Some(user.user_id)),
            CreateModel {
                id: id.to_string(),
                name: form.name.trim().to_string(),
                description: None,
                context_length: form
                    .context_length
                    .filter(|value| *value > 0)
                    .map(|value| value as i32),
                max_completion_tokens: None,
                pricing: None,
                capabilities,
                supported_parameters: None,
                policy: None,
                enabled: Some(true),
            },
        )
        .await
    {
        Ok(_) => Err(see_other("/routing").into()),
        Err(error) => show_routing(RoutingFormError {
            modal: "add-model",
            message: error.message,
        }),
    }
}

#[route(POST "/routing/deployments")]
pub async fn create_deployment(cx: &Cx, Form(form): Form<DeploymentForm>) -> Result<()> {
    let app = context::<WebApp>(cx);
    let user = require_admin(cx, &app.store).await?;
    if form.upstream_model.trim().is_empty() {
        return show_routing(RoutingFormError {
            modal: "add-deployment",
            message: "Upstream model is required.".to_string(),
        });
    }
    let capabilities = capabilities_from(
        &form.chat,
        &form.embeddings,
        &form.decisions,
        &form.streaming,
        &form.tools,
        &form.vision,
        &form.video,
        &form.audio,
        &form.json_mode,
        &form.reasoning,
    );
    match app
        .control
        .create_deployment(
            Actor::ui(Some(user.user_id)),
            CreateDeployment {
                model_id: form.model_id.clone(),
                provider_id: form.provider_id,
                upstream_model: form.upstream_model.trim().to_string(),
                weight: form.weight.map(|value| value.max(1) as i32),
                priority: form.priority.map(|value| value as i32),
                capabilities,
                pricing: None,
                timeout_ms: None,
                enabled: Some(true),
            },
        )
        .await
    {
        Ok(_) => Err(see_other("/routing").into()),
        Err(error) => show_routing(RoutingFormError {
            modal: "add-deployment",
            message: error.message,
        }),
    }
}

#[route(POST "/routing/models/update")]
pub async fn update_model(cx: &Cx, Form(form): Form<ModelEditForm>) -> Result<()> {
    let app = context::<WebApp>(cx);
    let user = require_admin(cx, &app.store).await?;
    let model_id = form.model_id.trim();
    if model_id.is_empty() || form.name.trim().is_empty() {
        return Err(page_error("model id and name are required"));
    }
    let capabilities = capabilities_from(
        &form.chat,
        &form.embeddings,
        &form.decisions,
        &form.streaming,
        &form.tools,
        &form.vision,
        &form.video,
        &form.audio,
        &form.json_mode,
        &form.reasoning,
    );
    let policy = RoutingPolicy {
        kind: parse_policy_kind(&form.policy_kind)?,
        max_attempts: form.max_attempts.unwrap_or(2).max(1),
        fallback_on_error: form.fallback_on_error.is_some(),
    };
    app.control
        .update_model(
            Actor::ui(Some(user.user_id)),
            model_id,
            UpdateModel {
                name: Some(form.name.trim().to_string()),
                context_length: form.context_length,
                max_completion_tokens: form.max_completion_tokens,
                capabilities: Some(capabilities),
                policy: Some(serde_json::to_value(policy).map_err(internal)?),
                enabled: Some(form.enabled == "true"),
                ..UpdateModel::default()
            },
        )
        .await
        .map_err(manage_error)?;
    Err(see_other("/routing").into())
}

#[route(POST "/routing/models/toggle")]
pub async fn toggle_model(cx: &Cx, Form(form): Form<ModelToggleForm>) -> Result<()> {
    let app = context::<WebApp>(cx);
    let user = require_admin(cx, &app.store).await?;
    let model_id = form.model_id.trim();
    if model_id.is_empty() {
        return Err(page_error("model id is required"));
    }
    app.control
        .update_model(
            Actor::ui(Some(user.user_id)),
            model_id,
            UpdateModel {
                enabled: Some(form.enabled == "true"),
                ..UpdateModel::default()
            },
        )
        .await
        .map_err(manage_error)?;
    Err(see_other("/routing").into())
}

#[route(POST "/routing/models/delete")]
pub async fn delete_model(cx: &Cx, Form(form): Form<ModelDeleteForm>) -> Result<()> {
    let app = context::<WebApp>(cx);
    let user = require_admin(cx, &app.store).await?;
    let model_id = form.model_id.trim();
    if model_id.is_empty() {
        return Err(page_error("model id is required"));
    }
    app.control
        .delete_model(Actor::ui(Some(user.user_id)), model_id)
        .await
        .map_err(manage_error)?;
    Err(see_other("/routing").into())
}

#[route(POST "/routing/deployments/update")]
pub async fn update_deployment(cx: &Cx, Form(form): Form<DeploymentEditForm>) -> Result<()> {
    let app = context::<WebApp>(cx);
    let user = require_admin(cx, &app.store).await?;
    if form.upstream_model.trim().is_empty() {
        return Err(page_error("upstream model is required"));
    }
    let capabilities = capabilities_from(
        &form.chat,
        &form.embeddings,
        &form.decisions,
        &form.streaming,
        &form.tools,
        &form.vision,
        &form.video,
        &form.audio,
        &form.json_mode,
        &form.reasoning,
    );
    app.control
        .update_deployment(
            Actor::ui(Some(user.user_id)),
            form.id,
            UpdateDeployment {
                provider_id: Some(form.provider_id),
                upstream_model: Some(form.upstream_model.trim().to_string()),
                weight: form.weight,
                priority: form.priority,
                capabilities: Some(capabilities),
                timeout_ms: form.timeout_ms,
                enabled: Some(form.enabled == "true"),
                ..UpdateDeployment::default()
            },
        )
        .await
        .map_err(manage_error)?;
    Err(see_other("/routing").into())
}

#[route(POST "/routing/deployments/toggle")]
pub async fn toggle_deployment(cx: &Cx, Form(form): Form<DeploymentToggleForm>) -> Result<()> {
    let app = context::<WebApp>(cx);
    let user = require_admin(cx, &app.store).await?;
    app.control
        .update_deployment(
            Actor::ui(Some(user.user_id)),
            form.id,
            UpdateDeployment {
                enabled: Some(form.enabled == "true"),
                ..UpdateDeployment::default()
            },
        )
        .await
        .map_err(manage_error)?;
    Err(see_other("/routing").into())
}

#[route(POST "/routing/deployments/delete")]
pub async fn delete_deployment(cx: &Cx, Form(form): Form<DeploymentDeleteForm>) -> Result<()> {
    let app = context::<WebApp>(cx);
    let user = require_admin(cx, &app.store).await?;
    app.control
        .delete_deployment(Actor::ui(Some(user.user_id)), form.id)
        .await
        .map_err(manage_error)?;
    Err(see_other("/routing").into())
}

#[route(POST "/routing/providers")]
pub async fn create_provider(cx: &Cx, Form(form): Form<ProviderForm>) -> Result<()> {
    let app = context::<WebApp>(cx);
    let user = require_admin(cx, &app.store).await?;
    let name = form.name.trim();
    if name.is_empty() || form.base_url.trim().is_empty() {
        return show_routing(RoutingFormError {
            modal: "add-provider",
            message: "Name and base URL are required.".to_string(),
        });
    }
    match app
        .control
        .create_provider(
            Actor::ui(Some(user.user_id)),
            CreateProvider {
                name: name.to_string(),
                kind: form.kind.clone(),
                base_url: form.base_url.trim().to_string(),
                api_key: form.api_key.clone(),
                timeout_ms: form
                    .timeout_ms
                    .filter(|value| *value > 0)
                    .map(|value| value as i32),
                stream_idle_timeout_ms: form
                    .stream_idle_timeout_ms
                    .filter(|value| *value >= 0)
                    .map(|value| value as i32),
                enabled: Some(true),
                inline_media: Some(form.inline_media.is_some()),
            },
        )
        .await
    {
        Ok(_) => Err(see_other("/routing").into()),
        Err(error) => show_routing(RoutingFormError {
            modal: "add-provider",
            message: error.message,
        }),
    }
}

#[route(POST "/routing/providers/inline-media")]
pub async fn toggle_inline_media(cx: &Cx, Form(form): Form<InlineMediaForm>) -> Result<()> {
    let app = context::<WebApp>(cx);
    let user = require_admin(cx, &app.store).await?;
    app.control
        .update_provider(
            Actor::ui(Some(user.user_id)),
            form.id,
            UpdateProvider {
                inline_media: Some(form.inline_media == "true"),
                ..UpdateProvider::default()
            },
        )
        .await
        .map_err(manage_error)?;
    Err(see_other("/routing").into())
}

#[route(POST "/routing/providers/stream-idle-timeout")]
pub async fn update_stream_idle_timeout(cx: &Cx, Form(form): Form<StreamIdleForm>) -> Result<()> {
    let app = context::<WebApp>(cx);
    let user = require_admin(cx, &app.store).await?;
    let value = form.stream_idle_timeout_ms.trim();
    let update = if value.is_empty() {
        UpdateProvider {
            clear_stream_idle_timeout: Some(true),
            ..UpdateProvider::default()
        }
    } else {
        let timeout_ms: i32 = value
            .parse()
            .map_err(|_| page_error("stream idle timeout must be a number of milliseconds"))?;
        UpdateProvider {
            stream_idle_timeout_ms: Some(timeout_ms),
            ..UpdateProvider::default()
        }
    };
    app.control
        .update_provider(Actor::ui(Some(user.user_id)), form.id, update)
        .await
        .map_err(manage_error)?;
    Err(see_other("/routing").into())
}

#[route(POST "/routing/providers/toggle")]
pub async fn toggle_provider(cx: &Cx, Form(form): Form<ProviderToggleForm>) -> Result<()> {
    let app = context::<WebApp>(cx);
    let user = require_admin(cx, &app.store).await?;
    app.control
        .update_provider(
            Actor::ui(Some(user.user_id)),
            form.id,
            UpdateProvider {
                enabled: Some(form.enabled == "true"),
                ..UpdateProvider::default()
            },
        )
        .await
        .map_err(manage_error)?;
    Err(see_other("/routing").into())
}

fn parse_policy_kind(value: &str) -> Result<PolicyKind> {
    match value {
        "priority" => Ok(PolicyKind::Priority),
        "weighted" => Ok(PolicyKind::Weighted),
        "round_robin" => Ok(PolicyKind::RoundRobin),
        _ => Err(page_error("unknown routing policy")),
    }
}

#[allow(clippy::too_many_arguments)]
fn capabilities_from(
    chat: &Option<String>,
    embeddings: &Option<String>,
    decisions: &Option<String>,
    streaming: &Option<String>,
    tools: &Option<String>,
    vision: &Option<String>,
    video: &Option<String>,
    audio: &Option<String>,
    json_mode: &Option<String>,
    reasoning: &Option<String>,
) -> Capabilities {
    Capabilities {
        chat: chat.is_some(),
        embeddings: embeddings.is_some(),
        decisions: decisions.is_some(),
        streaming: streaming.is_some(),
        tools: tools.is_some(),
        vision: vision.is_some(),
        video: video.is_some(),
        audio: audio.is_some(),
        json_mode: json_mode.is_some(),
        reasoning: reasoning.is_some(),
    }
}

fn capability_names(capabilities: &Capabilities) -> Vec<&'static str> {
    let mut names = Vec::new();
    for (enabled, name) in [
        (capabilities.chat, "chat"),
        (capabilities.streaming, "streaming"),
        (capabilities.embeddings, "embeddings"),
        (capabilities.decisions, "decisions"),
        (capabilities.tools, "tools"),
        (capabilities.vision, "vision"),
        (capabilities.video, "video"),
        (capabilities.audio, "audio"),
        (capabilities.json_mode, "json"),
        (capabilities.reasoning, "reasoning"),
    ] {
        if enabled {
            names.push(name);
        }
    }
    names
}
