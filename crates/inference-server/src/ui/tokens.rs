//! API token management.

use std::collections::HashMap;

use serde::Deserialize;
use sqlx::Row;
use time::OffsetDateTime;
use topcoat::Result;
use topcoat::context::{Cx, context};
use topcoat::router::content::{Form, Html};
use topcoat::router::error::redirect;
use topcoat::router::{page, route};
use topcoat::view::{View, view};

use crate::sessions::{oops, require};
use crate::tokens::{LOG_MODE_METADATA, TokenRecord, TokenStore};
use crate::ui::datetime;
use crate::ui::{WebApp, audit, render_html};

struct TokenRow {
    record: TokenRecord,
    requests: i64,
    tokens: i64,
    cost: f64,
}

#[derive(Debug, Deserialize)]
pub struct CreateTokenForm {
    name: String,
    #[serde(default)]
    log_mode: Option<String>,
    #[serde(default)]
    allowed_models: Option<String>,
    #[serde(default)]
    expires_days: Option<i64>,
}

#[derive(Debug, Deserialize)]
pub struct RevokeTokenForm {
    id: uuid::Uuid,
}

#[page]
async fn page(cx: &Cx) -> Result<impl View> {
    render(cx, None, None).await
}

#[route(POST "/tokens")]
pub async fn create(cx: &Cx, Form(form): Form<CreateTokenForm>) -> Result<Html<String>> {
    let app = context::<WebApp>(cx);
    let user = require(cx, &app.pool).await?;
    let name = form.name.trim();
    if name.is_empty() {
        return render_html(
            render(cx, None, Some("Token name is required.".to_string())).await?,
            cx,
        )
        .await;
    }
    let log_mode = form
        .log_mode
        .as_deref()
        .filter(|mode| !mode.is_empty())
        .unwrap_or(LOG_MODE_METADATA);
    let allowed_models = form.allowed_models.as_deref().map(|value| {
        value
            .split(',')
            .map(str::trim)
            .filter(|model| !model.is_empty())
            .map(str::to_string)
            .collect::<Vec<_>>()
    });
    let allowed_models = allowed_models.filter(|models| !models.is_empty());
    let expires_at = form
        .expires_days
        .filter(|days| *days > 0)
        .map(|days| OffsetDateTime::now_utc() + time::Duration::days(days));
    let created = match TokenStore::new(app.pool.clone())
        .create(
            user.user_id,
            name,
            vec!["*".to_string()],
            allowed_models,
            log_mode,
            1.0,
            expires_at,
        )
        .await
    {
        Ok(created) => created,
        Err(error) => {
            return render_html(render(cx, None, Some(error.message)).await?, cx).await;
        }
    };
    audit(
        &app.pool,
        Some(user.user_id),
        "token.created",
        Some(&created.record.name),
    )
    .await;
    render_html(render(cx, Some(created.plaintext), None).await?, cx).await
}

#[route(POST "/tokens/revoke")]
pub async fn revoke(cx: &Cx, Form(form): Form<RevokeTokenForm>) -> Result<()> {
    let app = context::<WebApp>(cx);
    let user = require(cx, &app.pool).await?;
    TokenStore::new(app.pool.clone())
        .revoke(user.user_id, form.id)
        .await
        .map_err(|error| topcoat::Error::msg(error.message))?;
    audit(
        &app.pool,
        Some(user.user_id),
        "token.revoked",
        Some(&form.id.to_string()),
    )
    .await;
    Err(redirect("/tokens").into())
}

