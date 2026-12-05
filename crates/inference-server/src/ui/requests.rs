//! Request log explorer.

use topcoat::Result;
use topcoat::context::{Cx, context};
use topcoat::router::page;
use topcoat::view::{View, attributes, view};

use crate::sessions::require;
use crate::store::RequestLogRow;
use crate::ui::WebApp;
use crate::ui::components::{
    badge, card, card_description, card_header, card_title, empty_state, http_status_tone,
    page_header, stat_card, table, table_body, table_cell, table_head, table_header, table_row,
};
use crate::ui::icons::feather;
use crate::ui::{compact, millis, relative, thousands};

#[page]
async fn page(cx: &Cx) -> Result<impl View> {
    let app = context::<WebApp>(cx);
    require(cx, &app.store).await?;
    let logs: Vec<RequestLogRow> = app
        .store
        .request_logs(200)
        .await
        .map_err(crate::sessions::oops)?;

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
            description: "The most recent 200 requests. Body capture is controlled per token."
        )

        <div class="grid grid-cols-2 gap-4 xl:grid-cols-4">
            stat_card(label: "Window", value: thousands(total as i64), icon: Some(feather::LIST), hint: "Latest 200 requests")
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
                                )
                            }
                        )
                    )
                )
            }
        </div>
    })
}
