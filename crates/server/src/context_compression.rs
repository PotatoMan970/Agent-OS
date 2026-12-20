//! Managed billion-context compression proxy.
//!
//! When the `bili` command from billion-context is installed, Agent OS starts
//! it on a loopback port and sends model traffic through its `/bili/` prefix.
//! The proxy injects context-management tools and owns compression, so the
//! local `compact_context` fallback stays off while the proxy is active.
//!
//! Install: `npm install -g billion-context --prefix=~/.local`
//! Project: https://github.com/ranxianglei/billion-context

use std::net::{Ipv4Addr, SocketAddr, TcpListener as StdTcpListener};
use std::path::PathBuf;
use std::process::Stdio;
use std::time::Duration;

use serde_json::{Map, Value, json};
use sqlx::{Row, SqlitePool};

use crate::config::Config;

const DEFAULT_PORT: u16 = 18_787;
const DEFAULT_CONTEXT_LIMIT: i64 = 100_000;

/// A running billion-context proxy process.
pub struct ContextProxy {
    pub base_url: String,
    child: tokio::process::Child,
}

impl ContextProxy {
    pub async fn shutdown(mut self) {
        let _ = self.child.kill().await;
        let _ = self.child.wait().await;
    }
}

/// Compression is on by default when `bili` is installed. Set
/// `AGENT_OS_CONTEXT_COMPRESSION=off` to use local compaction again.
pub fn enabled() -> bool {
    !matches!(
        std::env::var("AGENT_OS_CONTEXT_COMPRESSION")
            .unwrap_or_default()
            .trim()
            .to_ascii_lowercase()
            .as_str(),
        "0" | "off" | "false" | "no" | "disabled"
    )
}

pub fn find_bili() -> Option<PathBuf> {
    if let Some(path) = std::env::var_os("AGENT_OS_BILI_BIN") {
        let path = PathBuf::from(path);
        if path.is_file() {
            return Some(path);
        }
    }
    if let Some(home) = std::env::var_os("HOME") {
        let path = PathBuf::from(home).join(".local/bin/bili");
        if path.is_file() {
            return Some(path);
        }
    }
    let path_var = std::env::var_os("PATH")?;
    std::env::split_paths(&path_var)
        .map(|dir| dir.join("bili"))
        .find(|candidate| candidate.is_file())
}

fn pick_port() -> Option<u16> {
    let start = std::env::var("AGENT_OS_BILI_PORT")
        .ok()
        .and_then(|value| value.trim().parse::<u16>().ok())
        .unwrap_or(DEFAULT_PORT);
    for offset in 0..20 {
        let Some(port) = start.checked_add(offset) else {
            break;
        };
        if port == 0 {
            continue;
        }
        let addr = SocketAddr::from((Ipv4Addr::LOCALHOST, port));
        if StdTcpListener::bind(addr).is_ok() {
            return Some(port);
        }
    }
    None
}

type ProviderModelRow = (String, String, Option<String>, Option<i64>);

async fn provider_rows(pool: &SqlitePool) -> Vec<ProviderModelRow> {
    let result = sqlx::query(
        "SELECT p.base_url AS base_url, p.kind AS kind, m.model_name AS model_name,
                m.context_window AS context_window
         FROM provider p
         LEFT JOIN model m ON m.provider_id = p.id
         WHERE p.enabled = 1",
    )
    .fetch_all(pool)
    .await;
    match result {
        Ok(rows) => rows
            .into_iter()
            .map(|row| {
                (
                    row.get::<String, _>("base_url"),
                    row.get::<String, _>("kind"),
                    row.get::<Option<String>, _>("model_name"),
                    row.get::<Option<i64>, _>("context_window"),
                )
            })
            .collect(),
        Err(error) => {
            tracing::warn!(%error, "could not load providers for billion-context routes");
            Vec::new()
        }
    }
}

fn build_routes(rows: &[ProviderModelRow]) -> (Map<String, Value>, Option<i64>) {
    let mut routes: Map<String, Value> = Map::new();
    let mut max_context: Option<i64> = None;
    for (base_url, kind, model_name, context_window) in rows {
        let key = base_url.trim_end_matches('/').to_owned();
        if key.is_empty() {
            continue;
        }
        let protocol = if kind == "anthropic" {
            "anthropic"
        } else {
            "openai"
        };
        let entry = routes
            .entry(key)
            .or_insert_with(|| json!({"protocol": protocol, "models": {}}));
        let Some(model_name) = model_name
            .as_deref()
            .map(str::trim)
            .filter(|name| !name.is_empty())
        else {
            continue;
        };
        let Some(context) = context_window.filter(|value| *value > 0) else {
            continue;
        };
        if let Some(models) = entry.get_mut("models").and_then(Value::as_object_mut) {
            models.insert(model_name.to_owned(), json!({"context": context}));
        }
        max_context = Some(max_context.map_or(context, |current| current.max(context)));
    }
    (routes, max_context)
}

fn context_limit(known_max: Option<i64>) -> i64 {
    if let Ok(raw) = std::env::var("AGENT_OS_CONTEXT_LIMIT")
        && let Ok(value) = raw.trim().parse::<i64>()
        && value >= 2_048
    {
        return value;
    }
    known_max.unwrap_or(DEFAULT_CONTEXT_LIMIT)
}

