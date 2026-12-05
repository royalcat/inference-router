//! Request log explorer.

use topcoat::Result;
use topcoat::context::{Cx, context};
use topcoat::router::error::not_found;
use topcoat::router::{page, path_param};
use topcoat::view::{View, attributes, component, view};
use uuid::Uuid;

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
    let logs: Vec<RequestLogRow> = app
        .store
        .request_logs(user.user_id, 200)
        .await
        .map_err(oops)?;

    let total = logs.len();
    let errors = logs.iter().filter(|log| log.status >= 400).count();
    let average_latency = if logs.is_empty() {
        0
    } else {
        logs.iter().map(|log| log.latency_ms as i64).sum::<i64>() / logs.len() as i64
    };
    let window_tokens: i64 = logs.iter().map(|log| log.total_tokens as i64).sum();

    Ok(view! {
        page_header(
            title: "Requests",
            description: "Your most recent 200 requests. Request bodies are captured only when a token uses body logging."
        )

        <div class="grid grid-cols-2 gap-4 xl:grid-cols-4">
            stat_card(label: "Window", value: thousands(total as i64), icon: Some(feather::LIST), hint: "Your latest 200 requests")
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
            if logs.is_empty() {
                empty_state(
                    icon: Some(feather::INBOX),
                    title: "No requests recorded yet",
                    description: "Calls through /v1, /api/v1 and /api appear here as soon as they finish."
                )
            } else {
                card(
                    card_header(
                        card_title("Recent activity")
                        card_description("Newest first. Latency includes the upstream call.")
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
                description: "Streaming chat responses are stored as aggregated content and capped for display.",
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
    const LIMIT: usize = 64 * 1024;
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
