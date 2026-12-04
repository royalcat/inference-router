//! Upstream provider management.

use serde::Deserialize;
use topcoat::Result;
use topcoat::context::{Cx, context};
use topcoat::router::content::Form;
use topcoat::router::error::redirect;
use topcoat::router::{page, route};
use topcoat::view::{View, view};
use uuid::Uuid;

use crate::sessions::{oops, require_admin};
use crate::store::ProviderRecord;
use crate::ui::datetime;
use crate::ui::{WebApp, audit, page_error};

#[derive(Debug, Deserialize)]
pub struct ProviderForm {
    name: String,
    kind: String,
    base_url: String,
    #[serde(default)]
    api_key: Option<String>,
    #[serde(default)]
    timeout_ms: Option<i64>,
}

#[derive(Debug, Deserialize)]
pub struct ToggleForm {
    id: Uuid,
    enabled: String,
}

struct ProviderRow {
    id: Uuid,
    name: String,
    kind: String,
    base_url: String,
    enabled: bool,
    has_key: bool,
    created_at: time::OffsetDateTime,
    next_state: &'static str,
}

#[page]
async fn page(cx: &Cx) -> Result<impl View> {
    let app = context::<WebApp>(cx);
    require_admin(cx, &app.store).await?;
    let rows = app.store.list_providers().await.map_err(oops)?;
    let mut providers = Vec::with_capacity(rows.len());
    for provider in rows {
        providers.push(ProviderRow {
            id: provider.id,
            name: provider.name,
            kind: provider.kind,
            base_url: provider.base_url,
            enabled: provider.enabled,
            has_key: provider.api_key_ciphertext.is_some(),
            created_at: provider.created_at,
            next_state: if provider.enabled { "false" } else { "true" },
        });
    }

    Ok(view! {
        <h1 class="page-title">"Providers"</h1>
        <p class="page-subtitle">"Upstream inference services. API keys are encrypted at rest."</p>

        <section class="card mt-8">
            <div class="card-body">
                <h2 class="text-lg font-semibold">"Add a provider"</h2>
                <form class="mt-4 grid gap-4 sm:grid-cols-2" method="post" action="/providers">
                    <div>
                        <label class="label" for="name">"Name"</label>
                        <input class="input" id="name" name="name" placeholder="rocket-inference" required=(true)>
                    </div>
                    <div>
                        <label class="label" for="kind">"Kind"</label>
                        <select class="input" id="kind" name="kind">
                            <option value="openai">"OpenAI-compatible"</option>
                            <option value="anthropic">"Anthropic"</option>
                            <option value="systemone">"SystemOne"</option>
                            <option value="ollama">"Ollama (native)"</option>
                        </select>
                    </div>
                    <div class="sm:col-span-2">
                        <label class="label" for="base_url">"API root URL"</label>
                        <input class="input" id="base_url" name="base_url" placeholder="http://rocket-inference:8383/v1" required=(true)>
                    </div>
                    <div>
                        <label class="label" for="api_key">"API key (optional)"</label>
                        <input class="input" id="api_key" name="api_key" type="password" autocomplete="off">
                    </div>
                    <div>
                        <label class="label" for="timeout_ms">"Timeout in ms (optional)"</label>
                        <input class="input" id="timeout_ms" name="timeout_ms" type="number" min="1">
                    </div>
                    <div class="sm:col-span-2">
                        <button class="btn btn-primary" type="submit">"Add provider"</button>
                    </div>
                </form>
            </div>
        </section>

        <section class="card mt-8">
            <div class="card-body">
                <h2 class="text-lg font-semibold">"Configured providers"</h2>
                if providers.is_empty() {
                    <p class="muted mt-2">"No providers yet."</p>
                } else {
                    <div class="mt-4 overflow-x-auto">
                        <table class="oc-table w-full text-sm">
                            <thead>
                                <tr class="text-left text-muted-foreground">
                                    <th class="py-2 pr-4">"Name"</th>
                                    <th class="py-2 pr-4">"Kind"</th>
                                    <th class="py-2 pr-4">"Base URL"</th>
                                    <th class="py-2 pr-4">"Key"</th>
                                    <th class="py-2 pr-4">"Created"</th>
                                    <th class="py-2 pr-4">"Status"</th>
                                    <th class="py-2"></th>
                                </tr>
                            </thead>
                            <tbody>
                                for provider in providers {
                                    <tr class="border-t border-border">
                                        <td class="py-2 pr-4">(provider.name.clone())</td>
                                        <td class="py-2 pr-4">(provider.kind.clone())</td>
                                        <td class="py-2 pr-4 font-mono text-xs">(provider.base_url.clone())</td>
                                        <td class="py-2 pr-4">
                                            if provider.has_key { "set" } else { "none" }
                                        </td>
                                        <td class="py-2 pr-4 text-muted-foreground">(datetime(provider.created_at))</td>
                                        <td class="py-2 pr-4">
                                            if provider.enabled { "enabled" } else { "disabled" }
                                        </td>
                                        <td class="py-2 text-right">
                                            <form method="post" action="/providers/toggle">
                                                <input type="hidden" name="id" value=(provider.id.to_string())>
                                                <input type="hidden" name="enabled" value=(provider.next_state)>
                                                <button class="btn btn-outline" type="submit">
                                                    if provider.enabled { "Disable" } else { "Enable" }
                                                </button>
                                            </form>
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

#[route(POST "/providers")]
pub async fn create(cx: &Cx, Form(form): Form<ProviderForm>) -> Result<()> {
    let app = context::<WebApp>(cx);
    let user = require_admin(cx, &app.store).await?;
    let name = form.name.trim();
    if name.is_empty() || form.base_url.trim().is_empty() {
        return Err(page_error("name and base URL are required"));
    }
    let kind = match form.kind.as_str() {
        "openai" => "openai",
        "anthropic" => "anthropic",
        "systemone" => "systemone",
        "ollama" => "ollama",
        _ => return Err(page_error("unknown provider kind")),
    };
    let api_key = form
        .api_key
        .as_deref()
        .map(str::trim)
        .filter(|key| !key.is_empty())
        .map(|key| app.master_key.encrypt(key.as_bytes()))
        .transpose()
        .map_err(|error| page_error(&error.to_string()))?;
    app.store
        .insert_provider(&ProviderRecord {
            id: Uuid::now_v7(),
            name: name.to_string(),
            kind: kind.to_string(),
            base_url: form.base_url.trim().to_string(),
            api_key_ciphertext: api_key,
            headers: serde_json::json!({}),
            timeout_ms: form
                .timeout_ms
                .filter(|value| *value > 0)
                .map(|value| value as i32),
            enabled: true,
            created_at: time::OffsetDateTime::now_utc(),
        })
        .await
        .map_err(oops)?;
    audit(
        &app.store,
        Some(user.user_id),
        "provider.created",
        Some(name),
    )
    .await;
    app.reload().await;
    Err(redirect("/providers").into())
}

#[route(POST "/providers/toggle")]
pub async fn toggle(cx: &Cx, Form(form): Form<ToggleForm>) -> Result<()> {
    let app = context::<WebApp>(cx);
    let user = require_admin(cx, &app.store).await?;
    let enabled = form.enabled == "true";
    app.store
        .set_provider_enabled(form.id, enabled)
        .await
        .map_err(oops)?;
    audit(
        &app.store,
        Some(user.user_id),
        if enabled {
            "provider.enabled"
        } else {
            "provider.disabled"
        },
        Some(&form.id.to_string()),
    )
    .await;
    app.reload().await;
    Err(redirect("/providers").into())
}
