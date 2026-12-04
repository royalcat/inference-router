//! Dashboard: recent activity and usage counters.

use topcoat::Result;
use topcoat::context::{Cx, context};
use topcoat::router::page;
use topcoat::view::{View, view};

use crate::sessions::require;
use crate::ui::WebApp;
use crate::ui::{datetime, millis};

#[page("/")]
pub async fn page(cx: &Cx) -> Result<impl View> {
    let app = context::<WebApp>(cx);
    let user = require(cx, &app.store).await?;
    let stats = app
        .store
        .dashboard_stats()
        .await
        .map_err(crate::sessions::oops)?;
    let activity = app
        .store
        .recent_requests(12)
        .await
        .map_err(crate::sessions::oops)?;

    Ok(view! {
        <div class="flex items-end justify-between gap-4">
            <div>
                <h1 class="page-title">"Dashboard"</h1>
                <p class="page-subtitle">(format!("Signed in as {}", user.email))</p>
            </div>
            <div class="text-right text-sm text-muted-foreground">
                <p>"Last 24 hours"</p>
            </div>
        </div>

        <div class="mt-8 grid gap-4 sm:grid-cols-2 lg:grid-cols-4">
            <section class="card"><div class="card-body">
                <p class="text-sm text-muted-foreground">"Requests"</p>
                <p class="mt-2 text-3xl font-semibold">(stats.requests)</p>
            </div></section>
            <section class="card"><div class="card-body">
                <p class="text-sm text-muted-foreground">"Tokens"</p>
                <p class="mt-2 text-3xl font-semibold">(stats.tokens)</p>
            </div></section>
            <section class="card"><div class="card-body">
                <p class="text-sm text-muted-foreground">"Cost"</p>
                <p class="mt-2 text-3xl font-semibold">(format!("${:.4}", stats.cost))</p>
            </div></section>
            <section class="card"><div class="card-body">
                <p class="text-sm text-muted-foreground">"Models"</p>
                <p class="mt-2 text-3xl font-semibold">(stats.models)</p>
            </div></section>
        </div>

        <div class="mt-4 grid gap-4 sm:grid-cols-2">
            <section class="card"><div class="card-body">
                <p class="text-sm text-muted-foreground">"Users"</p>
                <p class="mt-2 text-2xl font-semibold">(stats.users)</p>
            </div></section>
            <section class="card"><div class="card-body">
                <p class="text-sm text-muted-foreground">"Active API tokens"</p>
                <p class="mt-2 text-2xl font-semibold">(stats.active_tokens)</p>
            </div></section>
        </div>

        <section class="card mt-8">
            <div class="card-body">
                <h2 class="text-lg font-semibold">"Recent requests"</h2>
                if activity.is_empty() {
                    <p class="muted mt-2">"No requests yet. Create an API token and call the API."</p>
                } else {
                    <div class="mt-4 overflow-x-auto">
                        <table class="oc-table w-full text-sm">
                            <thead>
                                <tr class="text-left text-muted-foreground">
                                    <th class="py-2 pr-4">"Model"</th>
                                    <th class="py-2 pr-4">"Operation"</th>
                                    <th class="py-2 pr-4">"Status"</th>
                                    <th class="py-2 pr-4">"Tokens"</th>
                                    <th class="py-2 pr-4">"Latency"</th>
                                    <th class="py-2">"When"</th>
                                </tr>
                            </thead>
                            <tbody>
                                for row in activity {
                                    <tr class="border-t border-border">
                                        <td class="py-2 pr-4 font-mono">(row.model)</td>
                                        <td class="py-2 pr-4">(row.operation)</td>
                                        <td class="py-2 pr-4">(row.status)</td>
                                        <td class="py-2 pr-4">(row.total_tokens)</td>
                                        <td class="py-2 pr-4">(millis(row.latency_ms as i64))</td>
                                        <td class="py-2 text-muted-foreground">(datetime(row.created_at))</td>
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
