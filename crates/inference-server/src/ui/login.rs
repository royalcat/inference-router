//! Sign-in and sign-out.

use topcoat::Result;
use topcoat::context::{Cx, context};
use topcoat::router::content::Html;
use topcoat::router::error::redirect;
use topcoat::router::{page, query_params, route};
use topcoat::view::{View, view};

use crate::bootstrap;
use crate::sessions::{self, current};
use crate::ui::{WebApp, page_error, render_html};

#[query_params(error = bad_request)]
pub struct BootstrapQuery {
    pub token: Option<String>,
}

#[query_params(error = bad_request)]
pub struct CallbackQuery {
    pub code: Option<String>,
    pub state: Option<String>,
    pub error: Option<String>,
    pub error_description: Option<String>,
}

#[page]
async fn page(cx: &Cx) -> Result<impl View> {
    let app = context::<WebApp>(cx);
    if current(cx, &app.store).await?.is_some() {
        return Err(redirect("/").into());
    }
    let sso = app.oidc.is_some();
    Ok(view! {
        <section class="mx-auto max-w-md">
            <h1 class="page-title">"Sign in"</h1>
            <p class="page-subtitle">"Use your organisation identity provider."</p>
            if sso {
                <a class="btn btn-primary mt-6 w-full" href="/auth/oidc/start">"Continue with SSO"</a>
            } else {
                <div class="mt-6 rounded-md border border-border bg-card px-3 py-2 text-sm">
                    <p>"SSO is not configured. Set the INFERENCE_OIDC_* variables, or bootstrap an admin locally:"</p>
                    <pre class="mt-2 overflow-x-auto rounded bg-background p-2 font-mono text-xs">"inference-router admin bootstrap --email you@example.com"</pre>
                </div>
            }
        </section>
    })
}

#[route(GET "/login/bootstrap")]
pub async fn bootstrap_login(cx: &Cx) -> Result<Html<String>> {
    let app = context::<WebApp>(cx);
    let query = query_params::<BootstrapQuery>(cx)?;
    let Some(token) = query.token.as_deref().filter(|value| !value.is_empty()) else {
        return render_html(
            view! { <p>"This bootstrap link is missing its token."</p> },
            cx,
        )
        .await;
    };
    let Some(user_id) = bootstrap::consume(&app.store, token)
        .await
        .map_err(crate::sessions::oops)?
    else {
        return render_html(
            view! { <p>"This bootstrap link is invalid or has expired."</p> },
            cx,
        )
        .await;
    };
    sessions::start(cx, &app.store, user_id).await?;
    Err(redirect("/").into())
}

#[route(GET "/auth/oidc/start")]
pub async fn oidc_start(cx: &Cx) -> Result<()> {
    let app = context::<WebApp>(cx);
    let Some(oidc) = &app.oidc else {
        return Err(page_error("SSO is not configured"));
    };
    let url = oidc
        .begin(&app.store, "/")
        .await
        .map_err(|error| page_error(&error.to_string()))?;
    Err(redirect(url.as_str()).into())
}

#[route(GET "/auth/oidc/callback")]
pub async fn oidc_callback(cx: &Cx) -> Result<Html<String>> {
    let app = context::<WebApp>(cx);
    let query = query_params::<CallbackQuery>(cx)?;
    let result: std::result::Result<(uuid::Uuid, String), String> = async {
        if let Some(error) = query.error.clone() {
            let detail = query
                .error_description
                .clone()
                .unwrap_or_else(|| "the identity provider refused the sign-in".to_string());
            return Err(format!("{error}: {detail}"));
        }
        let oidc = app
            .oidc
            .as_ref()
            .ok_or_else(|| "SSO is not configured.".to_string())?;
        let code = query
            .code
            .as_deref()
            .ok_or_else(|| "The identity provider returned no authorization code.".to_string())?;
        let state = query
            .state
            .as_deref()
            .ok_or_else(|| "The identity provider returned no state.".to_string())?;
        oidc.finish(&app.store, code, state)
            .await
            .map_err(|error| error.to_string())
    }
    .await;
    let mut target = None;
    let failure = match result {
        Ok((user_id, redirect_to)) => {
            sessions::start(cx, &app.store, user_id).await?;
            target = Some(redirect_to);
            None
        }
        Err(message) => Some(message),
    };
    if let Some(target) = target {
        return Err(redirect(target).into());
    }

    let message = failure.unwrap_or_else(|| "Sign-in failed.".to_string());
    render_html(
        view! {
            <section class="mx-auto max-w-md">
                <h1 class="page-title">"Sign-in failed"</h1>
                <p class="page-subtitle">(message)</p>
                <a class="btn btn-outline mt-6" href="/login">"Back to sign in"</a>
            </section>
        },
        cx,
    )
    .await
}

#[route(POST "/logout")]
pub async fn logout(cx: &Cx) -> Result<()> {
    let app = context::<WebApp>(cx);
    sessions::stop(cx, &app.store).await?;
    Err(redirect("/login").into())
}