fn build_config(port: u16, routes: Map<String, Value>, limit: i64) -> Value {
    json!({
        "port": port,
        "host": "127.0.0.1",
        "autoUpdate": false,
        "advisoryCheck": false,
        "log": true,
        "providers": routes,
        "compress": {
            "modelContextLimit": limit,
            "maxContextLimit": "75%",
            "emergencyThresholdPercent": "95%"
        }
    })
}

/// Start the proxy if it is installed and enabled. Returns `None` when the
/// local compaction fallback should stay in use.
pub async fn start(config: &Config, pool: &SqlitePool) -> Option<ContextProxy> {
    if !enabled() {
        tracing::info!("billion-context compression is disabled");
        return None;
    }
    let Some(binary) = find_bili() else {
        tracing::warn!(
            "billion-context is not installed; using local context compaction. Install: npm install -g billion-context --prefix=~/.local"
        );
        return None;
    };
    let Some(port) = pick_port() else {
        tracing::warn!("no free loopback port for billion-context; using local context compaction");
        return None;
    };
    let dir = config.data_dir.join("billion-context");
    let sessions = dir.join("sessions");
    if let Err(error) = tokio::fs::create_dir_all(&sessions).await {
        tracing::warn!(%error, "could not create billion-context data folder; using local context compaction");
        return None;
    }
    let rows = provider_rows(pool).await;
    let (routes, max_context) = build_routes(&rows);
    let limit = context_limit(max_context);
    let config_path = dir.join("config.json");
    let config_json = build_config(port, routes, limit);
    if let Err(error) = tokio::fs::write(
        &config_path,
        serde_json::to_vec_pretty(&config_json).unwrap_or_default(),
    )
    .await
    {
        tracing::warn!(%error, "could not write billion-context config; using local context compaction");
        return None;
    }

    let log_path = dir.join("proxy.log");
    let log = match std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(&log_path)
    {
        Ok(file) => file,
        Err(error) => {
            tracing::warn!(%error, "could not open billion-context log; using local context compaction");
            return None;
        }
    };
    let log_err = match log.try_clone() {
        Ok(file) => file,
        Err(error) => {
            tracing::warn!(%error, "could not open billion-context log; using local context compaction");
            return None;
        }
    };
    let mut command = tokio::process::Command::new(&binary);
    command
        .arg("--config")
        .arg(&config_path)
        .arg("--no-auto-update")
        .env("BILI_SESSIONS_DIR", &sessions)
        .env("ACP_LOG_FILE", &log_path)
        .env("ACP_AUTO_UPDATE", "0")
        .env("BILI_ADVISORY_CHECK", "0")
        .stdin(Stdio::null())
        .stdout(Stdio::from(log))
        .stderr(Stdio::from(log_err))
        .kill_on_drop(true);
    let mut child = match command.spawn() {
        Ok(child) => child,
        Err(error) => {
            tracing::warn!(%error, "could not start billion-context; using local context compaction");
            return None;
        }
    };

    let base_url = format!("http://127.0.0.1:{port}");
    let health_url = format!("{base_url}/__bili/health");
    let client = reqwest::Client::builder()
        .no_proxy()
        .timeout(Duration::from_secs(2))
        .build()
        .unwrap_or_default();
    let mut ready = false;
    for _ in 0..80 {
        if let Ok(Some(status)) = child.try_wait() {
            tracing::warn!(?status, log = %log_path.display(), "billion-context proxy exited early");
            break;
        }
        if let Ok(response) = client.get(&health_url).send().await
            && response.status().is_success()
            && let Ok(value) = response.json::<Value>().await
            && value.get("ok").and_then(Value::as_bool) == Some(true)
        {
            ready = true;
            break;
        }
        tokio::time::sleep(Duration::from_millis(250)).await;
    }
    if !ready {
        let _ = child.kill().await;
        let _ = child.wait().await;
        tracing::warn!(
            log = %log_path.display(),
            "billion-context proxy did not become ready; using local context compaction"
        );
        return None;
    }
    tracing::info!(
        %base_url,
        limit,
        log = %log_path.display(),
        "billion-context compression proxy is ready"
    );
    Some(ContextProxy { base_url, child })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn builds_routes_and_context_limit() {
        let rows = vec![
            (
                "https://api.example.test/v1/".to_owned(),
                "openai_compatible".to_owned(),
                Some("model-a".to_owned()),
                Some(100_000),
            ),
            (
                "https://api.example.test/v1/".to_owned(),
                "openai_compatible".to_owned(),
                Some("model-b".to_owned()),
                None,
            ),
            (
                "https://anthropic.example.test/v1".to_owned(),
                "anthropic".to_owned(),
                Some("claude".to_owned()),
                Some(200_000),
            ),
        ];
        let (routes, max) = build_routes(&rows);
        assert_eq!(max, Some(200_000));
        assert_eq!(routes["https://api.example.test/v1"]["protocol"], "openai");
        assert_eq!(
            routes["https://api.example.test/v1"]["models"]["model-a"]["context"],
            100_000
        );
        assert!(
            routes["https://api.example.test/v1"]["models"]
                .get("model-b")
                .is_none()
        );
        assert_eq!(
            routes["https://anthropic.example.test/v1"]["protocol"],
            "anthropic"
        );
        let config = build_config(18_787, routes, 100_000);
        assert_eq!(config["compress"]["modelContextLimit"], 100_000);
        assert_eq!(config["port"], 18_787);
    }

    #[test]
    fn local_limit_falls_back_to_100k() {
        assert_eq!(context_limit(None), 100_000);
        assert_eq!(context_limit(Some(8_192)), 8_192);
    }
}
