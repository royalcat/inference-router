//! API token management.

use std::collections::HashMap;

use serde::Deserialize;
use time::OffsetDateTime;
use topcoat::Result;
use topcoat::context::{Cx, context, try_context};
use topcoat::icon;
use topcoat::router::content::Form;
use topcoat::router::error::{rewrite, see_other};
use topcoat::router::{Body, HeaderMap, HeaderValue, Method, header, page, query_params, route};
use topcoat::view::{View, attributes, component, view};

use crate::manage::service::Actor;
use crate::sessions::{oops, require};
use crate::tokens::{
    LOG_MODE_BODIES, LOG_MODE_METADATA, LOG_MODE_OFF, TokenRecord, TokenStore, is_token_visible,
};
use crate::ui::components::{
    BadgeTone, ButtonSize, ButtonVariant, badge, button, button_variants, card, card_content,
    card_description, card_header, card_title, modal, page_header, run_status_tone, stat_card,
    table, table_body, table_cell, table_head, table_header, table_row,
};
use crate::ui::icons::feather;
use crate::ui::{WebApp, compact, manage_error, money, relative, thousands};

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

#[derive(Debug, Deserialize)]
pub struct LoggingForm {
    id: uuid::Uuid,
    log_mode: String,
}

#[query_params]
struct TokensPageQuery {
    show_revoked: Option<bool>,
}

/// One-time plaintext token carried from the create route to this page.
struct CreatedToken(String);

/// A token form error carried from the create route to this page.
struct TokenFormError(String);

/// Re-render the tokens page as a GET after a form submission.
fn show_tokens<T: std::any::Any + Send + Sync>(value: T) -> Result<()> {
    Err(rewrite("/tokens", Body::empty())
        .method(Method::GET)
        .with(value)
        .into())
}

/// Inline logging selector for an existing token.
#[component]
async fn logging_form(cx: &Cx, token_id: uuid::Uuid, log_mode: String) -> Result<impl View> {
    Ok(view! {
        <form method="post" action="/tokens/logging" class="flex items-center gap-2">
            <input type="hidden" name="id" value=(token_id.to_string())>
            <select
                class="input h-9 w-44 py-1 text-xs"
                name="log_mode"
                aria-label="Request logging"
            >
                if log_mode == LOG_MODE_METADATA {
                    <option value="metadata" selected=(true)>"Metadata"</option>
                } else {
                    <option value="metadata">"Metadata"</option>
                }
                if log_mode == LOG_MODE_BODIES {
                    <option value="bodies" selected=(true)>"Metadata + bodies"</option>
                } else {
                    <option value="bodies">"Metadata + bodies"</option>
                }
                if log_mode == LOG_MODE_OFF {
                    <option value="off" selected=(true)>"Off"</option>
                } else {
                    <option value="off">"Off"</option>
                }
            </select>
            button(
                variant: ButtonVariant::Outline,
                size: ButtonSize::Sm,
                attrs: attributes! { type="submit" },
                "Save"
            )
        </form>
    })
}

fn log_mode_tone(log_mode: &str) -> BadgeTone {
    match log_mode {
        "off" => BadgeTone::Neutral,
        "metadata" => BadgeTone::Info,
        "bodies" => BadgeTone::Warning,
        _ => BadgeTone::Outline,
    }
}

#[page]
async fn page(cx: &Cx) -> Result<impl View> {
    let created = try_context::<CreatedToken>(cx).map(|token| token.0.clone());
    let error = try_context::<TokenFormError>(cx).map(|error| error.0.clone());
    let show_revoked = query_params::<TokensPageQuery>(cx)
        .ok()
        .and_then(|query| query.show_revoked)
        .unwrap_or(false);
    render(cx, created, error, show_revoked).await
}

