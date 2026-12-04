//! Read-only settings overview.

use topcoat::Result;
use topcoat::context::{Cx, context};
use topcoat::router::page;
use topcoat::view::{View, view};

use crate::sessions::require;
use crate::ui::WebApp;

#[page]
async fn page(cx: &Cx) -> Result<impl View> {
    let app = context::<WebApp>(cx);
    require(cx, &app.store).await?;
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
                <h2 class="text-lg font-semibold">"Management surface"</h2>
                <p class="muted mt-2">"Users, tokens, providers and models are managed in this UI. A public management JSON API is a later task; the inference API is available under /v1."</p>
            </div>
        </section>

        <section class="card mt-6">
            <div class="card-body">
                <h2 class="text-lg font-semibold">"Request logging"</h2>
                <p class="muted mt-2">"Each API token chooses off, metadata, or metadata plus bodies. Usage counters are always recorded. Bodies are not captured yet; the column is reserved."</p>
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
