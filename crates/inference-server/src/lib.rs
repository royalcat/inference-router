#![allow(clippy::result_large_err)]

//! inference-router server.

pub mod app;
pub mod batch;
pub mod bootstrap;
pub mod catalog_loader;
pub mod cli;
pub mod config;
pub mod crypto;
pub mod db;
pub mod live;
pub mod manage;
pub mod mcp;
pub mod observer;
pub mod oidc;
pub mod sessions;
pub mod store;
pub mod tokens;
pub mod ui;
