//! Scoped memory with full-text recall (SQLite FTS5) and hard scope checks.
//!
//! Memories are scoped to the owner, shared workspace, an agent, a project, or
//! a task. Agents may only write scopes listed in their versioned
//! `memory_policy.write` and read scopes listed in `memory_policy.read`.

use serde::Deserialize;
use serde_json::{Value, json};
use sqlx::{Row, SqlitePool};

use crate::agents::AgentView;
use crate::audit;
use crate::error::ApiError;
use crate::util::{new_id, now_iso, truncate};

pub const SCOPES: [&str; 5] = ["owner", "shared", "agent", "project", "task"];

#[derive(Debug, Clone)]
pub struct MemoryRow {
    pub id: String,
    pub scope_type: String,
    pub scope_id: Option<String>,
    pub title: String,
    pub content: String,
    pub content_type: String,
    pub source_type: String,
    pub source_ref: Option<String>,
    pub confidence: f64,
    pub sensitivity: String,
    pub status: String,
    pub author: String,
    pub created_at: String,
    pub observed_at: String,
    pub last_verified_at: Option<String>,
    pub updated_at: String,
}

impl MemoryRow {
    fn from_row(row: &sqlx::sqlite::SqliteRow) -> Self {
        Self {
            id: row.get("id"),
            scope_type: row.get("scope_type"),
            scope_id: row.get("scope_id"),
            title: row.get("title"),
            content: row.get("content"),
            content_type: row.get("content_type"),
            source_type: row.get("source_type"),
            source_ref: row.get("source_ref"),
            confidence: row.get("confidence"),
            sensitivity: row.get("sensitivity"),
            status: row.get("status"),
            author: row.get("author"),
            created_at: row.get("created_at"),
            observed_at: row.get("observed_at"),
            last_verified_at: row.get("last_verified_at"),
            updated_at: row.get("updated_at"),
        }
    }

    pub fn view(&self) -> Value {
        json!({
            "id": self.id,
            "scope_type": self.scope_type,
            "scope_id": self.scope_id,
            "title": self.title,
            "content": self.content,
            "content_type": self.content_type,
            "source_type": self.source_type,
            "source_ref": self.source_ref,
            "confidence": self.confidence,
            "sensitivity": self.sensitivity,
            "status": self.status,
            "author": self.author,
            "created_at": self.created_at,
            "observed_at": self.observed_at,
            "last_verified_at": self.last_verified_at,
            "updated_at": self.updated_at,
        })
    }
}

#[derive(Debug, Deserialize)]
pub struct MemoryInput {
    pub title: String,
    pub content: String,
    #[serde(default)]
    pub scope_type: Option<String>,
    #[serde(default)]
    pub scope_id: Option<String>,
    #[serde(default)]
    pub content_type: Option<String>,
    #[serde(default)]
    pub source_type: Option<String>,
    #[serde(default)]
    pub source_ref: Option<String>,
    #[serde(default)]
    pub confidence: Option<f64>,
    #[serde(default)]
    pub sensitivity: Option<String>,
}

/// Server-side access context for a run. None means owner access.
#[derive(Debug, Clone)]
pub struct MemoryAccess {
    pub read_scopes: Vec<String>,
    pub write_scopes: Vec<String>,
    pub agent_id: Option<String>,
    pub project_id: Option<String>,
    pub task_id: Option<String>,
}

impl MemoryAccess {
    pub fn for_agent(agent: &AgentView, project_id: Option<&str>, task_id: Option<&str>) -> Self {
        let list = |key: &str, fallback: &[&str]| -> Vec<String> {
            agent
                .memory_policy
                .get(key)
                .and_then(Value::as_array)
                .map(|items| {
                    items
                        .iter()
                        .filter_map(Value::as_str)
                        .map(str::to_owned)
                        .collect()
                })
                .unwrap_or_else(|| fallback.iter().map(|s| (*s).to_owned()).collect())
        };
        let mut write_scopes = list("write", &["agent", "task"]);
        if agent.is_main {
            for scope in ["shared", "owner"] {
                if !write_scopes.iter().any(|item| item == scope) {
                    write_scopes.push(scope.to_owned());
                }
            }
        }
        Self {
            read_scopes: list("read", &["agent", "project", "shared"]),
            write_scopes,
            agent_id: Some(agent.id.clone()),
            project_id: project_id.map(str::to_owned),
            task_id: task_id.map(str::to_owned),
        }
    }

