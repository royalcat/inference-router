//! Request log explorer.

use tokio::sync::broadcast;
use topcoat::Result;
use topcoat::context::{Cx, context};
use topcoat::router::error::not_found;
use topcoat::router::{page, path_param};
use topcoat::runtime::{connected, connected_untracked};
use topcoat::view::{View, attributes, component, emit, live, view};
use uuid::Uuid;

use crate::live::LiveRequest;
use crate::sessions::{oops, require};
use crate::store::{RequestLogDetail, RequestLogRow};
use crate::ui::WebApp;
use crate::ui::components::{
    BadgeTone, ButtonSize, ButtonVariant, badge, button_variants, card, card_content,
    card_description, card_header, card_title, empty_state, http_status_tone, page_header,
    stat_card, table, table_body, table_cell, table_head, table_header, table_row,
};
use crate::ui::icons::feather;
use crate::ui::{compact, datetime, millis, money, relative, thousands};

path_param!(request_id: Uuid else not_found);

#[page]
async fn page(cx: &Cx) -> Result<impl View> {
    let app = context::<WebApp>(cx);
    let user = require(cx, &app.store).await?;
    let user_id = user.user_id;

    Ok(view! {
        page_header(
            title: "Requests",
            description: "Live: running requests appear immediately and become their log row when they finish. Request bodies are captured only when a token uses body logging."
        )

        (live! {
            let app = context::<WebApp>(cx);
            let store = app.store.clone();
            let live = app.live.clone();
            // Subscribe before the first query so a start or finish between
            // the query and the wait cannot be missed.
            let mut changed = live.subscribe();
            let mut logs = store.request_logs(user_id, 200).await.map_err(oops)?;
            loop {
                let active = live.snapshot(user_id);
                let token = emit! {
                    requests_section(logs: logs.clone(), active: active)
                }?;
                if !connected(cx) {
                    break Ok(token);
                }
                match changed.recv().await {
                    Ok(()) | Err(broadcast::error::RecvError::Lagged(_)) => {
                        logs = store.request_logs(user_id, 200).await.map_err(oops)?;
                    }
                    Err(broadcast::error::RecvError::Closed) => break Ok(token),
                }
            }
        })
    })
}

