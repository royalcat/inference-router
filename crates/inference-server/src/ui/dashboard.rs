//! Dashboard: recent activity and usage counters.

use sqlx::Row;
use topcoat::Result;
use topcoat::context::{Cx, context};
use topcoat::router::page;
use topcoat::view::{View, view};

use crate::sessions::require;
use crate::ui::{WebApp, datetime, millis};

struct Activity {
    model: String,
    operation: String,
    status: i32,
    total_tokens: i32,
    latency_ms: i32,
    created_at: time::OffsetDateTime,
}

#[page("/")]
pub async fn page(cx: &Cx) -> Result<impl View> {
    let app = context::<WebApp>(cx);
    let user = require(cx, &app.pool).await?;
    let requests: i64 = sqlx::query_scalar(
        "select coalesce(sum(requests), 0)::bigint from usage_buckets where bucket > now() - interval '24 hours'",
    )
    .fetch_one(&app.pool)
    .await
    .map_err(crate::sessions::oops)?;
    let tokens: i64 = sqlx::query_scalar(
        "select coalesce(sum(prompt_tokens + completion_tokens), 0)::bigint from usage_buckets where bucket > now() - interval '24 hours'",
    )
    .fetch_one(&app.pool)
    .await
    .map_err(crate::sessions::oops)?;
    let cost: f64 = sqlx::query_scalar(
        "select coalesce(sum(cost), 0)::float8 from usage_buckets where bucket > now() - interval '24 hours'",
    )
    .fetch_one(&app.pool)
    .await
    .map_err(crate::sessions::oops)?;
    let users: i64 = sqlx::query_scalar("select count(*) from users")
        .fetch_one(&app.pool)
        .await
        .map_err(crate::sessions::oops)?;
    let model_count: i64 = sqlx::query_scalar("select count(*) from virtual_models where enabled")
        .fetch_one(&app.pool)
        .await
        .map_err(crate::sessions::oops)?;
    let token_count: i64 = sqlx::query_scalar(
        "select count(*) from api_tokens where revoked_at is null and (expires_at is null or expires_at > now())",
    )
    .fetch_one(&app.pool)
    .await
    .map_err(crate::sessions::oops)?;

    let rows = sqlx::query(
        r#"
        select model, operation, status, total_tokens, latency_ms, created_at
        from request_logs
        order by created_at desc
        limit 12
        "#,
    )
    .fetch_all(&app.pool)
    .await
    .map_err(crate::sessions::oops)?;
    let mut activity = Vec::with_capacity(rows.len());
    for row in rows {
        activity.push(Activity {
            model: row.try_get("model").map_err(crate::sessions::oops)?,
            operation: row.try_get("operation").map_err(crate::sessions::oops)?,
            status: row.try_get("status").map_err(crate::sessions::oops)?,
            total_tokens: row.try_get("total_tokens").map_err(crate::sessions::oops)?,
            latency_ms: row.try_get("latency_ms").map_err(crate::sessions::oops)?,
            created_at: row.try_get("created_at").map_err(crate::sessions::oops)?,
        });
    }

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
                <p class="mt-2 text-3xl font-semibold">(requests)</p>
            </div></section>
            <section class="card"><div class="card-body">
                <p class="text-sm text-muted-foreground">"Tokens"</p>
                <p class="mt-2 text-3xl font-semibold">(tokens)</p>
            </div></section>
            <section class="card"><div class="card-body">
                <p class="text-sm text-muted-foreground">"Cost"</p>
                <p class="mt-2 text-3xl font-semibold">(format!("${cost:.4}"))</p>
            </div></section>
            <section class="card"><div class="card-body">
                <p class="text-sm text-muted-foreground">"Models"</p>
                <p class="mt-2 text-3xl font-semibold">(model_count)</p>
            </div></section>
        </div>

        <div class="mt-4 grid gap-4 sm:grid-cols-2">
            <section class="card"><div class="card-body">
                <p class="text-sm text-muted-foreground">"Users"</p>
                <p class="mt-2 text-2xl font-semibold">(users)</p>
            </div></section>
            <section class="card"><div class="card-body">
                <p class="text-sm text-muted-foreground">"Active API tokens"</p>
                <p class="mt-2 text-2xl font-semibold">(token_count)</p>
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