#[route(POST "/tokens")]
pub async fn create(cx: &Cx, Form(form): Form<CreateTokenForm>) -> Result<()> {
    let app = context::<WebApp>(cx);
    let user = require(cx, &app.store).await?;
    let name = form.name.trim();
    if name.is_empty() {
        return show_tokens(TokenFormError("Token name is required.".to_string()));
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
    match app
        .control
        .create_api_token(
            Actor::ui(Some(user.user_id)),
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
        Ok(created) => show_tokens(CreatedToken(created.plaintext)),
        Err(error) => show_tokens(TokenFormError(error.message)),
    }
}

#[route(POST "/tokens/logging")]
pub async fn update_logging(cx: &Cx, Form(form): Form<LoggingForm>) -> Result<()> {
    let app = context::<WebApp>(cx);
    let user = require(cx, &app.store).await?;
    match app
        .control
        .update_api_token_logging(
            Actor::ui(Some(user.user_id)),
            user.user_id,
            form.id,
            &form.log_mode,
        )
        .await
    {
        Ok(_) => Err(see_other(format!("/tokens#token-{}", form.id)).into()),
        Err(error) => show_tokens(TokenFormError(error.message)),
    }
}

#[route(POST "/tokens/revoke")]
pub async fn revoke(cx: &Cx, Form(form): Form<RevokeTokenForm>) -> Result<()> {
    let app = context::<WebApp>(cx);
    let user = require(cx, &app.store).await?;
    app.control
        .revoke_api_token(Actor::ui(Some(user.user_id)), user.user_id, form.id)
        .await
        .map_err(manage_error)?;
    Err(see_other("/tokens").into())
}

async fn render(
    cx: &Cx,
    created: Option<String>,
    error: Option<String>,
    show_revoked: bool,
) -> Result<impl View> {
    let app = context::<WebApp>(cx);
    let user = require(cx, &app.store).await?;
    let tokens = TokenStore::new(app.store.clone())
        .list(user.user_id)
        .await
        .map_err(oops)?;
    let stats_rows = app.store.token_usage(user.user_id).await.map_err(oops)?;
    let mut stats: HashMap<uuid::Uuid, (i64, i64, f64)> = HashMap::new();
    for row in stats_rows {
        stats.insert(row.token_id, (row.requests, row.tokens, row.cost));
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
    let active = tokens
        .iter()
        .filter(|token| {
            token.record.revoked_at.is_none()
                && !token
                    .record
                    .expires_at
                    .is_some_and(|expires| expires <= now)
        })
        .count();
    let requests: i64 = tokens.iter().map(|token| token.requests).sum();
    let total_tokens: i64 = tokens.iter().map(|token| token.tokens).sum();
    let cost: f64 = tokens.iter().map(|token| token.cost).sum();
    let hidden_revoked = tokens
        .iter()
        .filter(|token| !is_token_visible(&token.record, now, false))
        .count();
    let had_tokens = !tokens.is_empty();
    let visible_tokens: Vec<TokenRow> = tokens
        .into_iter()
        .filter(|token| is_token_visible(&token.record, now, show_revoked))
        .collect();
    let toggle_href = if show_revoked {
        "/tokens"
    } else {
        "/tokens?show_revoked=true"
    };
    let toggle_label = if show_revoked {
        "Hide revoked"
    } else {
        "Show revoked"
    };
    let mut headers = HeaderMap::new();
    if created.is_some() {
        headers.insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
    }

    Ok(view! {
        (headers)
        page_header(
            title: "API tokens",
            description: "Tokens authenticate the inference API. Each token has its own logging policy and usage.",
            <div class="flex flex-wrap items-center gap-2">
                if hidden_revoked > 0 || show_revoked {
                    <a
                        class=(button_variants(ButtonVariant::Outline, ButtonSize::Sm))
                        href=(toggle_href)
                    >
                        (toggle_label)
                    </a>
                }
                button(
                    variant: ButtonVariant::Primary,
                    size: ButtonSize::Sm,
                    attrs: attributes! { type="button" data-open="create-token" },
                    "Create token"
                )
            </div>
        )

        if let Some(created) = created {
            <section class="mb-4 rounded-xl border border-primary/40 bg-primary/5 p-6">
                <div class="flex items-start gap-3">
                    <span class="flex size-9 shrink-0 items-center justify-center rounded-lg bg-primary/10 text-primary">
                        icon::icon(data: feather::KEY, attrs: attributes! { class="size-4" })
                    </span>
                    <div class="min-w-0 flex-1">
                        <h2 class="font-semibold">"Token created"</h2>
                        <p class="mt-1 text-sm text-muted-foreground">
                            "Copy it now; it will not be shown again."
                        </p>
                        <div class="mt-3 flex flex-col gap-2 sm:flex-row sm:items-center">
                            <code class="code-block min-w-0 flex-1">(created.clone())</code>
                            button(
                                variant: ButtonVariant::Outline,
                                size: ButtonSize::Sm,
                                attrs: attributes! { type="button" data-copy=(created) },
                                icon::icon(data: feather::COPY, attrs: attributes! { class="size-3.5" })
                                "Copy"
                            )
                        </div>
                    </div>
                </div>
            </section>
        }

        <div class="grid grid-cols-2 gap-4 xl:grid-cols-4">
            stat_card(label: "Active tokens", value: active.to_string(), icon: Some(feather::KEY), hint: "Usable credentials")
            stat_card(label: "Requests", value: thousands(requests), icon: Some(feather::ACTIVITY), hint: "Across all tokens")
            stat_card(label: "Tokens", value: compact(total_tokens), icon: Some(feather::ZAP), hint: "Prompt and completion")
            stat_card(label: "Cost", value: money(cost), icon: Some(feather::DOLLAR_SIGN), hint: "Recorded spend")
        </div>

        <div class="mt-4">
            card(
                card_header(
                    card_title("Tokens")
                    card_description("Prefixes identify a token; the secret is only shown when it is created.")
                )
                if !had_tokens {
                    card_content(
                        <p class="py-6 text-center text-sm text-muted-foreground">
                            "No tokens yet. Create one above."
                        </p>
                    )
                } else if visible_tokens.is_empty() {
                    card_content(
                        <p class="py-6 text-center text-sm text-muted-foreground">
                            "No tokens match the current filter."
                        </p>
                    )
                } else {
                    table(
                        table_header(
                            table_row(
                                table_head("Token")
                                table_head("Logging")
                                table_head("Usage")
                                table_head("Last used")
                                table_head("Status")
                                table_head(attrs: attributes! { class="text-right" }, "")
                            )
                        )
                        table_body(
                            for token in visible_tokens {
                                table_row(
                                    attrs: attributes! { id=(format!("token-{}", token.record.id)) },
                                    table_cell(
                                        <div class="flex flex-col gap-0.5">
                                            <span class="font-medium">(token.record.name.clone())</span>
                                            <span class="font-mono text-xs text-muted-foreground">(token.record.prefix.clone())</span>
                                        </div>
                                    )
                                    table_cell(
                                        if token.record.revoked_at.is_none()
                                            && !token.record.expires_at.is_some_and(|expires| expires <= now)
                                        {
                                            logging_form(
                                                token_id: token.record.id,
                                                log_mode: token.record.log_mode.clone()
                                            )
                                        } else {
                                            badge(
                                                tone: log_mode_tone(&token.record.log_mode),
                                                (&token.record.log_mode)
                                            )
                                        }
                                    )
                                    table_cell(
                                        <div class="flex flex-col gap-0.5 text-xs">
                                            <span class="tabular-nums">(format!("{} requests", thousands(token.requests)))</span>
                                            <span class="text-muted-foreground tabular-nums">
                                                (format!("{} tokens · {}", compact(token.tokens), money(token.cost)))
                                            </span>
                                        </div>
                                    )
                                    table_cell(
                                        attrs: attributes! { class="text-muted-foreground" },
                                        (token.record.last_used_at.map(relative).unwrap_or_else(|| "never".to_string()))
                                    )
                                    table_cell(
                                        if token.record.revoked_at.is_some() {
                                            badge(tone: run_status_tone("revoked"), "revoked")
                                        } else if token.record.expires_at.is_some_and(|expires| expires <= now) {
                                            badge(tone: run_status_tone("expired"), "expired")
                                        } else {
                                            badge(tone: run_status_tone("active"), "active")
                                        }
                                    )
                                    table_cell(
                                        attrs: attributes! { class="text-right" },
                                        if token.record.revoked_at.is_none() {
                                            <form
                                                method="post"
                                                action="/tokens/revoke"
                                                data-confirm="Revoke this token? Requests using it will start failing."
                                            >
                                                <input type="hidden" name="id" value=(token.record.id.to_string())>
                                                button(
                                                    variant: ButtonVariant::Outline,
                                                    size: ButtonSize::Sm,
                                                    attrs: attributes! { type="submit" },
                                                    "Revoke"
                                                )
                                            </form>
                                        }
                                    )
                                )
                            }
                        )
                    )
                }
            )
        </div>

        modal(
            id: "create-token",
            title: "Create an API token",
            description: "Choose its logging policy, model access and lifetime.",
            auto_open: error.is_some(),
            if let Some(error) = error {
                <div class="mb-4 rounded-lg border border-destructive/40 bg-destructive/5 px-4 py-3 text-sm text-destructive">
                    (error)
                </div>
            }
            <form class="grid gap-4 sm:grid-cols-2" method="post" action="/tokens">
                <div>
                    <label class="label" for="token-name">"Name"</label>
                    <input class="input" id="token-name" name="name" placeholder="laptop" required=(true)>
                </div>
                <div>
                    <label class="label" for="token-log-mode">"Request logging"</label>
                    <select class="input" id="token-log-mode" name="log_mode">
                        <option value="metadata">"Metadata"</option>
                        <option value="bodies">"Metadata and bodies"</option>
                        <option value="off">"Off"</option>
                    </select>
                    <p class="hint">"Metadata stores timings and usage; bodies also stores redacted request and response JSON. Changes apply to new requests."</p>
                </div>
                <div>
                    <label class="label" for="token-allowed-models">"Allowed models"</label>
                    <input class="input" id="token-allowed-models" name="allowed_models" placeholder="gemma-2, qwen3">
                    <p class="hint">"Comma separated. Empty allows every model."</p>
                </div>
                <div>
                    <label class="label" for="token-expires-days">"Expires in days"</label>
                    <input class="input" id="token-expires-days" name="expires_days" type="number" min="1" placeholder="never">
                    <p class="hint">"Empty means the token never expires."</p>
                </div>
                <div class="sm:col-span-2">
                    button(variant: ButtonVariant::Primary, attrs: attributes! { type="submit" }, "Create token")
                </div>
            </form>
        )
    })
}
