//! Relay Hub: a self-hosted MCP endpoint, Apple Health write queue and private web UI for the Relay iPhone app.
//!
//! The library serves the same hub the `relay-hub` command line runs, so the desktop app can embed it in-process:
//! open a [`Store`], build [`Settings`], and serve [`Hub::router`].

// Handlers return `Result<_, Response>` so a refusal reads as an early return; the large error variant only exists
// on the error path.
#![allow(clippy::result_large_err)]

pub mod agents;
pub mod app;
pub mod assets;
pub mod cli;
pub mod config;
pub mod dashboards;
pub mod desktop;
pub mod device_api;
pub mod http;
pub mod ingest;
pub mod mcp;
pub mod meals;
pub mod nutrients;
pub mod nutrition;
pub mod oauth;
pub mod pyjson;
pub mod secrets;
pub mod store;
pub mod summaries;
pub mod time;
pub mod tools;
pub mod web;

/// This hub's version, reported to MCP clients, the web UI and in the plugin's version.
pub const VERSION: &str = env!("CARGO_PKG_VERSION");

pub use app::{Hub, ServerControl, serve};
pub use config::Settings;
pub use desktop::{DesktopBackend, DesktopMode};
pub use store::Store;
