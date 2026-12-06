//! Async batch job list and output download.

use serde::Deserialize;
use topcoat::Result;
use topcoat::context::{Cx, context};
use topcoat::router::content::Form;
use topcoat::router::error::see_other;
use topcoat::router::{Body, HeaderValue, page, query_params, response::Response, route};
use topcoat::view::{View, attributes, view};
use uuid::Uuid;

use crate::sessions::{oops, require};
use crate::ui::components::{
    ButtonSize, ButtonVariant, badge, button, button_variants, empty_state, page_header, progress,
    run_status_tone, stat_card, table, table_body, table_cell, table_head, table_header, table_row,
};
use crate::ui::icons::feather;
use crate::ui::{WebApp, audit, thousands};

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

fn is_active(status: &str) -> bool {
    matches!(
        status,
        "validating" | "in_progress" | "finalizing" | "cancelling"
    )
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
    let active = batches
        .iter()
        .filter(|batch| is_active(&batch.status))
        .count();
    let completed = batches
        .iter()
        .filter(|batch| batch.status == "completed")
        .count();
    let failed = batches
        .iter()
        .filter(|batch| batch.status == "failed")
        .count();

    Ok(view! {
        page_header(
            title: "Batch jobs",
            description: "OpenAI-compatible async batches. Submit with POST /v1/files and POST /v1/batches."
        )

        <div class="grid grid-cols-2 gap-4 xl:grid-cols-4">
            stat_card(label: "Jobs", value: thousands(batches.len() as i64), icon: Some(feather::LAYERS))
            stat_card(label: "Active", value: active.to_string(), icon: Some(feather::ACTIVITY), hint: "Validating, running or cancelling")
            stat_card(label: "Completed", value: completed.to_string(), icon: Some(feather::CHECK))
            stat_card(label: "Failed", value: failed.to_string(), icon: Some(feather::ALERT_TRIANGLE))
        </div>

        <div class="mt-4">
            if batches.is_empty() {
                empty_state(
                    icon: Some(feather::INBOX),
                    title: "No batch jobs yet",
                    description: "Upload a JSONL file with POST /v1/files, then create a job with POST /v1/batches."
                )
            } else {
                <div class="overflow-hidden rounded-xl border border-border bg-card">
                    table(
                        table_header(
                            table_row(
                                table_head("Created")
                                table_head("Endpoint")
                                table_head("Status")
                                table_head("Progress")
                                table_head(attrs: attributes! { class="text-right" }, "Failed")
                                table_head(attrs: attributes! { class="text-right" }, "")
                            )
                        )
                        table_body(
                            for batch in batches {
                                table_row(
                                    table_cell(
                                        attrs: attributes! { class="text-muted-foreground" },
                                        (crate::ui::relative(batch.created_at))
                                    )
                                    table_cell(<span class="font-mono text-xs">(batch.endpoint.clone())</span>)
                                    table_cell(
                                        badge(
                                            tone: run_status_tone(&batch.status),
                                            (batch.status.replace('_', " "))
                                        )
                                    )
                                    table_cell(
                                        <div class="w-44">
                                            progress(value: batch.completed, max: batch.total)
                                            <p class="mt-1.5 text-xs text-muted-foreground tabular-nums">
                                                (format!("{} / {}", thousands(batch.completed), thousands(batch.total)))
                                            </p>
                                        </div>
                                    )
                                    table_cell(
                                        attrs: attributes! { class="text-right tabular-nums" },
                                        if batch.failed > 0 {
                                            <span class="font-medium text-destructive">(batch.failed)</span>
                                        } else {
                                            <span class="text-muted-foreground">"0"</span>
                                        }
                                    )
                                    table_cell(
                                        attrs: attributes! { class="text-right" },
                                        <div class="flex items-center justify-end gap-2">
                                            if batch.output_file_id.is_some() {
                                                <a
                                                    class=(button_variants(ButtonVariant::Outline, ButtonSize::Sm))
                                                    href=(format!("/batches/output?id={}", batch.id))
                                                >
                                                    "Download"
                                                </a>
                                            }
                                            if is_active(&batch.status) {
                                                <form
                                                    method="post"
                                                    action="/batches/cancel"
                                                    data-confirm="Cancel this batch job? Pending items will not run."
                                                >
                                                    <input type="hidden" name="id" value=(batch.id.to_string())>
                                                    button(
                                                        variant: ButtonVariant::Outline,
                                                        size: ButtonSize::Sm,
                                                        attrs: attributes! { type="submit" },
                                                        "Cancel"
                                                    )
                                                </form>
                                            }
                                            if batch.output_file_id.is_none() && !is_active(&batch.status) {
                                                <span class="text-xs text-muted-foreground">"-"</span>
                                            }
                                        </div>
                                    )
                                )
                            }
                        )
                    )
                </div>
            }
        </div>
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
    Err(see_other("/batches").into())
}
