//! Projects: long-running outcomes with objectives, milestones, instructions,
//! linked agents, tasks, memories, and artifacts.

use serde::Deserialize;
use serde_json::{Value, json};
use sqlx::{Row, SqlitePool};

use crate::audit;
use crate::error::ApiError;
use crate::util::{new_id, now_iso, to_json};

#[derive(Debug, Deserialize)]
pub struct ProjectInput {
    pub name: String,
    #[serde(default)]
    pub description: String,
    #[serde(default)]
    pub instructions: String,
    #[serde(default)]
    pub objectives: Vec<Value>,
    #[serde(default)]
    pub milestones: Vec<Value>,
    #[serde(default)]
    pub repository_refs: Vec<Value>,
}

#[derive(Debug, Deserialize)]
pub struct ProjectUpdate {
    #[serde(default)]
    pub name: Option<String>,
    #[serde(default)]
    pub description: Option<String>,
    #[serde(default)]
    pub instructions: Option<String>,
    #[serde(default)]
    pub objectives: Option<Vec<Value>>,
    #[serde(default)]
    pub milestones: Option<Vec<Value>>,
    #[serde(default)]
    pub repository_refs: Option<Vec<Value>>,
    #[serde(default)]
    pub status: Option<String>,
}

fn validate_name(name: &str) -> Result<&str, ApiError> {
    let trimmed = name.trim();
    if trimmed.is_empty() || trimmed.chars().count() > 120 {
        return Err(ApiError::bad_request(
            "invalid_project",
            "Project name is required and must be 120 characters or fewer.",
        ));
    }
    Ok(trimmed)
}

async fn project_row(pool: &SqlitePool, id: &str) -> Result<Option<Value>, ApiError> {
    let row = sqlx::query("SELECT * FROM project WHERE id = ?1")
        .bind(id)
        .fetch_optional(pool)
        .await
        .map_err(|e| ApiError::internal(e, "get project"))?;
    let Some(row) = row else { return Ok(None) };
    let agent_rows = sqlx::query("SELECT agent_id FROM project_agent WHERE project_id = ?1")
        .bind(id)
        .fetch_all(pool)
        .await
        .map_err(|e| ApiError::internal(e, "project agents"))?;
    let agents: Vec<String> = agent_rows.iter().map(|row| row.get("agent_id")).collect();
    let task_count: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM task WHERE project_id = ?1")
        .bind(id)
        .fetch_one(pool)
        .await
        .map_err(|e| ApiError::internal(e, "project task count"))?;
    let memory_count: i64 =
        sqlx::query_scalar("SELECT COUNT(*) FROM memory WHERE scope_type = 'project' AND scope_id = ?1 AND status = 'active'")
            .bind(id)
            .fetch_one(pool)
            .await
            .map_err(|e| ApiError::internal(e, "project memory count"))?;
    let artifact_count: i64 =
        sqlx::query_scalar("SELECT COUNT(*) FROM artifact WHERE project_id = ?1")
            .bind(id)
            .fetch_one(pool)
            .await
            .map_err(|e| ApiError::internal(e, "project artifact count"))?;
    Ok(Some(json!({
        "id": row.get::<String, _>("id"),
        "name": row.get::<String, _>("name"),
        "description": row.get::<String, _>("description"),
        "instructions": row.get::<String, _>("instructions"),
        "status": row.get::<String, _>("status"),
        "objectives": crate::util::parse_json(&row.get::<String, _>("objectives_json")),
        "milestones": crate::util::parse_json(&row.get::<String, _>("milestones_json")),
        "repository_refs": crate::util::parse_json(&row.get::<String, _>("repository_refs_json")),
        "agent_ids": agents,
        "task_count": task_count,
        "memory_count": memory_count,
        "artifact_count": artifact_count,
        "created_at": row.get::<String, _>("created_at"),
        "updated_at": row.get::<String, _>("updated_at"),
    })))
}

