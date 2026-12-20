//! Full reset to defaults. Keeps the owner login so the user stays signed in.

use std::path::Path;

use serde_json::{Value, json};
use sqlx::SqlitePool;

use crate::agents::{self, MAIN_AGENT_ID};
use crate::audit::{self, AuditEntry};
use crate::browser;
use crate::error::ApiError;
use crate::settings;
use crate::state::AppState;
use crate::util::now_iso;

const DEFAULT_PROVIDERS: [(&str, &str, &str, &str, &str, &str); 5] = [
    (
        "10000000-0000-4000-8000-000000000001",
        "Ollama",
        "ollama",
        "local",
        "http://127.0.0.1:11434/v1",
        "ollama",
    ),
    (
        "10000000-0000-4000-8000-000000000002",
        "llama.cpp",
        "llama_cpp",
        "local",
        "http://127.0.0.1:8080/v1",
        "llama_cpp",
    ),
    (
        "10000000-0000-4000-8000-000000000003",
        "OpenAI",
        "openai",
        "cloud",
        "https://api.openai.com/v1",
        "openai",
    ),
    (
        "10000000-0000-4000-8000-000000000004",
        "Anthropic",
        "anthropic",
        "cloud",
        "https://api.anthropic.com/v1",
        "anthropic",
    ),
    (
        "10000000-0000-4000-8000-000000000005",
        "OpenRouter",
        "openrouter",
        "cloud",
        "https://openrouter.ai/api/v1",
        "openrouter",
    ),
];

const CLEAR_STATEMENTS: [&str; 34] = [
    "DELETE FROM approval",
    "DELETE FROM tool_call",
    "DELETE FROM agent_run",
    "DELETE FROM room",
    "DELETE FROM chat_event",
    "DELETE FROM chat",
    "DELETE FROM conversation_reset",
    "DELETE FROM task",
    "DELETE FROM project_agent",
    "DELETE FROM project",
    "DELETE FROM skill_version",
    "DELETE FROM skill",
    "DELETE FROM artifact",
    "DELETE FROM job_run",
    "DELETE FROM job",
    "DELETE FROM event",
    "DELETE FROM memory_fts",
    "DELETE FROM memory",
    "DELETE FROM notification",
    "DELETE FROM push_subscription",
    "DELETE FROM runner_command",
    "DELETE FROM runner_pairing",
    "DELETE FROM runner",
    "DELETE FROM suggestion",
    "DELETE FROM activity_event",
    "DELETE FROM audit_event",
    "DELETE FROM mcp_server",
    "DELETE FROM model_usage",
    "DELETE FROM model",
    "DELETE FROM provider",
    "DELETE FROM agent_version",
    "DELETE FROM agent",
    "DELETE FROM tool",
    "DELETE FROM system_secrets",
];

/// Close browsers, clear the database and local files, then restore defaults.
pub async fn reset_everything(state: &AppState, actor: &str) -> Result<Value, ApiError> {
    browser::close_all_sessions().await;
    reset_data(&state.pool, &state.config.data_dir, actor).await
}

