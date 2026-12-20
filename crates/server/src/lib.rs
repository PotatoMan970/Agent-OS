//! Agent OS control plane library.
//!
//! The server is the single owner control plane: authentication, durable
//! tasks and runs, model providers, deterministic policy and approvals, jobs
//! and workflows, memory, skills, artifacts, tools, local runners, backups,
//! and the PWA HTTP boundary.

pub mod agents;
pub mod artifacts;
pub mod audit;
pub mod auth;
pub mod backup;
pub mod browser;
pub mod browser_extensions;
pub mod computer;
pub mod config;
pub mod context_compression;
pub mod db;
pub mod error;
pub mod jobs;
pub mod llm;
pub mod logging;
pub mod mcp;
pub mod memory;
pub mod memory_review;
pub mod middleware;
pub mod notifications;
pub mod ops;
pub mod policy;
pub mod projects;
pub mod providers;
pub mod push;
pub mod reset;
pub mod rooms;
pub mod routes;
pub mod runners;
pub mod settings;
pub mod skills;
pub mod state;
pub mod tasks;
pub mod tools;
pub mod util;
pub mod vault;
pub mod worker;

pub use state::AppState;

use axum::Router;

/// Build the complete HTTP application: health checks, API, and PWA assets.
pub fn app(state: AppState) -> Router {
    routes::router(state)
}
