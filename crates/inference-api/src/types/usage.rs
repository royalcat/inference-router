use serde::{Deserialize, Serialize};

/// Token accounting for one request or one batch item.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct Usage {
    #[serde(default)]
    pub prompt_tokens: u32,
    #[serde(default)]
    pub completion_tokens: u32,
    #[serde(default)]
    pub total_tokens: u32,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub prompt_tokens_details: Option<PromptTokensDetails>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub completion_tokens_details: Option<CompletionTokensDetails>,
    /// The upstream-reported cost in USD, when it reports one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cost: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cost_details: Option<serde_json::Value>,
    #[serde(flatten)]
    pub extra: serde_json::Map<String, serde_json::Value>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct PromptTokensDetails {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cached_tokens: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub audio_tokens: Option<u32>,
    #[serde(flatten)]
    pub extra: serde_json::Map<String, serde_json::Value>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct CompletionTokensDetails {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reasoning_tokens: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub audio_tokens: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub accepted_prediction_tokens: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub rejected_prediction_tokens: Option<u32>,
    #[serde(flatten)]
    pub extra: serde_json::Map<String, serde_json::Value>,
}

impl Usage {
    pub fn new(prompt_tokens: u32, completion_tokens: u32) -> Self {
        Self {
            prompt_tokens,
            completion_tokens,
            total_tokens: prompt_tokens.saturating_add(completion_tokens),
            ..Self::default()
        }
    }

    /// Fill `total_tokens` when an upstream omitted it.
    pub fn normalise(&mut self) {
        if self.total_tokens == 0 {
            self.total_tokens = self.prompt_tokens.saturating_add(self.completion_tokens);
        }
    }

    /// Merge a later usage event into this one, keeping the latest non-zero
    /// counters. Streams usually send one final usage event.
    pub fn merge(&mut self, other: &Usage) {
        if other.prompt_tokens != 0 {
            self.prompt_tokens = other.prompt_tokens;
        }
        if other.completion_tokens != 0 {
            self.completion_tokens = other.completion_tokens;
        }
        if other.total_tokens != 0 {
            self.total_tokens = other.total_tokens;
        }
        if other.cost.is_some() {
            self.cost = other.cost;
        }
        if other.prompt_tokens_details.is_some() {
            self.prompt_tokens_details = other.prompt_tokens_details.clone();
        }
        if other.completion_tokens_details.is_some() {
            self.completion_tokens_details = other.completion_tokens_details.clone();
        }
        if other.cost_details.is_some() {
            self.cost_details = other.cost_details.clone();
        }
        for (key, value) in &other.extra {
            match (self.extra.get_mut(key), value) {
                (
                    Some(serde_json::Value::Object(existing)),
                    serde_json::Value::Object(incoming),
                ) => {
                    existing.extend(incoming.clone());
                }
                _ => {
                    self.extra.insert(key.clone(), value.clone());
                }
            }
        }
        self.normalise();
    }
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    #[test]
    fn merge_keeps_provider_usage_extras() {
        let mut first = Usage::new(4, 0);
        first
            .extra
            .insert("ollama".to_string(), json!({"total_duration": 10}));
        first.cost_details = Some(json!({"upstream": 1}));

        let mut second = Usage::new(4, 6);
        second
            .extra
            .insert("ollama".to_string(), json!({"eval_duration": 20}));

        first.merge(&second);
        assert_eq!(first.completion_tokens, 6);
        assert_eq!(first.extra["ollama"]["total_duration"], 10);
        assert_eq!(first.extra["ollama"]["eval_duration"], 20);
        assert_eq!(
            first.cost_details,
            Some(json!({"upstream": 1})),
            "a later usage event without cost details must not erase them"
        );
    }
}
