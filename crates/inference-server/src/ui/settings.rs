//! Runtime settings and management credentials.

use serde::Deserialize;
use time::OffsetDateTime;
use topcoat::Result;
use topcoat::context::{Cx, context, try_context};
use topcoat::icon;
use topcoat::router::content::Form;
use topcoat::router::error::{rewrite, see_other};
use topcoat::router::{Body, HeaderMap, HeaderValue, Method, header, page, route};
use topcoat::view::{View, attributes, component, view};
use uuid::Uuid;

use crate::manage::service::Actor;
use crate::manage::tokens::{SCOPE_READ, SCOPE_WRITE};
use crate::sessions::{oops, require_admin};
use crate::ui::components::{
    BadgeTone, ButtonSize, ButtonVariant, badge, button, card, card_content, card_description,
    card_header, card_title, page_header, run_status_tone, table, table_body, table_cell,
    table_head, table_header, table_row,
};
use crate::ui::icons::feather;
use crate::ui::{WebApp, datetime, manage_error};

#[derive(Debug, Deserialize)]
pub struct CreateManagementTokenForm {
    name: String,
    #[serde(default)]
    read_only: Option<String>,
    #[serde(default)]
    expires_days: Option<i64>,
}

#[derive(Debug, Deserialize)]
pub struct RevokeManagementTokenForm {
    id: Uuid,
}

/// One-time plaintext management token carried to the settings page.
struct CreatedManagementToken(String);

/// A management-token form error carried to the settings page.
struct ManagementTokenFormError(String);

/// Re-render the settings page as a GET after a form submission.
fn show_settings<T: std::any::Any + Send + Sync>(value: T) -> Result<()> {
    Err(rewrite("/settings", Body::empty())
        .method(Method::GET)
        .with(value)
        .into())
}

/// A labelled, copyable URL row.
#[component]
async fn endpoint_row(cx: &Cx, #[into] label: String, #[into] value: String) -> Result<impl View> {
    Ok(view! {
        <div class="flex items-center justify-between gap-3 rounded-lg border border-border px-3 py-2">
            <div class="min-w-0">
                <p class="text-xs text-muted-foreground">(label)</p>
                <p class="truncate font-mono text-xs">(value.clone())</p>
            </div>
            <button
                type="button"
                title="Copy"
                aria-label="Copy"
                data-copy=(value)
                class="inline-flex size-8 shrink-0 items-center justify-center rounded-md text-muted-foreground transition-colors hover:bg-foreground/5 hover:text-foreground focus-visible:ring-2 focus-visible:ring-ring focus-visible:outline-none"
            >
                icon::icon(data: feather::COPY, attrs: attributes! { class="size-4" })
            </button>
        </div>
    })
}

#[page]
async fn page(cx: &Cx) -> Result<impl View> {
    let created = try_context::<CreatedManagementToken>(cx).map(|token| token.0.clone());
    let error = try_context::<ManagementTokenFormError>(cx).map(|error| error.0.clone());
    render(cx, created, error).await
}

#[route(POST "/settings/management-tokens")]
pub async fn create_management_token(
    cx: &Cx,
    Form(form): Form<CreateManagementTokenForm>,
) -> Result<()> {
    let app = context::<WebApp>(cx);
    let user = require_admin(cx, &app.store).await?;
    let name = form.name.trim();
    if name.is_empty() {
        return show_settings(ManagementTokenFormError(
            "Token name is required.".to_string(),
        ));
    }
    let scopes = if form.read_only.is_some() {
        vec![SCOPE_READ.to_string()]
    } else {
        vec![SCOPE_READ.to_string(), SCOPE_WRITE.to_string()]
    };
    let expires_at = match form.expires_days.unwrap_or(90) {
        0 => None,
        days => Some(OffsetDateTime::now_utc() + time::Duration::days(days.max(1))),
    };
    match app
        .control
        .create_management_token(
            Actor::ui(Some(user.user_id)),
            user.user_id,
            name,
            scopes,
            expires_at,
        )
        .await
    {
        Ok(created) => show_settings(CreatedManagementToken(created.plaintext)),
        Err(error) => show_settings(ManagementTokenFormError(error.message)),
    }
}

#[route(POST "/settings/management-tokens/revoke")]
pub async fn revoke_management_token(
    cx: &Cx,
    Form(form): Form<RevokeManagementTokenForm>,
) -> Result<()> {
    let app = context::<WebApp>(cx);
    let user = require_admin(cx, &app.store).await?;
    app.control
        .revoke_management_token(Actor::ui(Some(user.user_id)), form.id)
        .await
        .map_err(manage_error)?;
    Err(see_other("/settings").into())
}

