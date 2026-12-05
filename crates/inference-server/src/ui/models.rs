//! Virtual models and deployments.

use serde::Deserialize;
use topcoat::Result;
use topcoat::context::{Cx, context};
use topcoat::router::content::Form;
use topcoat::router::error::redirect;
use topcoat::router::{page, route};
use topcoat::view::{View, attributes, view};
use uuid::Uuid;

use inference_api::types::Capabilities;

use crate::manage::service::{Actor, CreateDeployment, CreateModel};
use crate::sessions::{oops, require_admin};
use crate::ui::components::{
    BadgeTone, ButtonSize, ButtonVariant, badge, button, button_variants, card, card_content,
    card_description, card_header, card_title, page_header, stat_card, table, table_body,
    table_cell, table_head, table_header, table_row,
};
use crate::ui::icons::feather;
use crate::ui::{WebApp, page_error, thousands};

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

struct ModelRow {
    id: String,
    name: String,
    context_length: Option<i32>,
    labels: Vec<&'static str>,
    enabled: bool,
    deployments: i64,
}

struct DeploymentRow {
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
    let provider_records = app.store.list_providers().await.map_err(oops)?;
    let mut provider_names = std::collections::HashMap::new();
    for provider in &provider_records {
        provider_names.insert(provider.id, provider.name.clone());
    }
    let deployment_records = app.store.list_deployments().await.map_err(oops)?;
    let mut deployment_counts: std::collections::HashMap<String, i64> =
        std::collections::HashMap::new();
    let mut deployments = Vec::with_capacity(deployment_records.len());
    for deployment in deployment_records {
        *deployment_counts
            .entry(deployment.model_id.clone())
            .or_insert(0) += 1;
        deployments.push(DeploymentRow {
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
    let mut providers: Vec<(Uuid, String)> = provider_records
        .into_iter()
        .filter(|provider| provider.enabled)
        .map(|provider| (provider.id, provider.name))
        .collect();
    providers.sort_by(|left, right| left.1.cmp(&right.1));

    let model_choices = models
        .iter()
        .map(|model| (model.id.clone(), model.name.clone()))
        .collect::<Vec<_>>();

    Ok(view! {
        page_header(
            title: "Models",
            description: "A virtual model is the name clients call; deployments are where it runs.",
            <a class=(button_variants(ButtonVariant::Outline, ButtonSize::Sm)) href="#add-model" data-open="add-model">
                "Add model"
            </a>
            <a class=(button_variants(ButtonVariant::Primary, ButtonSize::Sm)) href="#add-deployment" data-open="add-deployment">
                "Add deployment"
            </a>
        )

        <div class="grid gap-4 sm:grid-cols-3">
            stat_card(label: "Virtual models", value: models.len().to_string(), icon: Some(feather::BOX))
            stat_card(label: "Deployments", value: deployments.len().to_string(), icon: Some(feather::LAYERS))
            stat_card(
                label: "Enabled providers",
                value: providers.len().to_string(),
                icon: Some(feather::SERVER),
                hint: "Available for new deployments"
            )
        </div>

        <details id="add-model" class="details-card mt-4 rounded-xl border border-border bg-card">
            <summary>
                <div class="min-w-0">
                    <p class="font-semibold">"Add a virtual model"</p>
                    <p class="mt-0.5 text-sm text-muted-foreground">
                        "The public model id clients call, with its capability set."
                    </p>
                </div>
                <span class=(button_variants(ButtonVariant::Outline, ButtonSize::Sm))>
                    "Expand"
                </span>
            </summary>
            <div class="px-6 py-6">
                <form class="grid gap-4 sm:grid-cols-2" method="post" action="/models">
                    <div>
                        <label class="label" for="id">"Public model id"</label>
                        <input class="input" id="id" name="id" placeholder="rocket/gemma-2" required=(true)>
                    </div>
                    <div>
                        <label class="label" for="name">"Display name"</label>
                        <input class="input" id="name" name="name" placeholder="Gemma 2" required=(true)>
                    </div>
                    <div>
                        <label class="label" for="context_length">"Context length"</label>
                        <input class="input" id="context_length" name="context_length" type="number" min="1">
                    </div>
                    <div class="sm:col-span-2">
                        <p class="label">"Capabilities"</p>
                        <div class="grid gap-2 sm:grid-cols-3">
                            <label class="flex items-center gap-2 text-sm"><input class="checkbox" type="checkbox" name="chat" checked=(true)> "chat"</label>
                            <label class="flex items-center gap-2 text-sm"><input class="checkbox" type="checkbox" name="streaming" checked=(true)> "streaming"</label>
                            <label class="flex items-center gap-2 text-sm"><input class="checkbox" type="checkbox" name="embeddings"> "embeddings"</label>
                            <label class="flex items-center gap-2 text-sm"><input class="checkbox" type="checkbox" name="decisions"> "decisions"</label>
                            <label class="flex items-center gap-2 text-sm"><input class="checkbox" type="checkbox" name="tools"> "tools"</label>
                            <label class="flex items-center gap-2 text-sm"><input class="checkbox" type="checkbox" name="vision"> "vision"</label>
                            <label class="flex items-center gap-2 text-sm"><input class="checkbox" type="checkbox" name="video"> "video"</label>
                            <label class="flex items-center gap-2 text-sm"><input class="checkbox" type="checkbox" name="audio"> "audio"</label>
                            <label class="flex items-center gap-2 text-sm"><input class="checkbox" type="checkbox" name="json_mode"> "JSON mode"</label>
                            <label class="flex items-center gap-2 text-sm"><input class="checkbox" type="checkbox" name="reasoning"> "reasoning"</label>
                        </div>
                    </div>
                    <div class="sm:col-span-2">
                        button(variant: ButtonVariant::Primary, attrs: attributes! { type="submit" }, "Add model")
                    </div>
                </form>
            </div>
        </details>

        <div class="mt-4">
            card(
                card_header(
                    card_title("Virtual models")
                    card_description("Public ids, context windows, capabilities and deployment counts.")
                )
                if models.is_empty() {
                    card_content(
                        <p class="py-6 text-center text-sm text-muted-foreground">
                            "No virtual models yet. Add one above."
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
                            )
                        )
                        table_body(
                            for model in models {
                                table_row(
                                    table_cell(
                                        <div class="flex flex-col gap-0.5">
                                            <span class="font-mono text-xs">(model.id.clone())</span>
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
                                )
                            }
                        )
                    )
                }
            )
        </div>

        <details id="add-deployment" class="details-card mt-4 rounded-xl border border-border bg-card">
            <summary>
                <div class="min-w-0">
                    <p class="font-semibold">"Add a deployment"</p>
                    <p class="mt-0.5 text-sm text-muted-foreground">
                        "Route a virtual model to a provider and upstream model."
                    </p>
                </div>
                <span class=(button_variants(ButtonVariant::Outline, ButtonSize::Sm))>
                    "Expand"
                </span>
            </summary>
            <div class="px-6 py-6">
                if model_choices.is_empty() || providers.is_empty() {
                    <p class="text-sm text-muted-foreground">
                        "Create a virtual model and an enabled provider first."
                    </p>
                } else {
                    <form class="grid gap-4 sm:grid-cols-2" method="post" action="/models/deployments">
                        <div>
                            <label class="label" for="model_id">"Virtual model"</label>
                            <select class="input" id="model_id" name="model_id">
                                for (id, name) in model_choices {
                                    <option value=(id.to_string())>(name)</option>
                                }
                            </select>
                        </div>
                        <div>
                            <label class="label" for="provider_id">"Provider"</label>
                            <select class="input" id="provider_id" name="provider_id">
                                for (id, name) in providers {
                                    <option value=(id.to_string())>(name)</option>
                                }
                            </select>
                        </div>
                        <div>
                            <label class="label" for="upstream_model">"Upstream model"</label>
                            <input class="input" id="upstream_model" name="upstream_model" placeholder="gemma-2" required=(true)>
                        </div>
                        <div class="grid grid-cols-2 gap-2">
                            <div>
                                <label class="label" for="priority">"Priority"</label>
                                <input class="input" id="priority" name="priority" type="number" min="0" value="0">
                            </div>
                            <div>
                                <label class="label" for="weight">"Weight"</label>
                                <input class="input" id="weight" name="weight" type="number" min="1" value="1">
                            </div>
                        </div>
                        <div class="sm:col-span-2">
                            <p class="label">"Deployment capabilities"</p>
                            <div class="grid gap-2 sm:grid-cols-3">
                                <label class="flex items-center gap-2 text-sm"><input class="checkbox" type="checkbox" name="chat" checked=(true)> "chat"</label>
                                <label class="flex items-center gap-2 text-sm"><input class="checkbox" type="checkbox" name="streaming" checked=(true)> "streaming"</label>
                                <label class="flex items-center gap-2 text-sm"><input class="checkbox" type="checkbox" name="embeddings"> "embeddings"</label>
                                <label class="flex items-center gap-2 text-sm"><input class="checkbox" type="checkbox" name="decisions"> "decisions"</label>
                                <label class="flex items-center gap-2 text-sm"><input class="checkbox" type="checkbox" name="tools"> "tools"</label>
                                <label class="flex items-center gap-2 text-sm"><input class="checkbox" type="checkbox" name="vision"> "vision"</label>
                                <label class="flex items-center gap-2 text-sm"><input class="checkbox" type="checkbox" name="video"> "video"</label>
                                <label class="flex items-center gap-2 text-sm"><input class="checkbox" type="checkbox" name="audio"> "audio"</label>
                                <label class="flex items-center gap-2 text-sm"><input class="checkbox" type="checkbox" name="json_mode"> "JSON mode"</label>
                                <label class="flex items-center gap-2 text-sm"><input class="checkbox" type="checkbox" name="reasoning"> "reasoning"</label>
                            </div>
                        </div>
                        <div class="sm:col-span-2">
                            button(variant: ButtonVariant::Primary, attrs: attributes! { type="submit" }, "Add deployment")
                        </div>
                    </form>
                }
            </div>
        </details>

        <div class="mt-4">
            card(
                card_header(
                    card_title("Deployments")
                    card_description("Where each virtual model runs and how traffic is balanced.")
                )
                if deployments.is_empty() {
                    card_content(
                        <p class="py-6 text-center text-sm text-muted-foreground">
                            "No deployments yet. Add one above."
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
                            )
                        )
                        table_body(
                            for deployment in deployments {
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
                                )
                            }
                        )
                    )
                }
            )
        </div>
    })
}

#[route(POST "/models")]
pub async fn create_model(cx: &Cx, Form(form): Form<ModelForm>) -> Result<()> {
    let app = context::<WebApp>(cx);
    let user = require_admin(cx, &app.store).await?;
    let id = form.id.trim();
    if id.is_empty() || form.name.trim().is_empty() {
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
    app.control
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
        .map_err(|error| page_error(&error.message))?;
    Err(redirect("/models").into())
}

#[route(POST "/models/deployments")]
pub async fn create_deployment(cx: &Cx, Form(form): Form<DeploymentForm>) -> Result<()> {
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
        .map_err(|error| page_error(&error.message))?;
    Err(redirect("/models").into())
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
