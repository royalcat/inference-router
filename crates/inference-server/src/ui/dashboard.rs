//! Dashboard: usage counters, top models and recent activity.

use time::OffsetDateTime;
use topcoat::Result;
use topcoat::context::{Cx, context};
use topcoat::router::page;
use topcoat::view::{View, attributes, view};

use crate::sessions::require;
use crate::store::UsageGroup;
use crate::ui::components::{
    ButtonSize, ButtonVariant, badge, button_variants, card, card_content, card_description,
    card_header, card_title, empty_state, http_status_tone, page_header, stat_card, table,
    table_body, table_cell, table_head, table_header, table_row,
};
use crate::ui::icons::feather;
use crate::ui::{WebApp, compact, millis, money, relative, thousands};

#[page("/")]
pub async fn page(cx: &Cx) -> Result<impl View> {
    let app = context::<WebApp>(cx);
    require(cx, &app.store).await?;
    let stats = app
        .store
        .dashboard_stats()
        .await
        .map_err(crate::sessions::oops)?;
    let since = OffsetDateTime::now_utc() - time::Duration::hours(24);
    let top_models = app
        .store
        .usage_summary(since, UsageGroup::Model, 5)
        .await
        .map_err(crate::sessions::oops)?;
    let max_requests = top_models
        .first()
        .map(|model| model.requests)
        .unwrap_or(1)
        .max(1);
    let activity = app
        .store
        .recent_requests(8)
        .await
        .map_err(crate::sessions::oops)?;

    Ok(view! {
        page_header(
            title: "Dashboard",
            description: "Gateway usage for the last 24 hours.",
            <a
                class=(button_variants(ButtonVariant::Outline, ButtonSize::Md))
                href="/requests"
            >
                "View requests"
            </a>
            <a
                class=(button_variants(ButtonVariant::Primary, ButtonSize::Md))
                href="/tokens#create-token"
            >
                "New token"
            </a>
        )

        <div class="grid grid-cols-2 gap-4 xl:grid-cols-4">
            stat_card(
                label: "Requests",
                value: thousands(stats.requests),
                icon: Some(feather::ACTIVITY),
                hint: "Across all tokens"
            )
            stat_card(
                label: "Tokens",
                value: compact(stats.tokens),
                icon: Some(feather::ZAP),
                hint: "Prompt and completion"
            )
            stat_card(
                label: "Cost",
                value: money(stats.cost),
                icon: Some(feather::DOLLAR_SIGN),
                hint: "Recorded spend"
            )
            stat_card(
                label: "Active tokens",
                value: thousands(stats.active_tokens),
                icon: Some(feather::KEY),
                hint: "Not revoked or expired"
            )
        </div>

        <div class="mt-4 grid gap-4 lg:grid-cols-[1.2fr_.8fr]">
            card(
                card_header(
                    card_title("Top models")
                    card_description("By requests over the last 24 hours.")
                )
                card_content(
                    if top_models.is_empty() {
                        <p class="py-6 text-center text-sm text-muted-foreground">
                            "No usage recorded in the last 24 hours."
                        </p>
                    } else {
                        <div class="space-y-4">
                            for model in &top_models {
                                <div>
                                    <div class="flex items-center justify-between gap-3">
                                        <span class="truncate font-mono text-xs">(model.key.clone())</span>
                                        <span class="shrink-0 text-xs text-muted-foreground tabular-nums">
                                            (thousands(model.requests))
                                        </span>
                                    </div>
                                    <div class="mt-1.5 h-1.5 w-full overflow-hidden rounded-full bg-foreground/10">
                                        <div
                                            class="h-full rounded-full bg-primary/80"
                                            style=(format!("width: {}%", model.requests * 100 / max_requests))
                                        ></div>
                                    </div>
                                    <div class="mt-1 flex items-center justify-between text-[11px] text-muted-foreground">
                                        <span>
                                            (format!("{} tokens", compact(model.prompt_tokens + model.completion_tokens)))
                                        </span>
                                        <span>(money(model.cost))</span>
                                    </div>
                                </div>
                            }
                        </div>
                    }
                )
            )
            card(
                card_header(
                    card_title("Catalog")
                    card_description("The enabled routing graph.")
                )
                card_content(
                    <dl class="grid grid-cols-2 gap-4">
                        <div>
                            <dt class="text-xs text-muted-foreground">"Virtual models"</dt>
                            <dd class="mt-1 text-2xl font-semibold tabular-nums">(stats.models)</dd>
                        </div>
                        <div>
                            <dt class="text-xs text-muted-foreground">"Users"</dt>
                            <dd class="mt-1 text-2xl font-semibold tabular-nums">(stats.users)</dd>
                        </div>
                        <div>
                            <dt class="text-xs text-muted-foreground">"Active tokens"</dt>
                            <dd class="mt-1 text-2xl font-semibold tabular-nums">(stats.active_tokens)</dd>
                        </div>
                        <div>
                            <dt class="text-xs text-muted-foreground">"Requests"</dt>
                            <dd class="mt-1 text-2xl font-semibold tabular-nums">(thousands(stats.requests))</dd>
                        </div>
                    </dl>
                    <div class="mt-5 border-t border-border pt-4">
                        <p class="text-xs text-muted-foreground">"API surfaces"</p>
                        <div class="mt-2 flex flex-wrap gap-1.5">
                            for surface in ["/v1", "/api/v1", "/api", "/mcp"] {
                                <span class="rounded-md border border-border px-2 py-0.5 font-mono text-[11px] text-muted-foreground">
                                    (surface)
                                </span>
                            }
                        </div>
                    </div>
                )
            )
        </div>

        if activity.is_empty() {
            <div class="mt-4">
                empty_state(
                    icon: Some(feather::INBOX),
                    title: "No requests yet",
                    description: "Create an API token, then make your first inference call.",
                    <a
                        class=(button_variants(ButtonVariant::Primary, ButtonSize::Sm))
                        href="/tokens"
                    >
                        "Create a token"
                    </a>
                )
            </div>
        } else {
            <div class="mt-4">
                card(
                    card_header(
                        <div class="flex items-start justify-between gap-4">
                            <div class="flex flex-col gap-1.5">
                                card_title("Recent requests")
                                card_description("The latest calls through the gateway.")
                            </div>
                            <a
                                class=(button_variants(ButtonVariant::Ghost, ButtonSize::Sm))
                                href="/requests"
                            >
                                "View all"
                            </a>
                        </div>
                    )
                    table(
                        table_header(
                            table_row(
                                table_head("Model")
                                table_head("Operation")
                                table_head("Status")
                                table_head(attrs: attributes! { class="text-right" }, "Tokens")
                                table_head(attrs: attributes! { class="text-right" }, "Latency")
                                table_head("When")
                            )
                        )
                        table_body(
                            for row in activity {
                                table_row(
                                    table_cell(<span class="font-mono text-xs">(row.model)</span>)
                                    table_cell(attrs: attributes! { class="text-muted-foreground" }, (row.operation))
                                    table_cell(badge(tone: http_status_tone(row.status), (row.status)))
                                    table_cell(
                                        attrs: attributes! { class="text-right tabular-nums" },
                                        (thousands(row.total_tokens as i64))
                                    )
                                    table_cell(
                                        attrs: attributes! { class="text-right tabular-nums" },
                                        (millis(row.latency_ms as i64))
                                    )
                                    table_cell(attrs: attributes! { class="text-muted-foreground" }, (relative(row.created_at)))
                                )
                            }
                        )
                    )
                )
            </div>
        }
    })
}
