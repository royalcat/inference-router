//! Request log explorer.

use sqlx::Row;
use topcoat::Result;
use topcoat::context::{Cx, context};
use topcoat::router::page;
use topcoat::view::{View, view};

use crate::sessions::require;
use crate::ui::WebApp;
use crate::ui::{datetime, millis};

struct LogRow {
    created_at: time::OffsetDateTime,
    model: String,
    operation: String,
    status: i32,
    token_prefix: Option<String>,
    total_tokens: i32,
    latency_ms: i32,
    first_token_ms: Option<i32>,
    error: Option<String>,
}

#[page]
async fn page(cx: &Cx) -> Result<impl View> {
    let app = context::<WebApp>(cx);
    require(cx, &app.pool).await?;
    let rows = sqlx::query(
        r#"
        select l.created_at, l.model, l.operation, l.status, t.prefix as token_prefix,
               l.total_tokens, l.latency_ms, l.first_token_ms, l.error_message
        from request_logs l
        left join api_tokens t on t.id = l.token_id
        order by l.created_at desc
        limit 200
        "#,
    )
    .fetch_all(&app.pool)
    .await
    .map_err(crate::sessions::oops)?;
    let mut logs = Vec::with_capacity(rows.len());
    for row in rows {
        logs.push(LogRow {
            created_at: row.try_get("created_at").map_err(crate::sessions::oops)?,
            model: row.try_get("model").map_err(crate::sessions::oops)?,
            operation: row.try_get("operation").map_err(crate::sessions::oops)?,
            status: row.try_get("status").map_err(crate::sessions::oops)?,
            token_prefix: row.try_get("token_prefix").map_err(crate::sessions::oops)?,
            total_tokens: row.try_get("total_tokens").map_err(crate::sessions::oops)?,
            latency_ms: row.try_get("latency_ms").map_err(crate::sessions::oops)?,
            first_token_ms: row
                .try_get("first_token_ms")
                .map_err(crate::sessions::oops)?,
            error: row
                .try_get("error_message")
                .map_err(crate::sessions::oops)?,
        });
    }

    Ok(view! {
        <h1 class="page-title">"Requests"</h1>
        <p class="page-subtitle">"The most recent 200 requests. Body capture is controlled per token."</p>

        <section class="card mt-8">
            <div class="card-body">
                if logs.is_empty() {
                    <p class="muted">"No requests recorded yet."</p>
                } else {
                    <div class="overflow-x-auto">
                        <table class="oc-table w-full text-sm">
                            <thead>
                                <tr class="text-left text-muted-foreground">
                                    <th class="py-2 pr-4">"When"</th>
                                    <th class="py-2 pr-4">"Token"</th>
                                    <th class="py-2 pr-4">"Model"</th>
                                    <th class="py-2 pr-4">"Operation"</th>
                                    <th class="py-2 pr-4">"Status"</th>
                                    <th class="py-2 pr-4">"Tokens"</th>
                                    <th class="py-2 pr-4">"Latency"</th>
                                    <th class="py-2 pr-4">"First token"</th>
                                    <th class="py-2">"Error"</th>
                                </tr>
                            </thead>
                            <tbody>
                                for log in logs {
                                    <tr class="border-t border-border">
                                        <td class="py-2 pr-4 text-muted-foreground">(datetime(log.created_at))</td>
                                        <td class="py-2 pr-4 font-mono text-xs">(log.token_prefix.clone().unwrap_or_else(|| "-".to_string()))</td>
                                        <td class="py-2 pr-4 font-mono">(log.model.clone())</td>
                                        <td class="py-2 pr-4">(log.operation.clone())</td>
                                        <td class="py-2 pr-4">(log.status)</td>
                                        <td class="py-2 pr-4">(log.total_tokens)</td>
                                        <td class="py-2 pr-4">(millis(log.latency_ms as i64))</td>
                                        <td class="py-2 pr-4">
                                            (log.first_token_ms.map(|value| millis(value as i64)).unwrap_or_else(|| "-".to_string()))
                                        </td>
                                        <td class="py-2 text-xs text-destructive">
                                            (log.error.clone().unwrap_or_default())
                                        </td>
                                    </tr>
                                }
                            </tbody>
                        </table>
                    </div>
                }
            </div>
        </section>
    })
}
