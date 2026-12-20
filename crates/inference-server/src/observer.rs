use std::sync::Arc;

use async_trait::async_trait;
use inference_api::engine::CallContext;
use inference_api::service::{ApiObserver, CallOutcome};
use serde_json::Value;
use time::OffsetDateTime;
use uuid::Uuid;

use crate::live::LiveRequests;
use crate::store::{RequestLogRecord, Store, UsageRecord};

/// Writes request logs and hourly usage buckets to the selected database and
/// keeps the in-memory live request registry current.
#[derive(Clone)]
pub struct DbObserver {
    store: Arc<dyn Store>,
    live: Arc<LiveRequests>,
}

impl DbObserver {
    pub fn new(store: Arc<dyn Store>, live: Arc<LiveRequests>) -> Self {
        Self { store, live }
    }
}

#[async_trait]
impl ApiObserver for DbObserver {
    async fn on_start(&self, context: &CallContext, operation: &str, model: &str) {
        self.live.start(context, operation, model);
    }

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
            .and_then(Value::as_str)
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
        let now = OffsetDateTime::now_utc();

        if log_mode != "off" {
            let record = RequestLogRecord {
                id: Uuid::now_v7(),
                request_id: context.request_id.clone(),
                user_id: Some(user_id),
                token_id: Some(token_id),
                model: outcome.model.clone(),
                provider: None,
                deployment_id: None,
                operation: outcome.operation.clone(),
                status: outcome.status as i32,
                error_kind,
                error_message,
                latency_ms,
                first_token_ms: Some(first_token_ms),
                prompt_tokens: prompt_tokens as i32,
                completion_tokens: completion_tokens as i32,
                total_tokens: total_tokens as i32,
                cost: Some(cost),
                cancelled: outcome.cancelled,
                request_body: context
                    .attributes
                    .get("request_body")
                    .filter(|_| log_mode == "bodies")
                    .map(redact_body),
                response_body: outcome
                    .response_body
                    .as_ref()
                    .filter(|_| log_mode == "bodies")
                    .map(redact_body),
                created_at: now,
            };
            if let Err(error) = self.store.record_request(&record).await {
                tracing::error!(%error, "could not write request log");
            }
        }

        // Remove the live row after the log write, so the page's refreshed
        // snapshot already contains the finished request.
        self.live.finish(&context.request_id);

        let record = UsageRecord {
            token_id,
            user_id,
            model: outcome.model,
            requests: 1,
            errors: i64::from(outcome.status >= 400),
            prompt_tokens: prompt_tokens as i64,
            completion_tokens: completion_tokens as i64,
            cost,
            latency_ms,
            first_token_ms,
            bucket: now,
        };
        if let Err(error) = self.store.add_usage(&record).await {
            tracing::error!(%error, "could not update usage bucket");
        }
    }
}

fn redact_body(value: &Value) -> Value {
    const STRING_LIMIT: usize = 64 * 1024;
    match value {
        Value::String(text) if text.starts_with("data:") && text.len() > 128 => {
            Value::String(format!("[redacted data URL: {} chars]", text.len()))
        }
        Value::String(text) if text.len() > STRING_LIMIT => {
            let prefix: String = text.chars().take(STRING_LIMIT).collect();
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

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    #[test]
    fn redaction_keeps_64_kib_strings_and_caps_longer_ones() {
        let kept = "r".repeat(64 * 1024);
        let value = redact_body(&json!({"reasoning": kept}));
        assert_eq!(value["reasoning"].as_str(), Some(kept.as_str()));

        let long = "x".repeat(64 * 1024 + 1);
        let value = redact_body(&json!({"reasoning": long}));
        let text = value["reasoning"].as_str().expect("string");
        assert!(text.ends_with("… [65537 chars]"), "{text}");

        let data = format!("data:image/png;base64,{}", "a".repeat(200));
        assert_eq!(
            redact_body(&json!(data)),
            json!(format!("[redacted data URL: {} chars]", data.len()))
        );
    }
}
