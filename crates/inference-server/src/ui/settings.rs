//! Runtime settings and management credentials.

use serde::Deserialize;
use time::OffsetDateTime;
use topcoat::Result;
use topcoat::context::{Cx, context};
use topcoat::router::content::{Form, Html};
use topcoat::router::error::redirect;
use topcoat::router::{page, route};
use topcoat::view::{View, view};
use uuid::Uuid;

use crate::manage::service::Actor;
use crate::manage::tokens::{SCOPE_READ, SCOPE_WRITE};
use crate::sessions::{oops, require_admin};
use crate::ui::datetime;
use crate::ui::{WebApp, page_error, render_html};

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

#[page]
async fn page(cx: &Cx) -> Result<impl View> {
    render(cx, None, None).await
}

#[route(POST "/settings/management-tokens")]
pub async fn create_management_token(
    cx: &Cx,
    Form(form): Form<CreateManagementTokenForm>,
) -> Result<Html<String>> {
    let app = context::<WebApp>(cx);
    let user = require_admin(cx, &app.store).await?;
    let name = form.name.trim();
    if name.is_empty() {
        return render_html(
            render(cx, None, Some("Token name is required.".to_string())).await?,
            cx,
        )
        .await;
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
    let created = match app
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
        Ok(created) => created,
        Err(error) => {
            return render_html(render(cx, None, Some(error.message)).await?, cx).await;
        }
    };
    render_html(render(cx, Some(created.plaintext), None).await?, cx).await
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
        .map_err(|error| page_error(&error.message))?;
    Err(redirect("/settings").into())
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
    let manage_url = format!("{public_url}/manage/v1");
    let mcp_url = format!("{public_url}/mcp");
    let tokens = app
        .control
        .list_management_tokens(None)
        .await
        .map_err(oops)?;

    Ok(view! {
        <h1 class="page-title">"Settings"</h1>
        <p class="page-subtitle">"Runtime configuration. Secrets are never rendered."</p>

        <section class="card mt-8">
            <div class="card-body">
                <h2 class="text-lg font-semibold">"Server"</h2>
                <dl class="mt-4 grid gap-3 text-sm sm:grid-cols-2">
                    <div><dt class="text-muted-foreground">"Bind"</dt><dd class="font-mono">(bind)</dd></div>
                    <div><dt class="text-muted-foreground">"Database"</dt><dd class="font-mono">(database)</dd></div>
                    <div><dt class="text-muted-foreground">"OIDC issuer"</dt><dd class="font-mono">(oidc)</dd></div>
                    <div><dt class="text-muted-foreground">"Bootstrap admins"</dt><dd class="font-mono">(admins)</dd></div>
                </dl>
            </div>
        </section>

        <section class="card mt-6">
            <div class="card-body">
                <h2 class="text-lg font-semibold">"Management API and MCP"</h2>
                <p class="muted mt-2">"Admin-only JSON control plane. Authenticate with an OIDC access token or a management token. Inference endpoints remain under /v1."</p>
                <dl class="mt-4 grid gap-3 text-sm sm:grid-cols-2">
                    <div><dt class="text-muted-foreground">"REST base"</dt><dd class="font-mono">(manage_url)</dd></div>
                    <div><dt class="text-muted-foreground">"MCP endpoint"</dt><dd class="font-mono">(mcp_url)</dd></div>
                </dl>

                if let Some(token) = created {
                    <div class="mt-4 rounded-md border border-border bg-card p-3">
                        <p class="text-sm font-medium">"Management token created. Copy it now; it is shown once."</p>
                        <pre class="mt-2 overflow-x-auto rounded bg-background p-2 font-mono text-xs">(token)</pre>
                    </div>
                }
                if let Some(error) = error {
                    <p class="mt-4 rounded-md border border-destructive/40 px-3 py-2 text-sm">(error)</p>
                }

                <form class="mt-6 grid gap-4 sm:grid-cols-2" method="post" action="/settings/management-tokens">
                    <div>
                        <label class="label" for="name">"Token name"</label>
                        <input class="input" id="name" name="name" placeholder="laptop-cli" required=(true)>
                    </div>
                    <div>
                        <label class="label" for="expires_days">"Expires in days (0 = never)"</label>
                        <input class="input" id="expires_days" name="expires_days" type="number" min="0" value="90">
                    </div>
                    <label class="sm:col-span-2"><input type="checkbox" name="read_only"> " read-only (no mutations)"</label>
                    <div class="sm:col-span-2">
                        <button class="btn btn-primary" type="submit">"Create management token"</button>
                    </div>
                </form>

                if tokens.is_empty() {
                    <p class="muted mt-6">"No management tokens yet."</p>
                } else {
                    <div class="mt-6 overflow-x-auto">
                        <table class="oc-table w-full text-sm">
                            <thead>
                                <tr class="text-left text-muted-foreground">
                                    <th class="py-2 pr-4">"Prefix"</th>
                                    <th class="py-2 pr-4">"Name"</th>
                                    <th class="py-2 pr-4">"Scopes"</th>
                                    <th class="py-2 pr-4">"Created"</th>
                                    <th class="py-2 pr-4">"Status"</th>
                                    <th class="py-2"></th>
                                </tr>
                            </thead>
                            <tbody>
                                for token in tokens {
                                    <tr class="border-t border-border">
                                        <td class="py-2 pr-4 font-mono">(token.prefix.clone())</td>
                                        <td class="py-2 pr-4">(token.name.clone())</td>
                                        <td class="py-2 pr-4 font-mono text-xs">(token.scopes.join(", "))</td>
                                        <td class="py-2 pr-4 text-muted-foreground">(datetime(token.created_at))</td>
                                        <td class="py-2 pr-4">
                                            if token.revoked_at.is_some() {
                                                "revoked"
                                            } else if token.expires_at.is_some_and(|value| value < OffsetDateTime::now_utc()) {
                                                "expired"
                                            } else {
                                                "active"
                                            }
                                        </td>
                                        <td class="py-2 text-right">
                                            if token.revoked_at.is_none() {
                                                <form method="post" action="/settings/management-tokens/revoke">
                                                    <input type="hidden" name="id" value=(token.id.to_string())>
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

        <section class="card mt-6">
            <div class="card-body">
                <h2 class="text-lg font-semibold">"Request logging"</h2>
                <p class="muted mt-2">"Each inference API token chooses off, metadata, or metadata plus bodies. Usage counters are always recorded."</p>
            </div>
        </section>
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
