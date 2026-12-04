//! Upstream provider management.

use serde::Deserialize;
use sqlx::Row;
use topcoat::Result;
use topcoat::context::{Cx, context};
use topcoat::router::content::Form;
use topcoat::router::error::redirect;
use topcoat::router::{page, route};
use topcoat::view::{View, view};
use uuid::Uuid;

use crate::sessions::{oops, require_admin};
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
    require_admin(cx, &app.pool).await?;
    let rows = sqlx::query(
        r#"
        select id, name, kind, base_url, enabled,
               (api_key_ciphertext is not null) as has_key, created_at
        from providers
        order by name
        "#,
    )
    .fetch_all(&app.pool)
    .await
    .map_err(oops)?;
    let mut providers = Vec::with_capacity(rows.len());
    for row in rows {
        let enabled: bool = row.try_get("enabled").map_err(oops)?;
        providers.push(ProviderRow {
            id: row.try_get("id").map_err(oops)?,
            name: row.try_get("name").map_err(oops)?,
            kind: row.try_get("kind").map_err(oops)?,
            base_url: row.try_get("base_url").map_err(oops)?,
            enabled,
            has_key: row.try_get("has_key").map_err(oops)?,
            created_at: row.try_get("created_at").map_err(oops)?,
            next_state: if enabled { "false" } else { "true" },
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
    let user = require_admin(cx, &app.pool).await?;
    let name = form.name.trim();
    if name.is_empty() || form.base_url.trim().is_empty() {
        return Err(page_error("name and base URL are required"));
    }
    let kind = match form.kind.as_str() {
        "openai" => "openai",
        "anthropic" => "anthropic",
        "systemone" => "systemone",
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
    sqlx::query(
        r#"
        insert into providers (id, name, kind, base_url, api_key_ciphertext, timeout_ms)
        values ($1, $2, $3, $4, $5, $6)
        "#,
    )
    .bind(Uuid::now_v7())
    .bind(name)
    .bind(kind)
    .bind(form.base_url.trim())
    .bind(api_key)
    .bind(
        form.timeout_ms
            .filter(|value| *value > 0)
            .map(|value| value as i32),
    )
    .execute(&app.pool)
    .await
    .map_err(oops)?;
    audit(
        &app.pool,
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
    let user = require_admin(cx, &app.pool).await?;
    let enabled = form.enabled == "true";
    sqlx::query("update providers set enabled = $2, updated_at = now() where id = $1")
        .bind(form.id)
        .bind(enabled)
        .execute(&app.pool)
        .await
        .map_err(oops)?;
    audit(
        &app.pool,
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
