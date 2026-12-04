//! Async batch job list and output download.

use serde::Deserialize;
use sqlx::Row;
use topcoat::Result;
use topcoat::context::{Cx, context};
use topcoat::router::content::Form;
use topcoat::router::error::redirect;
use topcoat::router::{Body, HeaderValue, page, query_params, response::Response, route};
use topcoat::view::{View, view};
use uuid::Uuid;

use crate::sessions::{oops, require};
use crate::ui::{WebApp, audit, datetime};

struct BatchRow {
    id: Uuid,
    endpoint: String,
    status: String,
    total: i64,
    completed: i64,
    failed: i64,
    created_at: time::OffsetDateTime,
    output_file_id: Option<Uuid>,
}

#[query_params(error = bad_request)]
pub struct OutputQuery {
    pub id: Uuid,
}

#[derive(Debug, Deserialize)]
pub struct CancelForm {
    pub id: Uuid,
}

#[page]
async fn page(cx: &Cx) -> Result<impl View> {
    let app = context::<WebApp>(cx);
    let user = require(cx, &app.pool).await?;
    let rows = sqlx::query(
        r#"
        select id, endpoint, status, request_counts, created_at, output_file_id
        from batch_jobs
        where user_id = $1
        order by created_at desc
        limit 100
        "#,
    )
    .bind(user.user_id)
    .fetch_all(&app.pool)
    .await
    .map_err(oops)?;
    let mut batches = Vec::with_capacity(rows.len());
    for row in rows {
        let counts: serde_json::Value = row.try_get("request_counts").map_err(oops)?;
        batches.push(BatchRow {
            id: row.try_get("id").map_err(oops)?,
            endpoint: row.try_get("endpoint").map_err(oops)?,
            status: row.try_get("status").map_err(oops)?,
            total: counts["total"].as_i64().unwrap_or(0),
            completed: counts["completed"].as_i64().unwrap_or(0),
            failed: counts["failed"].as_i64().unwrap_or(0),
            created_at: row.try_get("created_at").map_err(oops)?,
            output_file_id: row.try_get("output_file_id").map_err(oops)?,
        });
    }

    Ok(view! {
        <h1 class="page-title">"Batch jobs"</h1>
        <p class="page-subtitle">"OpenAI-compatible async batches. Submit with POST /v1/files and POST /v1/batches."</p>

        <section class="card mt-8">
            <div class="card-body">
                if batches.is_empty() {
                    <p class="muted">"No batch jobs yet."</p>
                } else {
                    <div class="overflow-x-auto">
                        <table class="oc-table w-full text-sm">
                            <thead>
                                <tr class="text-left text-muted-foreground">
                                    <th class="py-2 pr-4">"Created"</th>
                                    <th class="py-2 pr-4">"Endpoint"</th>
                                    <th class="py-2 pr-4">"Status"</th>
                                    <th class="py-2 pr-4">"Items"</th>
                                    <th class="py-2 pr-4">"Completed"</th>
                                    <th class="py-2 pr-4">"Failed"</th>
                                    <th class="py-2"></th>
                                </tr>
                            </thead>
                            <tbody>
                                for batch in batches {
                                    <tr class="border-t border-border">
                                        <td class="py-2 pr-4 text-muted-foreground">(datetime(batch.created_at))</td>
                                        <td class="py-2 pr-4 font-mono">(batch.endpoint.clone())</td>
                                        <td class="py-2 pr-4">(batch.status.clone())</td>
                                        <td class="py-2 pr-4">(batch.total)</td>
                                        <td class="py-2 pr-4">(batch.completed)</td>
                                        <td class="py-2 pr-4">(batch.failed)</td>
                                        <td class="py-2 text-right">
                                            <div class="flex justify-end gap-2">
                                                if batch.output_file_id.is_some() {
                                                    <a class="btn btn-outline" href=(format!("/batches/output?id={}", batch.id))>"Download"</a>
                                                }
                                                if batch.status == "in_progress" || batch.status == "finalizing" {
                                                    <form method="post" action="/batches/cancel">
                                                        <input type="hidden" name="id" value=(batch.id.to_string())>
                                                        <button class="btn btn-outline" type="submit">"Cancel"</button>
                                                    </form>
                                                }
                                            </div>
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

#[route(GET "/batches/output")]
pub async fn download(cx: &Cx) -> Result<Response> {
    let app = context::<WebApp>(cx);
    let user = require(cx, &app.pool).await?;
    let query = query_params::<OutputQuery>(cx)?;
    let content: Option<Vec<u8>> = sqlx::query_scalar(
        r#"
        select f.content
        from batch_jobs j
        join batch_files f on f.id = j.output_file_id
        where j.id = $1 and j.user_id = $2
        "#,
    )
    .bind(query.id)
    .bind(user.user_id)
    .fetch_optional(&app.pool)
    .await
    .map_err(oops)?;
    let Some(content) = content else {
        return Err(topcoat::router::error::not_found().into());
    };
    let mut response = Response::new(Body::from(content));
    response.headers_mut().insert(
        topcoat::router::header::CONTENT_TYPE,
        HeaderValue::from_static("application/jsonl"),
    );
    Ok(response)
}

#[route(POST "/batches/cancel")]
pub async fn cancel(cx: &Cx, Form(form): Form<CancelForm>) -> Result<()> {
    let app = context::<WebApp>(cx);
    let user = require(cx, &app.pool).await?;
    sqlx::query(
        "update batch_jobs set cancel_requested = true, status = 'cancelling' where id = $1 and user_id = $2 and status in ('in_progress', 'finalizing')",
    )
    .bind(form.id)
    .bind(user.user_id)
    .execute(&app.pool)
    .await
    .map_err(oops)?;
    audit(
        &app.pool,
        Some(user.user_id),
        "batch.cancelled",
        Some(&form.id.to_string()),
    )
    .await;
    Err(redirect("/batches").into())
}
