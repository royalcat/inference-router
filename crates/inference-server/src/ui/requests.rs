//! Request log explorer.

use topcoat::Result;
use topcoat::context::{Cx, context};
use topcoat::router::page;
use topcoat::view::{View, view};

use crate::sessions::require;
use crate::store::RequestLogRow;
use crate::ui::WebApp;
use crate::ui::{datetime, millis};

#[page]
async fn page(cx: &Cx) -> Result<impl View> {
    let app = context::<WebApp>(cx);
    require(cx, &app.store).await?;
    let logs: Vec<RequestLogRow> = app
        .store
        .request_logs(200)
        .await
        .map_err(crate::sessions::oops)?;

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
                                            (log.error_message.clone().unwrap_or_default())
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