    pub fn owner() -> Self {
        Self {
            read_scopes: SCOPES.iter().map(|s| (*s).to_owned()).collect(),
            write_scopes: SCOPES.iter().map(|s| (*s).to_owned()).collect(),
            agent_id: None,
            project_id: None,
            task_id: None,
        }
    }

    pub fn can_read(&self, row: &MemoryRow) -> bool {
        if !self.read_scopes.contains(&row.scope_type) {
            return false;
        }
        match row.scope_type.as_str() {
            "agent" => self.agent_id.is_some() && row.scope_id == self.agent_id,
            "project" => self.project_id.is_some() && row.scope_id == self.project_id,
            "task" => self.task_id.is_some() && row.scope_id == self.task_id,
            "shared" | "owner" => true,
            _ => false,
        }
    }
}

fn validate_input(
    input: &MemoryInput,
) -> Result<(String, String, String, Option<String>), ApiError> {
    let title = input.title.trim();
    let content = input.content.trim();
    if title.is_empty() || title.chars().count() > 160 {
        return Err(ApiError::bad_request(
            "invalid_memory",
            "Memory title is required and must be 160 characters or fewer.",
        ));
    }
    if content.is_empty() || content.chars().count() > 20_000 {
        return Err(ApiError::bad_request(
            "invalid_memory",
            "Memory content is required and must be 20,000 characters or fewer.",
        ));
    }
    let scope_type = input
        .scope_type
        .clone()
        .unwrap_or_else(|| "agent".to_owned());
    if !SCOPES.contains(&scope_type.as_str()) {
        return Err(ApiError::bad_request(
            "invalid_memory",
            "Scope must be owner, shared, agent, project, or task.",
        ));
    }
    let scope_id = input
        .scope_id
        .as_deref()
        .map(str::trim)
        .filter(|value| !value.is_empty())
        .map(str::to_owned);
    if matches!(scope_type.as_str(), "agent" | "project" | "task") && scope_id.is_none() {
        return Err(ApiError::bad_request(
            "invalid_memory",
            "This memory scope needs a scope_id.",
        ));
    }
    if matches!(scope_type.as_str(), "owner" | "shared") && scope_id.is_some() {
        return Err(ApiError::bad_request(
            "invalid_memory",
            "Owner and shared memories must not have a scope_id.",
        ));
    }
    Ok((title.to_owned(), content.to_owned(), scope_type, scope_id))
}

fn validate_content_type(value: Option<&str>) -> Result<&'static str, ApiError> {
    match value.unwrap_or("fact") {
        "fact" => Ok("fact"),
        "preference" => Ok("preference"),
        "decision" => Ok("decision"),
        "procedure" => Ok("procedure"),
        "constraint" => Ok("constraint"),
        "observation" => Ok("observation"),
        "episode" => Ok("episode"),
        _ => Err(ApiError::bad_request(
            "invalid_memory",
            "Unsupported memory content type.",
        )),
    }
}

fn validate_sensitivity(value: Option<&str>) -> Result<&'static str, ApiError> {
    match value.unwrap_or("normal") {
        "normal" => Ok("normal"),
        "private" => Ok("private"),
        "restricted" => Ok("restricted"),
        _ => Err(ApiError::bad_request(
            "invalid_memory",
            "Sensitivity must be normal, private, or restricted.",
        )),
    }
}

fn validate_confidence(value: Option<f64>) -> Result<f64, ApiError> {
    let confidence = value.unwrap_or(0.7);
    if !confidence.is_finite() || !(0.0..=1.0).contains(&confidence) {
        return Err(ApiError::bad_request(
            "invalid_memory",
            "Confidence must be between 0 and 1.",
        ));
    }
    Ok(confidence)
}