async fn render(cx: &Cx, created: Option<String>, error: Option<String>) -> Result<impl View> {
    let app = context::<WebApp>(cx);
    let _user = require_admin(cx, &app.store).await?;
    let oidc = app
        .config
        .oidc
        .as_ref()
        .map(|oidc| oidc.issuer.clone())
        .unwrap_or_else(|| "disabled".to_string());
    let admins = if app.config.admin_emails.is_empty() {
        "-".to_string()
    } else {
        app.config.admin_emails.join(", ")
    };
    let database = redact_url(&app.config.database_url);
    let bind = app.config.bind.to_string();
    let public_url = app.config.effective_public_url();
    let inference_url = format!("{public_url}/v1");
    let manage_url = format!("{public_url}/manage/v1");
    let mcp_url = format!("{public_url}/mcp");
    let tokens = app
        .control
        .list_management_tokens(None)
        .await
        .map_err(oops)?;
    let now = OffsetDateTime::now_utc();
    let mut headers = HeaderMap::new();
    if created.is_some() {
        headers.insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
    }

    Ok(view! {
        (headers)
        page_header(
            title: "Settings",
            description: "Runtime configuration. Secrets are never rendered."
        )

        if let Some(error) = error {
            <div class="mb-4 rounded-lg border border-destructive/40 bg-destructive/5 px-4 py-3 text-sm text-destructive">
                (error)
            </div>
        }
        if let Some(created) = created {
            <section class="mb-4 rounded-xl border border-primary/40 bg-primary/5 p-6">
                <div class="flex items-start gap-3">
                    <span class="flex size-9 shrink-0 items-center justify-center rounded-lg bg-primary/10 text-primary">
                        icon::icon(data: feather::TERMINAL, attrs: attributes! { class="size-4" })
                    </span>
                    <div class="min-w-0 flex-1">
                        <h2 class="font-semibold">"Management token created"</h2>
                        <p class="mt-1 text-sm text-muted-foreground">
                            "Copy it now; it is shown once."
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

        <div class="grid gap-4 lg:grid-cols-2">
            card(
                card_header(
                    card_title("Server")
                    card_description("Read-only runtime identity.")
                )
                card_content(
                    <dl class="space-y-3 text-sm">
                        <div class="flex items-start justify-between gap-4">
                            <dt class="text-muted-foreground">"Bind"</dt>
                            <dd class="text-right font-mono text-xs">(bind)</dd>
                        </div>
                        <div class="flex items-start justify-between gap-4">
                            <dt class="text-muted-foreground">"Database"</dt>
                            <dd class="text-right font-mono text-xs">(database)</dd>
                        </div>
                        <div class="flex items-start justify-between gap-4">
                            <dt class="text-muted-foreground">"OIDC issuer"</dt>
                            <dd class="max-w-[16rem] truncate text-right font-mono text-xs" title=(oidc.clone())>(oidc)</dd>
                        </div>
                        <div class="flex items-start justify-between gap-4">
                            <dt class="text-muted-foreground">"Bootstrap admins"</dt>
                            <dd class="max-w-[16rem] truncate text-right font-mono text-xs" title=(admins.clone())>(admins)</dd>
                        </div>
                    </dl>
                )
            )
            card(
                card_header(
                    card_title("Endpoints")
                    card_description("Public surfaces for clients and automation.")
                )
                card_content(
                    <div class="space-y-2">
                        endpoint_row(label: "Inference API", value: inference_url)
                        endpoint_row(label: "Management REST", value: manage_url)
                        endpoint_row(label: "MCP", value: mcp_url)
                    </div>
                )
            )
        </div>

        <div class="mt-4">
            card(
                card_header(
                    <div class="flex flex-col gap-1.5">
                        card_title("Management tokens")
                        card_description("Admin-only credentials for /manage/v1 and /mcp. Inference tokens are managed separately.")
                    </div>
                )
                card_content(
                    <details class="rounded-lg border border-border">
                        <summary class="flex cursor-pointer list-none items-center justify-between gap-3 px-4 py-3 text-sm font-medium focus-visible:ring-2 focus-visible:ring-ring focus-visible:outline-none [&::-webkit-details-marker]:hidden">
                            <span class="flex items-center gap-2">
                                icon::icon(data: feather::PLUS, attrs: attributes! { class="size-4 text-muted-foreground" })
                                "Create a management token"
                            </span>
                            <span class="text-xs text-muted-foreground">"Read or read + write"</span>
                        </summary>
                        <div class="border-t border-border px-4 py-4">
                            <form class="grid gap-4 sm:grid-cols-2" method="post" action="/settings/management-tokens">
                                <div>
                                    <label class="label" for="name">"Token name"</label>
                                    <input class="input" id="name" name="name" placeholder="laptop-cli" required=(true)>
                                </div>
                                <div>
                                    <label class="label" for="expires_days">"Expires in days"</label>
                                    <input class="input" id="expires_days" name="expires_days" type="number" min="0" value="90">
                                    <p class="hint">"0 means the token never expires."</p>
                                </div>
                                <label class="flex items-center gap-2 text-sm sm:col-span-2">
                                    <input class="checkbox" type="checkbox" name="read_only">
                                    "Read-only (no mutations)"
                                </label>
                                <div class="sm:col-span-2">
                                    button(
                                        variant: ButtonVariant::Primary,
                                        attrs: attributes! { type="submit" },
                                        "Create management token"
                                    )
                                </div>
                            </form>
                        </div>
                    </details>
                )
                if tokens.is_empty() {
                    card_content(
                        <p class="py-2 text-center text-sm text-muted-foreground">
                            "No management tokens yet."
                        </p>
                    )
                } else {
                    table(
                        table_header(
                            table_row(
                                table_head("Token")
                                table_head("Scopes")
                                table_head("Created")
                                table_head("Status")
                                table_head(attrs: attributes! { class="text-right" }, "")
                            )
                        )
                        table_body(
                            for token in tokens {
                                table_row(
                                    table_cell(
                                        <div class="flex flex-col gap-0.5">
                                            <span class="font-medium">(token.name.clone())</span>
                                            <span class="font-mono text-xs text-muted-foreground">(token.prefix.clone())</span>
                                        </div>
                                    )
                                    table_cell(
                                        <div class="flex flex-wrap gap-1">
                                            for scope in &token.scopes {
                                                badge(
                                                    tone: if scope.as_str() == SCOPE_WRITE { BadgeTone::Info } else { BadgeTone::Outline },
                                                    (scope.clone())
                                                )
                                            }
                                        </div>
                                    )
                                    table_cell(attrs: attributes! { class="text-muted-foreground" }, (datetime(token.created_at)))
                                    table_cell(
                                        if token.revoked_at.is_some() {
                                            badge(tone: run_status_tone("revoked"), "revoked")
                                        } else if token.expires_at.is_some_and(|expires| expires < now) {
                                            badge(tone: run_status_tone("expired"), "expired")
                                        } else {
                                            badge(tone: run_status_tone("active"), "active")
                                        }
                                    )
                                    table_cell(
                                        attrs: attributes! { class="text-right" },
                                        if token.revoked_at.is_none() {
                                            <form
                                                method="post"
                                                action="/settings/management-tokens/revoke"
                                                data-confirm="Revoke this management token?"
                                            >
                                                <input type="hidden" name="id" value=(token.id.to_string())>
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

        card(
            attrs: attributes! { class="mt-4" },
            card_header(
                card_title("Request logging")
                card_description("Each inference API token chooses one policy. Usage counters are always recorded.")
            )
            card_content(
                <div class="grid gap-3 sm:grid-cols-3">
                    <div class="rounded-lg border border-border p-4">
                        badge(tone: BadgeTone::Neutral, "off")
                        <p class="mt-2 text-sm font-medium">"No request metadata"</p>
                        <p class="mt-1 text-xs text-muted-foreground">"Only aggregate usage counters are kept."</p>
                    </div>
                    <div class="rounded-lg border border-border p-4">
                        badge(tone: BadgeTone::Info, "metadata")
                        <p class="mt-2 text-sm font-medium">"Metadata"</p>
                        <p class="mt-1 text-xs text-muted-foreground">"Model, operation, status, latency and token counts."</p>
                    </div>
                    <div class="rounded-lg border border-border p-4">
                        badge(tone: BadgeTone::Warning, "bodies")
                        <p class="mt-2 text-sm font-medium">"Metadata and bodies"</p>
                        <p class="mt-1 text-xs text-muted-foreground">"Adds prompts and responses, with long strings redacted."</p>
                    </div>
                </div>
            )
        )
    })
}

fn redact_url(value: &str) -> String {
    // Print the scheme, host and database, but never the password.
    let Some((scheme, rest)) = value.split_once("://") else {
        return value.to_string();
    };
    let Some((authority, database)) = rest.rsplit_once('/') else {
        return value.to_string();
    };
    let host = authority
        .rsplit_once('@')
        .map(|(_, host)| host)
        .unwrap_or(authority);
    format!("{scheme}://{host}/{database}")
}