pub async fn create_project(
    pool: &SqlitePool,
    input: &ProjectInput,
    actor: &str,
) -> Result<Value, ApiError> {
    let name = validate_name(&input.name)?;
    if input.description.chars().count() > 4000 || input.instructions.chars().count() > 20000 {
        return Err(ApiError::bad_request(
            "invalid_project",
            "Project description or instructions are too long.",
        ));
    }
    let id = new_id();
    let now = now_iso();
    sqlx::query(
        "INSERT INTO project (id, name, description, instructions, status, objectives_json, milestones_json, repository_refs_json, created_at, updated_at)
         VALUES (?1, ?2, ?3, ?4, 'active', ?5, ?6, ?7, ?8, ?8)",
    )
    .bind(&id)
    .bind(name)
    .bind(input.description.trim())
    .bind(input.instructions.trim())
    .bind(to_json(&input.objectives))
    .bind(to_json(&input.milestones))
    .bind(to_json(&input.repository_refs))
    .bind(&now)
    .execute(pool)
    .await
    .map_err(|e| ApiError::internal(e, "create project"))?;
    let _ = audit::activity(
        pool,
        "owner",
        Some(actor),
        "Owner",
        "project.created",
        "project",
        Some(&id),
        &format!("Created project {name}"),
    )
    .await;
    project_row(pool, &id)
        .await?
        .ok_or_else(|| ApiError::internal("project missing after create", "create_project"))
}

pub async fn get_project(pool: &SqlitePool, id: &str) -> Result<Option<Value>, ApiError> {
    project_row(pool, id).await
}

pub async fn list_projects(pool: &SqlitePool) -> Result<Vec<Value>, ApiError> {
    let rows =
        sqlx::query("SELECT id FROM project ORDER BY status = 'active' DESC, updated_at DESC")
            .fetch_all(pool)
            .await
            .map_err(|e| ApiError::internal(e, "list projects"))?;
    let mut out = Vec::with_capacity(rows.len());
    for row in rows {
        let id: String = row.get("id");
        if let Some(project) = project_row(pool, &id).await? {
            out.push(project);
        }
    }
    Ok(out)
}

pub async fn update_project(
    pool: &SqlitePool,
    id: &str,
    input: &ProjectUpdate,
    actor: &str,
) -> Result<Value, ApiError> {
    let current = project_row(pool, id)
        .await?
        .ok_or_else(|| ApiError::not_found("Project not found."))?;
    let name = match &input.name {
        Some(name) => validate_name(name)?.to_owned(),
        None => current["name"].as_str().unwrap_or_default().to_owned(),
    };
    let status = match input.status.as_deref() {
        Some("active") => "active",
        Some("paused") => "paused",
        Some("archived") => "archived",
        Some("completed") => "completed",
        Some(_) => {
            return Err(ApiError::bad_request(
                "invalid_project",
                "Status must be active, paused, completed, or archived.",
            ));
        }
        None => current["status"].as_str().unwrap_or("active"),
    };
    let pick = |field: &str, fallback: Value| -> Value {
        match field {
            "description" => input
                .description
                .as_ref()
                .map(|value| json!(value.trim()))
                .unwrap_or(fallback),
            "instructions" => input
                .instructions
                .as_ref()
                .map(|value| json!(value.trim()))
                .unwrap_or(fallback),
            "objectives" => input
                .objectives
                .as_ref()
                .map(|value| json!(value))
                .unwrap_or(fallback),
            "milestones" => input
                .milestones
                .as_ref()
                .map(|value| json!(value))
                .unwrap_or(fallback),
            "repository_refs" => input
                .repository_refs
                .as_ref()
                .map(|value| json!(value))
                .unwrap_or(fallback),
            _ => fallback,
        }
    };
    let description = pick("description", current["description"].clone());
    let instructions = pick("instructions", current["instructions"].clone());
    let objectives = pick("objectives", current["objectives"].clone());
    let milestones = pick("milestones", current["milestones"].clone());
    let repositories = pick("repository_refs", current["repository_refs"].clone());

    if description.as_str().unwrap_or("").chars().count() > 4000
        || instructions.as_str().unwrap_or("").chars().count() > 20000
    {
        return Err(ApiError::bad_request(
            "invalid_project",
            "Project description or instructions are too long.",
        ));
    }

    sqlx::query(
        "UPDATE project SET name = ?1, description = ?2, instructions = ?3, status = ?4, objectives_json = ?5, milestones_json = ?6, repository_refs_json = ?7, updated_at = ?8 WHERE id = ?9",
    )
    .bind(&name)
    .bind(description.as_str().unwrap_or(""))
    .bind(instructions.as_str().unwrap_or(""))
    .bind(status)
    .bind(to_json(&objectives))
    .bind(to_json(&milestones))
    .bind(to_json(&repositories))
    .bind(now_iso())
    .bind(id)
    .execute(pool)
    .await
    .map_err(|e| ApiError::internal(e, "update project"))?;
    let _ = audit::activity(
        pool,
        "owner",
        Some(actor),
        "Owner",
        "project.updated",
        "project",
        Some(id),
        &format!("Updated project {name}"),
    )
    .await;
    project_row(pool, id)
        .await?
        .ok_or_else(|| ApiError::internal("project missing after update", "update_project"))
}

