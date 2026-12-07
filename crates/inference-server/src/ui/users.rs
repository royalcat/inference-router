//! Admin user management: roles and account status.

use serde::Deserialize;
use topcoat::Result;
use topcoat::context::{Cx, context, try_context};
use topcoat::router::content::Form;
use topcoat::router::error::{rewrite, see_other};
use topcoat::router::{Body, Method, page, route};
use topcoat::view::{View, attributes, view};
use uuid::Uuid;

use crate::manage::service::Actor;
use crate::sessions::{oops, require_admin};
use crate::ui::WebApp;
use crate::ui::components::{
    BadgeTone, ButtonSize, ButtonVariant, badge, button, card, card_content, card_description,
    card_header, card_title, page_header, stat_card, table, table_body, table_cell, table_head,
    table_header, table_row,
};
use crate::ui::icons::feather;
use crate::ui::{datetime, relative};

#[derive(Debug, Deserialize)]
pub struct RoleForm {
    id: Uuid,
    role: String,
}

#[derive(Debug, Deserialize)]
pub struct StatusForm {
    id: Uuid,
    disabled: String,
}

/// A user-form error carried back to the users page.
struct UserFormError(String);

/// Re-render the users page as a GET after a failed update.
fn show_users(error: UserFormError) -> Result<()> {
    Err(rewrite("/users", Body::empty())
        .method(Method::GET)
        .with(error)
        .into())
}

struct UserRow {
    id: Uuid,
    name: String,
    email: String,
    role: String,
    disabled: bool,
    created_at: time::OffsetDateTime,
    last_login_at: Option<time::OffsetDateTime>,
    is_self: bool,
}