async fn render(cx: &Cx, created: Option<String>, error: Option<String>) -> Result<impl View> {
    let app = context::<WebApp>(cx);
    let user = require(cx, &app.pool).await?;
    let tokens = TokenStore::new(app.pool.clone())
        .list(user.user_id)
        .await
        .map_err(oops)?;
    let stats_rows = sqlx::query(
        r#"
        select token_id,
               coalesce(sum(requests), 0)::bigint as requests,
               coalesce(sum(prompt_tokens + completion_tokens), 0)::bigint as tokens,
               coalesce(sum(cost), 0)::float8 as cost
        from usage_buckets
        where user_id = $1
        group by token_id
        "#,
    )
    .bind(user.user_id)
    .fetch_all(&app.pool)
    .await
    .map_err(oops)?;
    let mut stats: HashMap<uuid::Uuid, (i64, i64, f64)> = HashMap::new();
    for row in stats_rows {
        stats.insert(
            row.try_get("token_id").map_err(oops)?,
            (
                row.try_get("requests").map_err(oops)?,
                row.try_get("tokens").map_err(oops)?,
                row.try_get("cost").map_err(oops)?,
            ),
        );
    }
    let tokens: Vec<TokenRow> = tokens
        .into_iter()
        .map(|record| {
            let (requests, tokens, cost) = stats.get(&record.id).copied().unwrap_or((0, 0, 0.0));
            TokenRow {
                record,
                requests,
                tokens,
                cost,
            }
        })
        .collect();
    let now = OffsetDateTime::now_utc();

    Ok(view! {
        <h1 class="page-title">"API tokens"</h1>
        <p class="page-subtitle">"Tokens authenticate the inference API. Each token has its own logging policy and usage."</p>

        if let Some(error) = error {
            <div class="mt-4 rounded-md border border-destructive px-3 py-2 text-sm text-destructive">(error)</div>
        }
        if let Some(created) = created {
            <section class="card mt-6 border-2 border-primary/40">
                <div class="card-body">
                    <h2 class="text-lg font-semibold">"Token created"</h2>
                    <p class="muted mt-1">"Copy it now; it will not be shown again."</p>
                    <pre class="mt-3 overflow-x-auto rounded bg-background p-3 font-mono text-sm">(created)</pre>
                </div>
            </section>
        }

        <section class="card mt-8">
            <div class="card-body">
                <h2 class="text-lg font-semibold">"Create a token"</h2>
                <form class="mt-4 grid gap-4 sm:grid-cols-2" method="post" action="/tokens">
                    <div>
                        <label class="label" for="name">"Name"</label>
                        <input class="input" id="name" name="name" placeholder="laptop" required=(true)>
                    </div>
                    <div>
                        <label class="label" for="log_mode">"Request logging"</label>
                        <select class="input" id="log_mode" name="log_mode">
                            <option value="metadata">"Metadata"</option>
                            <option value="bodies">"Metadata and bodies"</option>
                            <option value="off">"Off"</option>
                        </select>
                    </div>
                    <div>
                        <label class="label" for="allowed_models">"Allowed models (comma separated, empty = all)"</label>
                        <input class="input" id="allowed_models" name="allowed_models" placeholder="gemma-2, qwen3">
                    </div>
                    <div>
                        <label class="label" for="expires_days">"Expires in days (empty = never)"</label>
                        <input class="input" id="expires_days" name="expires_days" type="number" min="1">
                    </div>
                    <div class="sm:col-span-2">
                        <button class="btn btn-primary" type="submit">"Create token"</button>
                    </div>
                </form>
            </div>
        </section>

        <section class="card mt-8">
            <div class="card-body">
                <h2 class="text-lg font-semibold">"Tokens"</h2>
                if tokens.is_empty() {
                    <p class="muted mt-2">"No tokens yet."</p>
                } else {
                    <div class="mt-4 overflow-x-auto">
                        <table class="oc-table w-full text-sm">
                            <thead>
                                <tr class="text-left text-muted-foreground">
                                    <th class="py-2 pr-4">"Name"</th>
                                    <th class="py-2 pr-4">"Prefix"</th>
                                    <th class="py-2 pr-4">"Logging"</th>
                                    <th class="py-2 pr-4">"Created"</th>
                                    <th class="py-2 pr-4">"Last used"</th>
                                    <th class="py-2 pr-4">"Requests"</th>
                                    <th class="py-2 pr-4">"Tokens"</th>
                                    <th class="py-2 pr-4">"Cost"</th>
                                    <th class="py-2 pr-4">"Status"</th>
                                    <th class="py-2"></th>
                                </tr>
                            </thead>
                            <tbody>
                                for token in tokens {
                                    <tr class="border-t border-border">
                                        <td class="py-2 pr-4">(token.record.name.clone())</td>
                                        <td class="py-2 pr-4 font-mono">(token.record.prefix.clone())</td>
                                        <td class="py-2 pr-4">(token.record.log_mode.clone())</td>
                                        <td class="py-2 pr-4 text-muted-foreground">(datetime(token.record.created_at))</td>
                                        <td class="py-2 pr-4 text-muted-foreground">
                                            (token.record.last_used_at.map(datetime).unwrap_or_else(|| "never".to_string()))
                                        </td>
                                        <td class="py-2 pr-4">(token.requests)</td>
                                        <td class="py-2 pr-4">(token.tokens)</td>
                                        <td class="py-2 pr-4">(format!("${:.4}", token.cost))</td>
                                        <td class="py-2 pr-4">
                                            if token.record.revoked_at.is_some() {
                                                "revoked"
                                            } else if token.record.expires_at.is_some_and(|expires| expires <= now) {
                                                "expired"
                                            } else {
                                                "active"
                                            }
                                        </td>
                                        <td class="py-2 text-right">
                                            if token.record.revoked_at.is_none() {
                                                <form method="post" action="/tokens/revoke">
                                                    <input type="hidden" name="id" value=(token.record.id.to_string())>
                                                    <button class="btn btn-outline" type="submit">"Revoke"</button>
                                                </form>
                                            }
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
