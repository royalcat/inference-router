use async_trait::async_trait;
use inference_api::engine::CallContext;
use inference_api::service::{ApiObserver, CallOutcome};
use sqlx::PgPool;
use uuid::Uuid;

/// Writes request logs and hourly usage buckets to Postgres.
#[derive(Clone)]
pub struct DbObserver {
    pool: PgPool,
}

impl DbObserver {
    pub fn new(pool: PgPool) -> Self {
        Self { pool }
    }
}

#[async_trait]
impl ApiObserver for DbObserver {
    async fn on_finish(&self, context: &CallContext, outcome: CallOutcome) {
        let Some(principal) = &context.principal else {
            return;
        };
        let user_id = principal
            .user_id
            .as_deref()
            .and_then(|value| Uuid::parse_str(value).ok());
        let token_id = principal
            .token_id
            .as_deref()
            .and_then(|value| Uuid::parse_str(value).ok());
        let (Some(user_id), Some(token_id)) = (user_id, token_id) else {
            return;
        };

        let log_mode = context
            .attributes
            .get("log_mode")
            .and_then(serde_json::Value::as_str)
            .unwrap_or("metadata");
        let usage = outcome.usage.as_ref();
        let prompt_tokens = usage.map(|usage| usage.prompt_tokens).unwrap_or(0);
        let completion_tokens = usage.map(|usage| usage.completion_tokens).unwrap_or(0);
        let total_tokens = usage.map(|usage| usage.total_tokens).unwrap_or(0);
        let cost = usage.and_then(|usage| usage.cost).unwrap_or(0.0);
        let latency_ms = outcome.latency.as_millis().min(i64::MAX as u128) as i64;
        let first_token_ms = outcome
            .first_token
            .map(|duration| duration.as_millis().min(i64::MAX as u128) as i64)
            .unwrap_or(0);
        let error_kind = outcome
            .error
            .as_ref()
            .map(|error| format!("{:?}", error.kind).to_lowercase());
        let error_message = outcome.error.as_ref().map(|error| error.message.clone());

        let request_body = context
            .attributes
            .get("request_body")
            .filter(|_| log_mode == "bodies")
            .map(redact_body);
        let response_body = outcome
            .response_body
            .as_ref()
            .filter(|_| log_mode == "bodies")
            .map(redact_body);

        if log_mode != "off" {
            let insert = sqlx::query(
                r#"
                insert into request_logs
                    (id, request_id, user_id, token_id, model, provider, operation, status,
                     error_kind, error_message, latency_ms, first_token_ms, prompt_tokens,
                     completion_tokens, total_tokens, cost, cancelled, request_body, response_body)
                values ($1, $2, $3, $4, $5, null, $6, $7, $8, $9, $10, $11, $12, $13, $14, $15::numeric, $16, $17, $18)
                "#,
            )
            .bind(Uuid::now_v7())
            .bind(&context.request_id)
            .bind(user_id)
            .bind(token_id)
            .bind(&outcome.model)
            .bind(&outcome.operation)
            .bind(outcome.status as i32)
            .bind(error_kind)
            .bind(error_message)
            .bind(latency_ms)
            .bind(first_token_ms)
            .bind(prompt_tokens as i32)
            .bind(completion_tokens as i32)
            .bind(total_tokens as i32)
            .bind(cost)
            .bind(outcome.cancelled)
            .bind(request_body)
            .bind(response_body)
            .execute(&self.pool)
            .await;
            if let Err(error) = insert {
                tracing::error!(%error, "could not write request log");
            }
        }

        let errors = i64::from(outcome.status >= 400);
        let upsert = sqlx::query(
            r#"
            insert into usage_buckets
                (bucket, token_id, user_id, model, requests, errors, prompt_tokens,
                 completion_tokens, cost, latency_sum_ms, first_token_sum_ms)
            values (date_trunc('hour', now()), $1, $2, $3, 1, $4, $5, $6, $7::numeric, $8, $9)
            on conflict (token_id, model, bucket) do update set
                requests = usage_buckets.requests + 1,
                errors = usage_buckets.errors + excluded.errors,
                prompt_tokens = usage_buckets.prompt_tokens + excluded.prompt_tokens,
                completion_tokens = usage_buckets.completion_tokens + excluded.completion_tokens,
                cost = usage_buckets.cost + excluded.cost,
                latency_sum_ms = usage_buckets.latency_sum_ms + excluded.latency_sum_ms,
                first_token_sum_ms = usage_buckets.first_token_sum_ms + excluded.first_token_sum_ms
            "#,
        )
        .bind(token_id)
        .bind(user_id)
        .bind(&outcome.model)
        .bind(errors)
        .bind(prompt_tokens as i64)
        .bind(completion_tokens as i64)
        .bind(cost)
        .bind(latency_ms)
        .bind(first_token_ms)
        .execute(&self.pool)
        .await;
        if let Err(error) = upsert {
            tracing::error!(%error, "could not update usage bucket");
        }
    }
}

fn redact_body(value: &serde_json::Value) -> serde_json::Value {
    use serde_json::Value;
    match value {
        Value::String(text) if text.starts_with("data:") && text.len() > 128 => {
            Value::String(format!("[redacted data URL: {} chars]", text.len()))
        }
        Value::String(text) if text.len() > 4096 => {
            let prefix: String = text.chars().take(4096).collect();
            Value::String(format!("{prefix}… [{} chars]", text.len()))
        }
        Value::Array(values) => Value::Array(values.iter().map(redact_body).collect()),
        Value::Object(map) => Value::Object(
            map.iter()
                .map(|(key, value)| (key.clone(), redact_body(value)))
                .collect(),
        ),
        other => other.clone(),
    }
}