#[page]
async fn page(cx: &Cx) -> Result<impl View> {
    let app = context::<WebApp>(cx);
    let current = require_admin(cx, &app.store).await?;
    let error = try_context::<UserFormError>(cx).map(|error| error.0.clone());
    let mut users = app.store.list_users().await.map_err(oops)?;
    users.sort_by(|left, right| left.email.cmp(&right.email));
    let total = users.len();
    let admins = users
        .iter()
        .filter(|user| user.role == "admin" && !user.disabled)
        .count();
    let disabled = users.iter().filter(|user| user.disabled).count();
    let rows = users
        .into_iter()
        .map(|user| UserRow {
            is_self: user.id == current.user_id,
            id: user.id,
            name: user.name,
            email: user.email,
            role: user.role,
            disabled: user.disabled,
            created_at: user.created_at,
            last_login_at: user.last_login_at,
        })
        .collect::<Vec<_>>();

    Ok(view! {
        page_header(
            title: "Users",
            description: "Accounts appear after their first OIDC sign-in or a one-time bootstrap link. Roles and status apply immediately."
        )

        if let Some(error) = error {
            <div class="mb-4 rounded-lg border border-destructive/40 bg-destructive/5 px-4 py-3 text-sm text-destructive">
                (error)
            </div>
        }

        <div class="grid gap-4 sm:grid-cols-3">
            stat_card(label: "Users", value: total.to_string(), icon: Some(feather::USERS))
            stat_card(
                label: "Administrators",
                value: admins.to_string(),
                icon: Some(feather::SHIELD),
                hint: "Active admin accounts"
            )
            stat_card(
                label: "Disabled",
                value: disabled.to_string(),
                icon: Some(feather::USER_X),
                hint: "Cannot sign in or call the API"
            )
        </div>

        <div class="mt-4">
            card(
                card_header(
                    card_title("Accounts")
                    card_description("Demote or disable an account to revoke its access. You cannot change your own account here.")
                )
                if rows.is_empty() {
                    card_content(
                        <p class="py-6 text-center text-sm text-muted-foreground">
                            "No users yet."
                        </p>
                    )
                } else {
                    table(
                        table_header(
                            table_row(
                                table_head("User")
                                table_head("Role")
                                table_head("Status")
                                table_head("Last login")
                                table_head("Created")
                            )
                        )
                        table_body(
                            for row in rows {
                                let user_id = row.id;
                                let next_disabled = if row.disabled { "false" } else { "true" };
                                table_row(
                                    table_cell(
                                        <div class="flex items-center gap-2">
                                            <div class="flex min-w-0 flex-col gap-0.5">
                                                <span class="truncate font-medium">(row.name.clone())</span>
                                                <span class="truncate text-xs text-muted-foreground">(row.email.clone())</span>
                                            </div>
                                            if row.is_self {
                                                badge(tone: BadgeTone::Info, "you")
                                            }
                                        </div>
                                    )
                                    table_cell(
                                        if row.is_self {
                                            badge(
                                                tone: if row.role == "admin" { BadgeTone::Info } else { BadgeTone::Outline },
                                                (row.role.clone())
                                            )
                                        } else {
                                            <form method="post" action="/users/role" class="flex items-center gap-2">
                                                <input type="hidden" name="id" value=(user_id.to_string())>
                                                <select class="input h-8 w-28 py-1 text-xs" name="role" aria-label="Role">
                                                    <option value="admin" selected=(row.role == "admin")>"admin"</option>
                                                    <option value="user" selected=(row.role != "admin")>"user"</option>
                                                </select>
                                                button(
                                                    variant: ButtonVariant::Outline,
                                                    size: ButtonSize::Sm,
                                                    attrs: attributes! { type="submit" },
                                                    "Save"
                                                )
                                            </form>
                                        }
                                    )
                                    table_cell(
                                        <div class="flex items-center gap-2">
                                            if row.disabled {
                                                badge(tone: BadgeTone::Error, "disabled")
                                            } else {
                                                badge(tone: BadgeTone::Success, "enabled")
                                            }
                                            if !row.is_self {
                                                <form
                                                    method="post"
                                                    action="/users/status"
                                                    data-confirm="Change this account's status? Disabled users are signed out and cannot call the API."
                                                >
                                                    <input type="hidden" name="id" value=(user_id.to_string())>
                                                    <input type="hidden" name="disabled" value=(next_disabled)>
                                                    button(
                                                        variant: ButtonVariant::Ghost,
                                                        size: ButtonSize::Sm,
                                                        attrs: attributes! { type="submit" },
                                                        if row.disabled { "Enable" } else { "Disable" }
                                                    )
                                                </form>
                                            }
                                        </div>
                                    )
                                    table_cell(
                                        attrs: attributes! { class="text-muted-foreground" },
                                        (row.last_login_at.map(relative).unwrap_or_else(|| "never".to_string()))
                                    )
                                    table_cell(
                                        attrs: attributes! { class="text-muted-foreground" },
                                        (datetime(row.created_at))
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

#[route(POST "/users/role")]
pub async fn update_role(cx: &Cx, Form(form): Form<RoleForm>) -> Result<()> {
    let app = context::<WebApp>(cx);
    let current = require_admin(cx, &app.store).await?;
    if form.id == current.user_id {
        return show_users(UserFormError(
            "You cannot change your own role.".to_string(),
        ));
    }
    match app
        .control
        .update_user(
            Actor::ui(Some(current.user_id)),
            form.id,
            Some(form.role),
            None,
        )
        .await
    {
        Ok(_) => Err(see_other("/users").into()),
        Err(error) => show_users(UserFormError(error.message)),
    }
}

#[route(POST "/users/status")]
pub async fn update_status(cx: &Cx, Form(form): Form<StatusForm>) -> Result<()> {
    let app = context::<WebApp>(cx);
    let current = require_admin(cx, &app.store).await?;
    if form.id == current.user_id {
        return show_users(UserFormError(
            "You cannot change your own account status.".to_string(),
        ));
    }
    match app
        .control
        .update_user(
            Actor::ui(Some(current.user_id)),
            form.id,
            None,
            Some(form.disabled == "true"),
        )
        .await
    {
        Ok(_) => Err(see_other("/users").into()),
        Err(error) => show_users(UserFormError(error.message)),
    }
}