pub async fn save_memory(
    pool: &SqlitePool,
    input: &MemoryInput,
    access: &MemoryAccess,
    author: &str,
    source_type: &str,
    source_ref: Option<&str>,
) -> Result<Value, ApiError> {
    let (title, content, scope_type, scope_id) = validate_input(input)?;
    if !access.write_scopes.contains(&scope_type) {
        return Err(ApiError::forbidden(
            "memory_scope_denied",
            format!("Writing `{scope_type}` memory is not allowed by this agent's memory policy."),
        ));
    }
    // Agents cannot plant memories into a different agent/task/project scope.
    if access.agent_id.is_some() {
        match scope_type.as_str() {
            "agent" if scope_id != access.agent_id => {
                return Err(ApiError::forbidden(
                    "memory_scope_denied",
                    "Agents may only write their own agent scope.",
                ));
            }
            "project" if scope_id != access.project_id => {
                return Err(ApiError::forbidden(
                    "memory_scope_denied",
                    "Agents may only write the active project scope.",
                ));
            }
            "task" if scope_id != access.task_id => {
                return Err(ApiError::forbidden(
                    "memory_scope_denied",
                    "Agents may only write the active task scope.",
                ));
            }
            _ => {}
        }
    }
    let content_type = validate_content_type(input.content_type.as_deref())?;
    let sensitivity = validate_sensitivity(input.sensitivity.as_deref())?;
    let confidence = validate_confidence(input.confidence)?;
    let id = new_id();
    let now = now_iso();
    sqlx::query(
        "INSERT INTO memory (id, scope_type, scope_id, title, content, content_type, source_type, source_ref, confidence, sensitivity, status, author, created_at, observed_at, last_verified_at, updated_at)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, 'active', ?11, ?12, ?12, ?12, ?12)",
    )
    .bind(&id)
    .bind(&scope_type)
    .bind(&scope_id)
    .bind(&title)
    .bind(&content)
    .bind(content_type)
    .bind(source_type)
    .bind(source_ref)
    .bind(confidence)
    .bind(sensitivity)
    .bind(author)
    .bind(&now)
    .execute(pool)
    .await
    .map_err(|e| ApiError::internal(e, "insert memory"))?;
    sqlx::query("INSERT INTO memory_fts (memory_id, title, content) VALUES (?1, ?2, ?3)")
        .bind(&id)
        .bind(&title)
        .bind(&content)
        .execute(pool)
        .await
        .map_err(|e| ApiError::internal(e, "index memory"))?;

    let _ = audit::activity(
        pool,
        if access.agent_id.is_some() {
            "agent"
        } else {
            "owner"
        },
        Some(author),
        author,
        "memory.saved",
        "memory",
        Some(&id),
        &format!("Saved {scope_type} memory: {}", truncate(&title, 80)),
    )
    .await;

    let row = sqlx::query("SELECT * FROM memory WHERE id = ?1")
        .bind(&id)
        .fetch_one(pool)
        .await
        .map_err(|e| ApiError::internal(e, "read memory"))?;
    Ok(MemoryRow::from_row(&row).view())
}

fn fts_query(query: &str) -> Option<String> {
    let terms: Vec<String> = query
        .split(|ch: char| !ch.is_alphanumeric() && ch != '_')
        .filter(|term| term.chars().count() >= 2)
        .take(12)
        .map(|term| format!("\"{}\"", term.replace('"', "")))
        .collect();
    if terms.is_empty() {
        None
    } else {
        Some(terms.join(" OR "))
    }
}

fn like_pattern(query: &str) -> String {
    let cleaned: String = query
        .chars()
        .filter(|ch| !matches!(ch, '%' | '_' | '\\'))
        .take(80)
        .collect();
    format!("%{}%", cleaned.trim())
}