pub async fn link_agent(
    pool: &SqlitePool,
    project_id: &str,
    agent_id: &str,
) -> Result<Value, ApiError> {
    let project_exists: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM project WHERE id = ?1")
        .bind(project_id)
        .fetch_one(pool)
        .await
        .map_err(|e| ApiError::internal(e, "check project"))?;
    if project_exists == 0 {
        return Err(ApiError::not_found("Project not found."));
    }
    let agent_exists: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM agent WHERE id = ?1")
        .bind(agent_id)
        .fetch_one(pool)
        .await
        .map_err(|e| ApiError::internal(e, "check agent"))?;
    if agent_exists == 0 {
        return Err(ApiError::not_found("Agent not found."));
    }
    sqlx::query("INSERT OR IGNORE INTO project_agent (project_id, agent_id) VALUES (?1, ?2)")
        .bind(project_id)
        .bind(agent_id)
        .execute(pool)
        .await
        .map_err(|e| ApiError::internal(e, "link agent"))?;
    project_row(pool, project_id)
        .await?
        .ok_or_else(|| ApiError::internal("project missing", "link_agent"))
}

pub async fn unlink_agent(
    pool: &SqlitePool,
    project_id: &str,
    agent_id: &str,
) -> Result<Value, ApiError> {
    sqlx::query("DELETE FROM project_agent WHERE project_id = ?1 AND agent_id = ?2")
        .bind(project_id)
        .bind(agent_id)
        .execute(pool)
        .await
        .map_err(|e| ApiError::internal(e, "unlink agent"))?;
    project_row(pool, project_id)
        .await?
        .ok_or_else(|| ApiError::not_found("Project not found."))
}

pub async fn project_instruction_block(
    pool: &SqlitePool,
    project_id: &str,
) -> Result<Option<String>, ApiError> {
    let row = sqlx::query("SELECT name, description, instructions FROM project WHERE id = ?1")
        .bind(project_id)
        .fetch_optional(pool)
        .await
        .map_err(|e| ApiError::internal(e, "read project context"))?;
    let Some(row) = row else { return Ok(None) };
    let name: String = row.get("name");
    let description: String = row.get("description");
    let instructions: String = row.get("instructions");
    if description.trim().is_empty() && instructions.trim().is_empty() {
        return Ok(None);
    }
    Ok(Some(format!(
        "Project: {name}\nProject description: {description}\nProject instructions: {instructions}"
    )))
}
