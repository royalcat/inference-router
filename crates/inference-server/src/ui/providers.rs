//! Upstream provider management.

use serde::Deserialize;
use topcoat::Result;
use topcoat::context::{Cx, context};
use topcoat::router::content::Form;
use topcoat::router::error::see_other;
use topcoat::router::{page, route};
use topcoat::view::{View, attributes, view};
use uuid::Uuid;

use crate::manage::service::{Actor, CreateProvider, UpdateProvider};
use crate::sessions::{oops, require_admin};
use crate::ui::components::{
    BadgeTone, ButtonSize, ButtonVariant, badge, button, button_variants, card, card_content,
    card_description, card_header, card_title, page_header, stat_card, table, table_body,
    table_cell, table_head, table_header, table_row,
};
use crate::ui::icons::feather;
use crate::ui::{WebApp, manage_error, page_error, relative};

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
    inline_media: Option<String>,
}

#[derive(Debug, Deserialize)]
pub struct ToggleForm {
    id: Uuid,
    enabled: String,
}

#[derive(Debug, Deserialize)]
pub struct InlineMediaForm {
    id: Uuid,
    inline_media: String,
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
    next_state: &'static str,
    next_inline_media: &'static str,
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
            inline_media: provider.inline_media,
            has_key: provider.api_key_ciphertext.is_some(),
            created_at: provider.created_at,
            next_state: if provider.enabled { "false" } else { "true" },
            next_inline_media: if provider.inline_media {
                "false"
            } else {
                "true"
            },
        });
    }
    let enabled = providers.iter().filter(|provider| provider.enabled).count();
    let with_key = providers.iter().filter(|provider| provider.has_key).count();

    Ok(view! {
        page_header(
            title: "Providers",
            description: "Upstream inference services. API keys are encrypted at rest.",
            <a class=(button_variants(ButtonVariant::Primary, ButtonSize::Sm)) href="#add-provider" data-open="add-provider">
                "Add provider"
            </a>
        )

        <div class="grid gap-4 sm:grid-cols-3">
            stat_card(label: "Providers", value: providers.len().to_string(), icon: Some(feather::SERVER))
            stat_card(
                label: "Enabled",
                value: enabled.to_string(),
                icon: Some(feather::ZAP),
                hint: "Receiving routed traffic"
            )
            stat_card(
                label: "With API key",
                value: with_key.to_string(),
                icon: Some(feather::KEY),
                hint: "Encrypted at rest"
            )
        </div>

        <details id="add-provider" class="details-card mt-4 rounded-xl border border-border bg-card">
            <summary>
                <div class="min-w-0">
                    <p class="font-semibold">"Add a provider"</p>
                    <p class="mt-0.5 text-sm text-muted-foreground">
                        "OpenAI-compatible, Anthropic, SystemOne or native Ollama."
                    </p>
                </div>
                <span class=(button_variants(ButtonVariant::Outline, ButtonSize::Sm))>
                    "Expand"
                </span>
            </summary>
            <div class="px-6 py-6">
                <form class="grid gap-4 sm:grid-cols-2" method="post" action="/providers">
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
            </div>
        </details>

        <div class="mt-4">
            card(
                card_header(
                    card_title("Configured providers")
                    card_description("Traffic is routed to enabled providers through their deployments.")
                )
                if providers.is_empty() {
                    card_content(
                        <p class="py-6 text-center text-sm text-muted-foreground">
                            "No providers yet. Add one above."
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
                                            <form method="post" action="/providers/inline-media">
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
                                        <form method="post" action="/providers/toggle">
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
    if form.base_url.trim().is_empty() {
        return Err(page_error("base URL is required"));
    }
    app.control
        .create_provider(
            Actor::ui(Some(user.user_id)),
            CreateProvider {
                name: name.to_string(),
                kind: form.kind.clone(),
                base_url: form.base_url.clone(),
                api_key: form.api_key.clone(),
                timeout_ms: form
                    .timeout_ms
                    .filter(|value| *value > 0)
                    .map(|value| value as i32),
                enabled: Some(true),
                inline_media: Some(form.inline_media.is_some()),
            },
        )
        .await
        .map_err(manage_error)?;
    Err(see_other("/providers").into())
}

#[route(POST "/providers/inline-media")]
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
    Err(see_other("/providers").into())
}

#[route(POST "/providers/toggle")]
pub async fn toggle(cx: &Cx, Form(form): Form<ToggleForm>) -> Result<()> {
    let app = context::<WebApp>(cx);
    let user = require_admin(cx, &app.store).await?;
    let enabled = form.enabled == "true";
    app.control
        .update_provider(
            Actor::ui(Some(user.user_id)),
            form.id,
            UpdateProvider {
                enabled: Some(enabled),
                ..UpdateProvider::default()
            },
        )
        .await
        .map_err(manage_error)?;
    Err(see_other("/providers").into())
}
