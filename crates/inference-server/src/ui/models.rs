//! Virtual models and deployments.

use serde::Deserialize;
use topcoat::Result;
use topcoat::context::{Cx, context};
use topcoat::router::content::Form;
use topcoat::router::error::redirect;
use topcoat::router::{page, route};
use topcoat::view::{View, view};
use uuid::Uuid;

use inference_api::types::Capabilities;

use crate::sessions::{oops, require_admin};
use crate::ui::{WebApp, audit, page_error};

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
    capabilities: Capabilities,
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
        models.push(ModelRow {
            id: model.id.clone(),
            name: model.name,
            context_length: model.context_length,
            capabilities: serde_json::from_value(model.capabilities).unwrap_or_default(),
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
        <h1 class="page-title">"Models"</h1>
        <p class="page-subtitle">"A virtual model is the name clients call; deployments are where it runs."</p>

        <section class="card mt-8">
            <div class="card-body">
                <h2 class="text-lg font-semibold">"Add a virtual model"</h2>
                <form class="mt-4 grid gap-4 sm:grid-cols-2" method="post" action="/models">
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
                            <label><input type="checkbox" name="chat" checked=(true)> " chat"</label>
                            <label><input type="checkbox" name="streaming" checked=(true)> " streaming"</label>
                            <label><input type="checkbox" name="embeddings"> " embeddings"</label>
                            <label><input type="checkbox" name="decisions"> " decisions"</label>
                            <label><input type="checkbox" name="tools"> " tools"</label>
                            <label><input type="checkbox" name="vision"> " vision"</label>
                            <label><input type="checkbox" name="video"> " video"</label>
                            <label><input type="checkbox" name="audio"> " audio"</label>
                            <label><input type="checkbox" name="json_mode"> " JSON mode"</label>
                            <label><input type="checkbox" name="reasoning"> " reasoning"</label>
                        </div>
                    </div>
                    <div class="sm:col-span-2">
                        <button class="btn btn-primary" type="submit">"Add model"</button>
                    </div>
                </form>
            </div>
        </section>

        <section class="card mt-8">
            <div class="card-body">
                <h2 class="text-lg font-semibold">"Virtual models"</h2>
                if models.is_empty() {
                    <p class="muted mt-2">"No models yet."</p>
                } else {
                    <div class="mt-4 overflow-x-auto">
                        <table class="oc-table w-full text-sm">
                            <thead>
                                <tr class="text-left text-muted-foreground">
                                    <th class="py-2 pr-4">"Id"</th>
                                    <th class="py-2 pr-4">"Name"</th>
                                    <th class="py-2 pr-4">"Context"</th>
                                    <th class="py-2 pr-4">"Capabilities"</th>
                                    <th class="py-2 pr-4">"Deployments"</th>
                                    <th class="py-2">"Status"</th>
                                </tr>
                            </thead>
                            <tbody>
                                for model in models {
                                    <tr class="border-t border-border">
                                        <td class="py-2 pr-4 font-mono">(model.id.clone())</td>
                                        <td class="py-2 pr-4">(model.name.clone())</td>
                                        <td class="py-2 pr-4">
                                            (model.context_length.map(|value| value.to_string()).unwrap_or_else(|| "-".to_string()))
                                        </td>
                                        <td class="py-2 pr-4 text-xs">(capability_list(&model.capabilities))</td>
                                        <td class="py-2 pr-4">(model.deployments)</td>
                                        <td class="py-2">
                                            if model.enabled { "enabled" } else { "disabled" }
                                        </td>
                                    </tr>
                                }
                            </tbody>
                        </table>
                    </div>
                }
            </div>
        </section>

        <section class="card mt-8">
            <div class="card-body">
                <h2 class="text-lg font-semibold">"Add a deployment"</h2>
                if model_choices.is_empty() || providers.is_empty() {
                    <p class="muted mt-2">"Create a virtual model and an enabled provider first."</p>
                } else {
                    <form class="mt-4 grid gap-4 sm:grid-cols-2" method="post" action="/models/deployments">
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
                                <label><input type="checkbox" name="chat" checked=(true)> " chat"</label>
                                <label><input type="checkbox" name="streaming" checked=(true)> " streaming"</label>
                                <label><input type="checkbox" name="embeddings"> " embeddings"</label>
                                <label><input type="checkbox" name="decisions"> " decisions"</label>
                                <label><input type="checkbox" name="tools"> " tools"</label>
                                <label><input type="checkbox" name="vision"> " vision"</label>
                                <label><input type="checkbox" name="video"> " video"</label>
                                <label><input type="checkbox" name="audio"> " audio"</label>
                                <label><input type="checkbox" name="json_mode"> " JSON mode"</label>
                                <label><input type="checkbox" name="reasoning"> " reasoning"</label>
                            </div>
                        </div>
                        <div class="sm:col-span-2">
                            <button class="btn btn-primary" type="submit">"Add deployment"</button>
                        </div>
                    </form>
                }
            </div>
        </section>

        <section class="card mt-8">
            <div class="card-body">
                <h2 class="text-lg font-semibold">"Deployments"</h2>
                if deployments.is_empty() {
                    <p class="muted mt-2">"No deployments yet."</p>
                } else {
                    <div class="mt-4 overflow-x-auto">
                        <table class="oc-table w-full text-sm">
                            <thead>
                                <tr class="text-left text-muted-foreground">
                                    <th class="py-2 pr-4">"Model"</th>
                                    <th class="py-2 pr-4">"Provider"</th>
                                    <th class="py-2 pr-4">"Upstream"</th>
                                    <th class="py-2 pr-4">"Priority"</th>
                                    <th class="py-2 pr-4">"Weight"</th>
                                    <th class="py-2">"Status"</th>
                                </tr>
                            </thead>
                            <tbody>
                                for deployment in deployments {
                                    <tr class="border-t border-border">
                                        <td class="py-2 pr-4 font-mono">(deployment.model_id.clone())</td>
                                        <td class="py-2 pr-4">(deployment.provider.clone())</td>
                                        <td class="py-2 pr-4 font-mono">(deployment.upstream_model.clone())</td>
                                        <td class="py-2 pr-4">(deployment.priority)</td>
                                        <td class="py-2 pr-4">(deployment.weight)</td>
                                        <td class="py-2">
                                            if deployment.enabled { "enabled" } else { "disabled" }
                                        </td>
                                    </tr>
                                }
                            </tbody>
                        </table>
                    </div>
                }
            </div>
        </section>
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
    app.store
        .insert_model(&crate::store::ModelRecord {
            id: id.to_string(),
            name: form.name.trim().to_string(),
            description: None,
            context_length: form
                .context_length
                .filter(|value| *value > 0)
                .map(|value| value as i32),
            max_completion_tokens: None,
            pricing: None,
            capabilities: serde_json::to_value(capabilities).unwrap_or_default(),
            supported_parameters: Vec::new(),
            policy: serde_json::json!({}),
            enabled: true,
            created_at: time::OffsetDateTime::now_utc(),
        })
        .await
        .map_err(oops)?;
    audit(&app.store, Some(user.user_id), "model.created", Some(id)).await;
    app.reload().await;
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
    app.store
        .insert_deployment(&crate::store::DeploymentRecord {
            id: Uuid::now_v7(),
            model_id: form.model_id.clone(),
            provider_id: form.provider_id,
            upstream_model: form.upstream_model.trim().to_string(),
            weight: form.weight.unwrap_or(1).max(1) as i32,
            priority: form.priority.unwrap_or(0) as i32,
            capabilities: serde_json::to_value(capabilities).unwrap_or_default(),
            pricing: None,
            timeout_ms: None,
            enabled: true,
            created_at: time::OffsetDateTime::now_utc(),
        })
        .await
        .map_err(oops)?;
    audit(
        &app.store,
        Some(user.user_id),
        "deployment.created",
        Some(&form.model_id),
    )
    .await;
    app.reload().await;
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

fn capability_list(capabilities: &Capabilities) -> String {
    let mut values = Vec::new();
    if capabilities.chat {
        values.push("chat");
    }
    if capabilities.streaming {
        values.push("streaming");
    }
    if capabilities.embeddings {
        values.push("embeddings");
    }
    if capabilities.decisions {
        values.push("decisions");
    }
    if capabilities.tools {
        values.push("tools");
    }
    if capabilities.vision {
        values.push("vision");
    }
    if capabilities.video {
        values.push("video");
    }
    if capabilities.audio {
        values.push("audio");
    }
    if capabilities.json_mode {
        values.push("json");
    }
    if capabilities.reasoning {
        values.push("reasoning");
    }
    values.join(", ")
}