/// Search memories. Owner searches pass `MemoryAccess::owner()` or None to see
/// everything. Agent searches are filtered through `MemoryAccess::can_read`.
pub async fn search_memory(
    pool: &SqlitePool,
    query: &str,
    access: Option<&MemoryAccess>,
    scope_filter: Option<(&str, Option<&str>)>,
    limit: i64,
) -> Result<Vec<Value>, ApiError> {
    let limit = limit.clamp(1, 50);
    let query = query.trim();
    let rows = match fts_query(query) {
        Some(match_expr) => {
            let result = sqlx::query(
                "SELECT m.*, bm25(memory_fts) AS rank FROM memory_fts JOIN memory m ON m.id = memory_fts.memory_id WHERE memory_fts MATCH ?1 AND m.status = 'active' ORDER BY rank ASC, m.updated_at DESC LIMIT 200",
            )
            .bind(&match_expr)
            .fetch_all(pool)
            .await;
            match result {
                Ok(rows) => rows,
                Err(_) => {
                    // Invalid MATCH expression falls back to substring search.
                    sqlx::query(
                        "SELECT * FROM memory WHERE status = 'active' AND (title LIKE ?1 ESCAPE '\\' OR content LIKE ?1 ESCAPE '\\') ORDER BY updated_at DESC LIMIT 200",
                    )
                    .bind(like_pattern(query))
                    .fetch_all(pool)
                    .await
                    .map_err(|e| ApiError::internal(e, "fallback memory search"))?
                }
            }
        }
        None => sqlx::query(
            "SELECT * FROM memory WHERE status = 'active' ORDER BY updated_at DESC LIMIT 200",
        )
        .fetch_all(pool)
        .await
        .map_err(|e| ApiError::internal(e, "list recent memories"))?,
    };

    let mut out = Vec::new();
    for row in rows {
        let memory = MemoryRow::from_row(&row);
        if let Some(access) = access
            && !access.can_read(&memory)
        {
            continue;
        }
        if let Some((scope_type, scope_id)) = scope_filter {
            if memory.scope_type != scope_type {
                continue;
            }
            if let Some(scope_id) = scope_id
                && memory.scope_id.as_deref() != Some(scope_id)
            {
                continue;
            }
        }
        let mut view = memory.view();
        if let Ok(rank) = row.try_get::<f64, _>("rank") {
            view["rank"] = json!(rank);
        }
        out.push(view);
        if out.len() as i64 >= limit {
            break;
        }
    }
    Ok(out)
}

pub async fn list_memories(
    pool: &SqlitePool,
    scope_type: Option<&str>,
    scope_id: Option<&str>,
    status: Option<&str>,
    limit: i64,
) -> Result<Vec<Value>, ApiError> {
    let rows = sqlx::query(
        "SELECT * FROM memory WHERE (?1 IS NULL OR scope_type = ?1) AND (?2 IS NULL OR scope_id = ?2) AND (?3 IS NULL OR status = ?3) ORDER BY updated_at DESC LIMIT ?4",
    )
    .bind(scope_type)
    .bind(scope_id)
    .bind(status)
    .bind(limit.clamp(1, 200))
    .fetch_all(pool)
    .await
    .map_err(|e| ApiError::internal(e, "list memories"))?;
    Ok(rows
        .iter()
        .map(|row| MemoryRow::from_row(row).view())
        .collect())
}

pub async fn verify_memory(pool: &SqlitePool, id: &str) -> Result<Value, ApiError> {
    let result = sqlx::query(
        "UPDATE memory SET last_verified_at = ?1, updated_at = ?1 WHERE id = ?2 AND status = 'active'",
    )
    .bind(now_iso())
    .bind(id)
    .execute(pool)
    .await
    .map_err(|e| ApiError::internal(e, "verify memory"))?;
    if result.rows_affected() == 0 {
        return Err(ApiError::not_found("Memory not found."));
    }
    get_memory(pool, id)
        .await?
        .ok_or_else(|| ApiError::not_found("Memory not found."))
}

pub async fn get_memory(pool: &SqlitePool, id: &str) -> Result<Option<Value>, ApiError> {
    let row = sqlx::query("SELECT * FROM memory WHERE id = ?1")
        .bind(id)
        .fetch_optional(pool)
        .await
        .map_err(|e| ApiError::internal(e, "get memory"))?;
    Ok(row.as_ref().map(|row| MemoryRow::from_row(row).view()))
}