/// Stats and the request table, rendered both on the initial HTTP response and
/// on every live update.
#[component]
async fn requests_section(
    cx: &Cx,
    logs: Vec<RequestLogRow>,
    active: Vec<LiveRequest>,
) -> Result<impl View> {
    let total = logs.len();
    let errors = logs.iter().filter(|log| log.status >= 400).count();
    let average_latency = if logs.is_empty() {
        0
    } else {
        logs.iter().map(|log| log.latency_ms as i64).sum::<i64>() / logs.len() as i64
    };
    let window_tokens: i64 = logs.iter().map(|log| log.total_tokens as i64).sum();
    let live = connected_untracked(cx);

    Ok(view! {
        <div class="grid grid-cols-2 gap-4 xl:grid-cols-4">
            stat_card(label: "Window", value: thousands(total as i64), icon: Some(feather::LIST), hint: "Your latest 200 finished requests")
            stat_card(
                label: "Errors",
                value: thousands(errors as i64),
                icon: Some(feather::ALERT_TRIANGLE),
                hint: "Status 400 and above"
            )
            stat_card(label: "Avg latency", value: millis(average_latency), icon: Some(feather::CLOCK))
            stat_card(label: "Tokens", value: compact(window_tokens), icon: Some(feather::ZAP), hint: "Prompt and completion")
        </div>

        <div class="mt-4">
            if logs.is_empty() && active.is_empty() {
                empty_state(
                    icon: Some(feather::INBOX),
                    title: "No requests recorded yet",
                    description: "Calls through /v1, /api/v1 and /api appear here as soon as they start."
                )
            } else {
                card(
                    card_header(
                        <div class="flex flex-wrap items-center justify-between gap-2">
                            card_title("Recent activity")
                            <div class="flex flex-wrap items-center gap-2">
                                if live {
                                    badge(tone: BadgeTone::Success, "live")
                                } else {
                                    badge(tone: BadgeTone::Neutral, "connecting")
                                }
                                if !active.is_empty() {
                                    badge(tone: BadgeTone::Info, (format!("{} running", active.len())))
                                }
                            </div>
                        </div>
                        card_description("Newest first. Running rows update in place when the request finishes.")
                    )
                    table(
                        table_header(
                            table_row(
                                table_head("When")
                                table_head("Token")
                                table_head("Model")
                                table_head("Operation")
                                table_head("Status")
                                table_head(attrs: attributes! { class="text-right" }, "Tokens")
                                table_head(attrs: attributes! { class="text-right" }, "Latency")
                                table_head(attrs: attributes! { class="text-right" }, "First token")
                                table_head("Error")
                                table_head(attrs: attributes! { class="text-right" }, "")
                            )
                        )
                        table_body(
                            for request in &active {
                                table_row(
                                    attrs: attributes! { class="bg-foreground/[0.02]" },
                                    table_cell(
                                        attrs: attributes! { class="text-muted-foreground" },
                                        (relative(request.started_at))
                                    )
                                    table_cell(
                                        <span class="font-mono text-xs text-muted-foreground">
                                            (request.token_prefix.clone().unwrap_or_else(|| "-".to_string()))
                                        </span>
                                    )
                                    table_cell(<span class="font-mono text-xs">(request.model.clone())</span>)
                                    table_cell(
                                        attrs: attributes! { class="text-muted-foreground" },
                                        (request.operation.clone())
                                    )
                                    table_cell(badge(tone: BadgeTone::Info, "running"))
                                    table_cell(
                                        attrs: attributes! { class="text-right tabular-nums text-muted-foreground" },
                                        "-"
                                    )
                                    table_cell(
                                        attrs: attributes! { class="text-right tabular-nums" },
                                        <span class="inline-flex items-center justify-end gap-1.5">
                                            <span class="size-1.5 animate-pulse rounded-full bg-foreground/40"></span>
                                            <span data-elapsed-since=(request.started_unix_ms().to_string())>
                                                (millis(request.elapsed_ms()))
                                            </span>
                                        </span>
                                    )
                                    table_cell(
                                        attrs: attributes! { class="text-right tabular-nums text-muted-foreground" },
                                        "-"
                                    )
                                    table_cell("")
                                    table_cell("")
                                )
                            }
                            for log in logs {
                                table_row(
                                    table_cell(attrs: attributes! { class="text-muted-foreground" }, (relative(log.created_at)))
                                    table_cell(
                                        <span class="font-mono text-xs text-muted-foreground">
                                            (log.token_prefix.clone().unwrap_or_else(|| "-".to_string()))
                                        </span>
                                    )
                                    table_cell(<span class="font-mono text-xs">(log.model.clone())</span>)
                                    table_cell(attrs: attributes! { class="text-muted-foreground" }, (log.operation.clone()))
                                    table_cell(badge(tone: http_status_tone(log.status), (log.status)))
                                    table_cell(
                                        attrs: attributes! { class="text-right tabular-nums" },
                                        (thousands(log.total_tokens as i64))
                                    )
                                    table_cell(
                                        attrs: attributes! { class="text-right tabular-nums" },
                                        (millis(log.latency_ms as i64))
                                    )
                                    table_cell(
                                        attrs: attributes! { class="text-right tabular-nums" },
                                        (log.first_token_ms.map(|value| millis(value as i64)).unwrap_or_else(|| "-".to_string()))
                                    )
                                    table_cell(
                                        <span
                                            class="block max-w-[16rem] truncate text-xs text-destructive"
                                            title=(log.error_message.clone().unwrap_or_default())
                                        >
                                            (log.error_message.clone().unwrap_or_default())
                                        </span>
                                    )
                                    table_cell(
                                        attrs: attributes! { class="text-right" },
                                        <div class="flex items-center justify-end gap-2">
                                            if log.has_bodies {
                                                badge(tone: BadgeTone::Warning, "bodies")
                                            }
                                            <a
                                                class=(button_variants(ButtonVariant::Outline, ButtonSize::Sm))
                                                href=(format!("/requests/{}", log.id))
                                            >
                                                "Inspect"
                                            </a>
                                        </div>
                                    )
                                )
                            }
                        )
                    )
                )
            }
        </div>
    })
}

