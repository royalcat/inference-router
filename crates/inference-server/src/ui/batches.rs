//! Async batch job list and output download.

use serde::Deserialize;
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
    let user = require(cx, &app.store).await?;
    let rows = app
        .store
        .list_batch_jobs(user.user_id)
        .await
        .map_err(oops)?;
    let mut batches = Vec::with_capacity(rows.len());
    for job in rows {
        batches.push(BatchRow {
            id: job.id,
            endpoint: job.endpoint,
            status: job.status,
            total: job.request_counts["total"].as_i64().unwrap_or(0),
            completed: job.request_counts["completed"].as_i64().unwrap_or(0),
            failed: job.request_counts["failed"].as_i64().unwrap_or(0),
            created_at: job.created_at,
            output_file_id: job.output_file_id,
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
    let user = require(cx, &app.store).await?;
    let query = query_params::<OutputQuery>(cx)?;
    let job = app
        .store
        .get_batch_job(user.user_id, query.id)
        .await
        .map_err(oops)?
        .ok_or_else(topcoat::router::error::not_found)?;
    let Some(output_file_id) = job.output_file_id else {
        return Err(topcoat::router::error::not_found().into());
    };
    let content = app
        .store
        .batch_file_content(user.user_id, output_file_id)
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
    let user = require(cx, &app.store).await?;
    app.store
        .cancel_batch_job(user.user_id, form.id)
        .await
        .map_err(oops)?;
    audit(
        &app.store,
        Some(user.user_id),
        "batch.cancelled",
        Some(&form.id.to_string()),
    )
    .await;
    Err(redirect("/batches").into())
}
