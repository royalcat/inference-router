use inference_api::error::ApiError;
use inference_api::types::Capabilities;

use crate::catalog::{Deployment, ResolvedModel, RoutingPolicy};

/// One resolved route and its capable deployments.
#[derive(Debug, Clone)]
pub struct RoutePlan {
    pub model: ResolvedModel,
    pub candidates: Vec<Deployment>,
}

impl RoutePlan {
    pub fn new(model: ResolvedModel, required: &Capabilities) -> Self {
        let candidates = model.candidates(required);
        Self { model, candidates }
    }

    pub fn is_empty(&self) -> bool {
        self.candidates.is_empty()
    }

    pub fn policy(&self) -> &RoutingPolicy {
        &self.model.model.policy
    }
}

/// Whether another deployment should be attempted after `error`.
pub fn should_fallback(
    policy: &RoutingPolicy,
    error: &ApiError,
    attempted: u32,
    candidates: usize,
) -> bool {
    policy.fallback_on_error
        && attempted < policy.max_attempts.min(candidates as u32)
        && error.is_retryable()
}