#[page("/requests/{request_id}")]
pub async fn detail(cx: &Cx) -> Result<impl View> {
    let app = context::<WebApp>(cx);
    let user = require(cx, &app.store).await?;
    let id = *request_id(cx)?;
    let detail = app
        .store
        .request_log(id)
        .await
        .map_err(oops)?
        .filter(|detail| detail.record.user_id == Some(user.user_id))
        .ok_or_else(not_found)?;
    let RequestLogDetail {
        record,
        token_prefix,
    } = detail;
    let request_body = record.request_body.as_ref().map(pretty_body);
    let response_body = record.response_body.as_ref().map(pretty_body);
    let status = record.status;
    let short_id: String = record.request_id.chars().take(8).collect();

    Ok(view! {
        page_header(
            title: format!("Request {short_id}"),
            description: format!("{} · {} · {}", datetime(record.created_at), record.operation, status),
            <a
                class=(button_variants(ButtonVariant::Outline, ButtonSize::Sm))
                href="/requests"
            >
                "Back to requests"
            </a>
        )

        <div class="mb-4 flex flex-wrap items-center gap-2">
            badge(tone: http_status_tone(status), (status))
            if record.cancelled {
                badge(tone: BadgeTone::Neutral, "cancelled")
            }
            <span class="text-sm text-muted-foreground">(relative(record.created_at))</span>
        </div>

        <div class="grid grid-cols-2 gap-4 xl:grid-cols-4">
            stat_card(label: "Latency", value: millis(record.latency_ms), icon: Some(feather::CLOCK))
            stat_card(
                label: "First token",
                value: record.first_token_ms.map(millis).unwrap_or_else(|| "-".to_string()),
                icon: Some(feather::ZAP)
            )
            stat_card(
                label: "Tokens",
                value: thousands(record.total_tokens as i64),
                icon: Some(feather::ACTIVITY),
                hint: format!("{} prompt · {} completion", thousands(record.prompt_tokens as i64), thousands(record.completion_tokens as i64))
            )
            stat_card(label: "Cost", value: money(record.cost.unwrap_or(0.0)), icon: Some(feather::DOLLAR_SIGN))
        </div>

        <div class="mt-4 grid gap-4 lg:grid-cols-2">
            card(
                card_header(
                    card_title("Request")
                    card_description("Identity and routing.")
                )
                card_content(
                    <dl>
                        meta_row(label: "Request id", value: record.request_id.clone())
                        meta_row(label: "Token", value: token_prefix.unwrap_or_else(|| "-".to_string()))
                        meta_row(label: "Model", value: record.model.clone())
                        meta_row(
                            label: "Provider",
                            value: record.provider.clone().unwrap_or_else(|| "-".to_string())
                        )
                        meta_row(
                            label: "Deployment",
                            value: record.deployment_id.map(|id| id.to_string()).unwrap_or_else(|| "-".to_string())
                        )
                        meta_row(label: "Operation", value: record.operation.clone())
                    </dl>
                )
            )
            card(
                card_header(
                    card_title("Timing and usage")
                    card_description("Recorded by the observer when the call finished.")
                )
                card_content(
                    <dl>
                        meta_row(label: "Latency", value: millis(record.latency_ms))
                        meta_row(
                            label: "First token",
                            value: record.first_token_ms.map(millis).unwrap_or_else(|| "-".to_string())
                        )
                        meta_row(label: "Prompt tokens", value: thousands(record.prompt_tokens as i64))
                        meta_row(label: "Completion tokens", value: thousands(record.completion_tokens as i64))
                        meta_row(label: "Total tokens", value: thousands(record.total_tokens as i64))
                        meta_row(label: "Cost", value: money(record.cost.unwrap_or(0.0)))
                        meta_row(label: "Error kind", value: record.error_kind.clone().unwrap_or_else(|| "-".to_string()))
                        meta_row(label: "Error", value: record.error_message.clone().unwrap_or_else(|| "-".to_string()))
                    </dl>
                )
            )
        </div>

        <div class="mt-4 space-y-4">
            body_card(
                title: "Request body",
                description: "Redacted before storage and capped for display. Visible only to the token owner.",
                body: request_body
            )
            body_card(
                title: "Response body",
                description: "Canonical response including content, reasoning and tool calls. Capped for display.",
                body: response_body
            )
        </div>
    })
}

/// One metadata row inside a definition list.
#[component]
async fn meta_row(cx: &Cx, #[into] label: String, #[into] value: String) -> Result<impl View> {
    Ok(view! {
        <div class="flex items-start justify-between gap-4 border-b border-border py-2 last:border-0">
            <dt class="text-sm text-muted-foreground">(label)</dt>
            <dd
                class="max-w-[24rem] truncate text-right font-mono text-xs"
                title=(value.clone())
            >
                (value)
            </dd>
        </div>
    })
}

/// A panel for one stored JSON body.
#[component]
async fn body_card(
    cx: &Cx,
    #[into] title: String,
    #[into] description: String,
    body: Option<String>,
) -> Result<impl View> {
    Ok(view! {
        <section class="rounded-xl border border-border bg-card">
            <div class="border-b border-border px-6 py-4">
                <p class="font-semibold">(title)</p>
                <p class="mt-0.5 text-xs text-muted-foreground">(description)</p>
            </div>
            <div class="p-6">
                if let Some(body) = body {
                    <pre class="code-block max-h-[32rem] overflow-auto whitespace-pre-wrap break-words">(body)</pre>
                } else {
                    <p class="text-sm text-muted-foreground">
                        "No body was stored. The token may have used metadata logging, the call may have failed before capture, or the body was empty."
                    </p>
                }
            </div>
        </section>
    })
}

/// Pretty-print a stored JSON body with a display cap.
fn pretty_body(value: &serde_json::Value) -> String {
    const LIMIT: usize = 256 * 1024;
    let text = serde_json::to_string_pretty(value).unwrap_or_else(|_| value.to_string());
    if text.len() <= LIMIT {
        return text;
    }
    let mut truncated: String = text.chars().take(LIMIT).collect();
    truncated.push_str(&format!(
        "\n… [display truncated; {} bytes total]",
        text.len()
    ));
    truncated
}
