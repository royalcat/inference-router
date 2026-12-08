//! In-flight request registry for the live request log.
//!
//! The inference service reports a request when it starts and when it
//! finishes. The registry keeps the running entries in memory, scoped to their
//! owner, and signals the web UI so `/requests` can re-render while a call is
//! still in progress. Nothing here is persisted; the finished row comes from
//! `request_logs`.

use std::collections::HashMap;
use std::sync::RwLock;
use std::time::Instant;

use inference_api::engine::CallContext;
use serde_json::Value;
use time::OffsetDateTime;
use tokio::sync::broadcast;
use uuid::Uuid;

/// One request currently running through the inference service.
#[derive(Debug, Clone)]
pub struct LiveRequest {
    pub request_id: String,
    pub user_id: Uuid,
    pub token_prefix: Option<String>,
    pub model: String,
    pub operation: String,
    pub started: Instant,
    pub started_at: OffsetDateTime,
}

impl LiveRequest {
    /// Wall-clock start in Unix milliseconds, for the page's elapsed timer.
    #[must_use]
    pub fn started_unix_ms(&self) -> i64 {
        (self.started_at.unix_timestamp_nanos() / 1_000_000) as i64
    }

    /// Time since the request started, in milliseconds.
    #[must_use]
    pub fn elapsed_ms(&self) -> i64 {
        self.started.elapsed().as_millis().min(i64::MAX as u128) as i64
    }
}

/// Running requests plus a change signal for the request log page.
#[derive(Debug)]
pub struct LiveRequests {
    entries: RwLock<HashMap<String, LiveRequest>>,
    changed: broadcast::Sender<()>,
}

impl Default for LiveRequests {
    fn default() -> Self {
        Self::new()
    }
}

impl LiveRequests {
    pub fn new() -> Self {
        let (changed, _) = broadcast::channel(64);
        Self {
            entries: RwLock::new(HashMap::new()),
            changed,
        }
    }

    /// Registers a validated request. Tokens that opted out of request logging
    /// stay invisible in the log, live rows included.
    pub fn start(&self, context: &CallContext, operation: &str, model: &str) {
        let Some(principal) = &context.principal else {
            return;
        };
        let Some(user_id) = principal
            .user_id
            .as_deref()
            .and_then(|value| Uuid::parse_str(value).ok())
        else {
            return;
        };
        if principal.token_id.is_none() {
            return;
        }
        let log_mode = context
            .attributes
            .get("log_mode")
            .and_then(Value::as_str)
            .unwrap_or("metadata");
        if log_mode == "off" {
            return;
        }
        let token_prefix = context
            .attributes
            .get("token_prefix")
            .and_then(Value::as_str)
            .map(str::to_string);
        let request = LiveRequest {
            request_id: context.request_id.clone(),
            user_id,
            token_prefix,
            model: model.to_string(),
            operation: operation.to_string(),
            started: Instant::now(),
            started_at: OffsetDateTime::now_utc(),
        };
        self.entries
            .write()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .insert(request.request_id.clone(), request);
        self.notify();
    }

    /// Removes a finished request. Notifies even when no entry existed, so the
    /// page still refreshes for requests that failed before reaching the engine.
    pub fn finish(&self, request_id: &str) {
        self.entries
            .write()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .remove(request_id);
        self.notify();
    }

    /// Running requests for one user, newest first.
    #[must_use]
    pub fn snapshot(&self, user_id: Uuid) -> Vec<LiveRequest> {
        let mut entries: Vec<LiveRequest> = self
            .entries
            .read()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .values()
            .filter(|entry| entry.user_id == user_id)
            .cloned()
            .collect();
        entries.sort_by_key(|entry| std::cmp::Reverse(entry.started));
        entries
    }

    /// Receives one message after every start or finish.
    pub fn subscribe(&self) -> broadcast::Receiver<()> {
        self.changed.subscribe()
    }

    fn notify(&self) {
        // No receivers means no open request log page.
        let _ = self.changed.send(());
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use inference_api::engine::Principal;
    use serde_json::json;

    fn context(user_id: Uuid, log_mode: &str) -> CallContext {
        let mut context = CallContext::new().with_principal(Principal {
            subject: user_id.to_string(),
            user_id: Some(user_id.to_string()),
            token_id: Some(Uuid::now_v7().to_string()),
            scopes: Vec::new(),
            allowed_models: None,
            attributes: Default::default(),
        });
        context
            .attributes
            .insert("log_mode".to_string(), json!(log_mode));
        context
            .attributes
            .insert("token_prefix".to_string(), json!("sk-ir-test"));
        context
    }

    #[test]
    fn tracks_running_requests_per_user() {
        let live = LiveRequests::new();
        let owner = Uuid::now_v7();
        let other = Uuid::now_v7();
        let context = context(owner, "metadata");
        live.start(&context, "chat", "model-a");

        let snapshot = live.snapshot(owner);
        assert_eq!(snapshot.len(), 1);
        assert_eq!(snapshot[0].request_id, context.request_id);
        assert_eq!(snapshot[0].model, "model-a");
        assert_eq!(snapshot[0].operation, "chat");
        assert_eq!(snapshot[0].token_prefix.as_deref(), Some("sk-ir-test"));
        assert!(live.snapshot(other).is_empty());

        live.finish(&context.request_id);
        assert!(live.snapshot(owner).is_empty());
    }

    #[test]
    fn signals_start_and_finish() {
        let live = LiveRequests::new();
        let mut changed = live.subscribe();
        let context = context(Uuid::now_v7(), "metadata");

        live.start(&context, "embeddings", "model-b");
        changed.try_recv().expect("start notification");

        live.finish(&context.request_id);
        changed.try_recv().expect("finish notification");

        // A request that failed before it started still refreshes the page.
        live.finish(&context.request_id);
        changed
            .try_recv()
            .expect("finish notification without an entry");
    }

    #[test]
    fn skips_tokens_with_logging_off() {
        let live = LiveRequests::new();
        let owner = Uuid::now_v7();
        let context = context(owner, "off");
        live.start(&context, "chat", "model-a");
        assert!(live.snapshot(owner).is_empty());
    }

    #[test]
    fn skips_callers_without_an_owner() {
        let live = LiveRequests::new();
        let context = CallContext::new();
        live.start(&context, "chat", "model-a");
        assert!(live.snapshot(Uuid::now_v7()).is_empty());
    }
}