/// Owner correction or agent edit; updates the FTS index in the same flow.
pub async fn update_memory(
    pool: &SqlitePool,
    id: &str,
    title: Option<&str>,
    content: Option<&str>,
) -> Result<Value, ApiError> {
    let Some(current) = get_memory(pool, id).await? else {
        return Err(ApiError::not_found("Memory not found."));
    };
    let new_title = title
        .map(str::trim)
        .filter(|v| !v.is_empty())
        .map(str::to_owned)
        .unwrap_or_else(|| current["title"].as_str().unwrap_or_default().to_owned());
    let new_content = content
        .map(str::trim)
        .filter(|v| !v.is_empty())
        .map(str::to_owned)
        .unwrap_or_else(|| current["content"].as_str().unwrap_or_default().to_owned());
    if new_title.chars().count() > 160 || new_content.chars().count() > 20_000 {
        return Err(ApiError::bad_request(
            "invalid_memory",
            "Memory title or content is too long.",
        ));
    }
    sqlx::query("UPDATE memory SET title = ?1, content = ?2, updated_at = ?3 WHERE id = ?4")
        .bind(&new_title)
        .bind(&new_content)
        .bind(now_iso())
        .bind(id)
        .execute(pool)
        .await
        .map_err(|e| ApiError::internal(e, "update memory"))?;
    sqlx::query("DELETE FROM memory_fts WHERE memory_id = ?1")
        .bind(id)
        .execute(pool)
        .await
        .map_err(|e| ApiError::internal(e, "reindex memory delete"))?;
    sqlx::query("INSERT INTO memory_fts (memory_id, title, content) VALUES (?1, ?2, ?3)")
        .bind(id)
        .bind(&new_title)
        .bind(&new_content)
        .execute(pool)
        .await
        .map_err(|e| ApiError::internal(e, "reindex memory"))?;
    get_memory(pool, id)
        .await?
        .ok_or_else(|| ApiError::not_found("Memory not found."))
}

/// Forget removes the memory and its search index row completely.
pub async fn forget_memory(pool: &SqlitePool, id: &str, actor: &str) -> Result<(), ApiError> {
    let Some(current) = get_memory(pool, id).await? else {
        return Err(ApiError::not_found("Memory not found."));
    };
    sqlx::query("DELETE FROM memory_fts WHERE memory_id = ?1")
        .bind(id)
        .execute(pool)
        .await
        .map_err(|e| ApiError::internal(e, "delete memory index"))?;
    sqlx::query("DELETE FROM memory WHERE id = ?1")
        .bind(id)
        .execute(pool)
        .await
        .map_err(|e| ApiError::internal(e, "delete memory"))?;
    let _ = audit::record(
        pool,
        audit::AuditEntry {
            actor,
            action: "memory.forgotten",
            target: Some(id),
            policy_decision: Some("ALLOW"),
            details: json!({"scope_type": current["scope_type"], "title": current["title"]}),
            correlation_id: None,
        },
    )
    .await;
    Ok(())
}

pub async fn memory_stats(pool: &SqlitePool) -> Result<Value, ApiError> {
    let rows = sqlx::query(
        "SELECT scope_type, COUNT(*) AS count FROM memory WHERE status = 'active' GROUP BY scope_type",
    )
    .fetch_all(pool)
    .await
    .map_err(|e| ApiError::internal(e, "memory stats"))?;
    let mut by_scope = serde_json::Map::new();
    for row in rows {
        by_scope.insert(
            row.get::<String, _>("scope_type"),
            json!(row.get::<i64, _>("count")),
        );
    }
    Ok(json!({"by_scope": by_scope}))
}

/// Retrieve a small, relevant memory block for a run. Empty when nothing is
/// shared or stored.
pub async fn context_for_run(
    pool: &SqlitePool,
    agent: &AgentView,
    query: &str,
    project_id: Option<&str>,
    task_id: Option<&str>,
) -> Result<Vec<Value>, ApiError> {
    let access = MemoryAccess::for_agent(agent, project_id, task_id);
    let mut memories = search_memory(pool, query, Some(&access), None, 6).await?;
    memories.truncate(6);
    Ok(memories
        .into_iter()
        .map(|memory| {
            json!({
                "id": memory["id"],
                "scope": memory["scope_type"],
                "title": memory["title"],
                "content": truncate(memory["content"].as_str().unwrap_or(""), 1500),
                "content_type": memory["content_type"],
                "confidence": memory["confidence"],
                "last_verified_at": memory["last_verified_at"],
            })
        })
        .collect())
}
