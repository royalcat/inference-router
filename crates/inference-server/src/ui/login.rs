//! Sign-in and sign-out.

use topcoat::Result;
use topcoat::context::{Cx, context};
use topcoat::icon;
use topcoat::router::content::Html;
use topcoat::router::error::see_other;
use topcoat::router::{page, query_params, route};
use topcoat::view::{View, attributes, class, view};

use crate::bootstrap;
use crate::sessions::{self, current};
use crate::ui::components::{
    ButtonSize, ButtonVariant, button, button_variants, card, card_content,
};
use crate::ui::icons::feather;
use crate::ui::{WebApp, page_error, render_html};

const BOOTSTRAP_COMMAND: &str = "inference-router admin bootstrap --email you@example.com";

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
        return Err(see_other("/").into());
    }
    let sso = app.oidc.is_some();
    Ok(view! {
        <section>
            card(
                card_content(
                    <div class="flex flex-col">
                        <span class="flex size-10 items-center justify-center rounded-lg bg-foreground/5">
                            icon::icon(data: feather::KEY, attrs: attributes! { class="size-5 text-muted-foreground" })
                        </span>
                        <h1 class="mt-4 text-xl font-semibold tracking-tight">"Sign in"</h1>
                        <p class="mt-1 text-sm text-muted-foreground">
                            "Continue with your organisation identity provider."
                        </p>
                        if sso {
                            <a
                                class=(class!(
                                    button_variants(ButtonVariant::Primary, ButtonSize::Md),
                                    "mt-6 w-full",
                                ))
                                href="/auth/oidc/start"
                            >
                                "Continue with SSO"
                            </a>
                        } else {
                            <div class="mt-6 rounded-lg border border-border bg-foreground/5 p-4">
                                <p class="text-sm font-medium">"SSO is not configured"</p>
                                <p class="mt-1 text-xs text-muted-foreground">
                                    "Set the INFERENCE_OIDC_* variables, or bootstrap an admin locally:"
                                </p>
                                <div class="mt-3 space-y-2">
                                    <code class="code-block block whitespace-pre-wrap text-[11px]">(BOOTSTRAP_COMMAND)</code>
                                    button(
                                        variant: ButtonVariant::Outline,
                                        size: ButtonSize::Sm,
                                        attrs: attributes! { type="button" data-copy=(BOOTSTRAP_COMMAND) class="w-full sm:w-auto" },
                                        icon::icon(data: feather::COPY, attrs: attributes! { class="size-3.5" })
                                        "Copy"
                                    )
                                </div>
                            </div>
                        }
                        <p class="mt-6 text-xs text-muted-foreground">
                            "Bootstrap links are single-use and expire after 30 minutes."
                        </p>
                    </div>
                )
            )
        </section>
    })
}

#[route(GET "/login/bootstrap")]
pub async fn bootstrap_login(cx: &Cx) -> Result<Html<String>> {
    let app = context::<WebApp>(cx);
    let query = query_params::<BootstrapQuery>(cx)?;
    let Some(token) = query.token.as_deref().filter(|value| !value.is_empty()) else {
        return render_html(
            view! {
                <p class="text-sm text-muted-foreground">
                    "This bootstrap link is missing its token."
                </p>
            },
            cx,
        )
        .await;
    };
    let Some(user_id) = bootstrap::consume(&app.store, token)
        .await
        .map_err(crate::sessions::oops)?
    else {
        return render_html(
            view! {
                <p class="text-sm text-muted-foreground">
                    "This bootstrap link is invalid or has expired."
                </p>
            },
            cx,
        )
        .await;
    };
    sessions::start(cx, &app.store, user_id).await?;
    Err(see_other("/").into())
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
    Err(see_other(url.as_str()).into())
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
        return Err(see_other(target).into());
    }

    let message = failure.unwrap_or_else(|| "Sign-in failed.".to_string());
    render_html(
        view! {
            <section>
                card(
                    card_content(
                        <div class="flex flex-col">
                            <span class="flex size-10 items-center justify-center rounded-lg bg-destructive/10 text-destructive">
                                icon::icon(data: feather::ALERT_TRIANGLE, attrs: attributes! { class="size-5" })
                            </span>
                            <h1 class="mt-4 text-xl font-semibold tracking-tight">"Sign-in failed"</h1>
                            <p class="mt-1 text-sm text-muted-foreground">(message)</p>
                            <a
                                class=(class!(
                                    button_variants(ButtonVariant::Outline, ButtonSize::Md),
                                    "mt-6 w-full",
                                ))
                                href="/login"
                            >
                                "Back to sign in"
                            </a>
                        </div>
                    )
                )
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
    Err(see_other("/login").into())
}