/// Same as `reset_everything` without touching live browser sessions.
pub async fn reset_data(
    pool: &SqlitePool,
    data_dir: &Path,
    actor: &str,
) -> Result<Value, ApiError> {
    let now = now_iso();
    let mut tx = pool
        .begin()
        .await
        .map_err(|e| ApiError::internal(e, "begin reset"))?;
    for statement in CLEAR_STATEMENTS {
        sqlx::query(statement)
            .execute(&mut *tx)
            .await
            .map_err(|e| ApiError::internal(e, "clear table during reset"))?;
    }
    sqlx::query(
        "DELETE FROM system_metadata WHERE key NOT IN ('instance_id', 'installed_at', 'schema_baseline')",
    )
    .execute(&mut *tx)
    .await
    .map_err(|e| ApiError::internal(e, "clear system metadata during reset"))?;
    let default_settings = settings::default_settings_json();
    sqlx::query("UPDATE owner_settings SET settings_json = ?1, updated_at = ?2 WHERE id = 1")
        .bind(crate::util::to_json(&default_settings))
        .bind(&now)
        .execute(&mut *tx)
        .await
        .map_err(|e| ApiError::internal(e, "reset owner settings"))?;
    for (id, name, kind, locality, base_url, builtin_key) in DEFAULT_PROVIDERS {
        sqlx::query(
            "INSERT INTO provider (id, name, kind, locality, base_url, builtin_key, enabled, status, created_at, updated_at) VALUES (?1, ?2, ?3, ?4, ?5, ?6, 1, 'unconfigured', ?7, ?7)",
        )
        .bind(id)
        .bind(name)
        .bind(kind)
        .bind(locality)
        .bind(base_url)
        .bind(builtin_key)
        .bind(&now)
        .execute(&mut *tx)
        .await
        .map_err(|e| ApiError::internal(e, "restore default provider"))?;
    }
    tx.commit()
        .await
        .map_err(|e| ApiError::internal(e, "commit reset"))?;

    crate::tools::register_builtin_tools(pool)
        .await
        .map_err(|e| ApiError::internal(e, "restore built-in tools after reset"))?;
    agents::create_main_agent(pool, actor).await?;

    for folder in ["artifacts", "workspaces", "browser-profiles"] {
        let target = data_dir.join(folder);
        if tokio::fs::try_exists(&target).await.unwrap_or(false) {
            let _ = tokio::fs::remove_dir_all(&target).await;
        }
    }

    let _ = audit::record(
        pool,
        AuditEntry {
            actor,
            action: "system.reset",
            target: Some("all"),
            policy_decision: Some("ALLOW"),
            details: json!({"reset": "everything to defaults"}),
            correlation_id: None,
        },
    )
    .await;
    let _ = audit::activity(
        pool,
        "owner",
        Some(actor),
        "User",
        "system.reset",
        "system",
        Some("all"),
        "Reset everything to defaults",
    )
    .await;
    Ok(json!({
        "ok": true,
        "reset_at": now,
        "main_agent_id": MAIN_AGENT_ID,
        "summary": "Removed all other agents, cleared chats, tasks, memory, jobs, projects, skills, artifacts and history, and restored default settings, tools and providers. You stay signed in; backups are kept."
    }))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::db;

    #[tokio::test]
    async fn reset_clears_data_and_restores_defaults() {
        let dir = tempfile::tempdir().unwrap();
        let db_path = dir.path().join("agent-os.db");
        let pool = db::connect(&db_path).await.unwrap();
        db::migrate(&pool).await.unwrap();
        db::seed(&pool).await.unwrap();
        crate::tools::register_builtin_tools(&pool).await.unwrap();
        agents::create_main_agent(&pool, "owner").await.unwrap();
        let input = agents::template_input("research").unwrap();
        agents::create_agent(&pool, &input, false, "owner", None)
            .await
            .unwrap();
        let now = now_iso();
        sqlx::query(
            "INSERT INTO memory (id, scope_type, title, content, created_at, observed_at, updated_at) VALUES ('m1', 'owner', 'Title', 'Content', ?1, ?1, ?1)",
        )
        .bind(&now)
        .execute(&pool)
        .await
        .unwrap();
        let agent_count: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM agent")
            .fetch_one(&pool)
            .await
            .unwrap();
        assert_eq!(agent_count, 2);

        reset_data(&pool, dir.path(), "owner").await.unwrap();

        let agent_count: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM agent")
            .fetch_one(&pool)
            .await
            .unwrap();
        assert_eq!(agent_count, 1);
        let main = agents::require_agent(&pool, MAIN_AGENT_ID).await.unwrap();
        assert_eq!(main.name, "Main Orchestrator");
        let memories: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM memory")
            .fetch_one(&pool)
            .await
            .unwrap();
        assert_eq!(memories, 0);
        let tasks: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM task")
            .fetch_one(&pool)
            .await
            .unwrap();
        assert_eq!(tasks, 0);
        let providers: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM provider")
            .fetch_one(&pool)
            .await
            .unwrap();
        assert_eq!(providers, 5);
        let tools: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM tool")
            .fetch_one(&pool)
            .await
            .unwrap();
        assert!(tools > 0);
        let settings = settings::load_settings(&pool).await.unwrap();
        assert_eq!(settings.profile.display_name, "User");
    }
}
