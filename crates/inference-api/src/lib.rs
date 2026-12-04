#![allow(clippy::result_large_err)]

//! Framework-agnostic inference API contract.
//!
//! This crate owns the canonical request/response model, the [`Engine`] trait
//! every inference implementation provides, and the streaming/usage plumbing.
//! It has no HTTP server dependency; the axum adapter lives in
//! `inference-api-axum`.

pub mod batch;
pub mod dialect;
pub mod engine;
pub mod error;
pub mod service;
pub mod stream;
pub mod testkit;
pub mod types;

pub use engine::{CallContext, ChatStream, Engine, Principal};
pub use error::{ApiError, ErrorKind, UpstreamError};
pub use service::{ApiObserver, CallOutcome, InferenceService, Limits};
pub use types::*;
