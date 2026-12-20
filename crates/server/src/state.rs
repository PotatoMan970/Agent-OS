//! Shared application state for the control plane.

use std::sync::Arc;
use std::time::{Duration, Instant};

use chrono::{DateTime, Utc};
use sqlx::SqlitePool;

use crate::config::Config;

#[derive(Clone)]
pub struct AppState {
    pub config: Arc<Config>,
    pub pool: SqlitePool,
    pub http: reqwest::Client,
    pub started_at: DateTime<Utc>,
    pub started: Instant,
    /// Loopback base URL of the billion-context proxy, when it is running.
    pub context_proxy: Option<String>,
}

impl AppState {
    pub fn new(config: Config, pool: SqlitePool) -> Self {
        let http = reqwest::Client::builder()
            .redirect(reqwest::redirect::Policy::none())
            .connect_timeout(Duration::from_secs(10))
            .user_agent(concat!("AgentOS/", env!("CARGO_PKG_VERSION")))
            .build()
            .unwrap_or_else(|_| reqwest::Client::new());
        Self {
            config: Arc::new(config),
            pool,
            http,
            started_at: Utc::now(),
            started: Instant::now(),
            context_proxy: None,
        }
    }

    pub fn with_context_proxy(mut self, base_url: Option<String>) -> Self {
        self.context_proxy = base_url;
        self
    }
}
