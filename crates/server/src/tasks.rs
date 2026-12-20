//! Durable tasks and agent runs, including delegated child tasks and
//! parent/child result delivery.

use std::collections::{HashSet, VecDeque};

use serde_json::{Value, json};
use sqlx::{Row, SqlitePool};

use crate::agents::{self, AgentView, MAIN_AGENT_ID};
use crate::audit::{self, AuditEntry};
use crate::error::ApiError;
use crate::rooms;
use crate::state::AppState;
use crate::util::{new_id, now_iso, truncate};

pub const TASK_STATUSES: [&str; 7] = [
    "queued",
    "running",
    "waiting_approval",
    "waiting_user",
    "completed",
    "failed",
    "cancelled",
];
pub const ACTIVE_RUN_STATUSES: [&str; 5] = [
    "queued",
    "running",
    "waiting_approval",
    "waiting_children",
    "waiting_user",
];

#[derive(Debug, Clone)]
pub struct DelegationContext<'a> {
    pub task_id: &'a str,
    pub run_id: &'a str,
    pub root_task_id: &'a str,
    pub root_run_id: &'a str,
    pub agent: &'a AgentView,
    pub depth: i64,
    pub project_id: Option<&'a str>,
    pub self_edit: bool,
}

pub struct NewTask {
    pub title: String,
    pub description: String,
    pub category: String,
    pub priority: i64,
    pub project_id: Option<String>,
    pub agent_id: Option<String>,
    pub created_by: String,
    pub actor_name: String,
    pub parent_task_id: Option<String>,
    pub parent_run_id: Option<String>,
    pub root_task_id: Option<String>,
    pub root_run_id: Option<String>,
    pub depth: i64,
    pub trigger_kind: String,
    pub context: Value,
    pub acceptance_criteria: Vec<String>,
    pub max_depth: Option<i64>,
    pub delegated_tools: Option<Vec<String>>,
    pub chat_id: Option<String>,
}

pub fn validate_task_fields(title: &str, description: &str) -> Result<(), ApiError> {
    if title.trim().is_empty() || title.chars().count() > 200 {
        return Err(ApiError::bad_request(
            "invalid_task",
            "Task title is required and must be 200 characters or fewer.",
        ));
    }
    if description.trim().is_empty() || description.chars().count() > 20_000 {
        return Err(ApiError::bad_request(
            "invalid_task",
            "Task description is required and must be 20,000 characters or fewer.",
        ));
    }
    Ok(())
}

/// Create a task and its first queued run. Returns `(task_id, run_id, view)`.
pub async fn create_task_with_run(
    state: &AppState,
    spec: NewTask,
) -> Result<(String, String, Value), ApiError> {
    validate_task_fields(&spec.title, &spec.description)?;
    let category = spec.category.trim().to_ascii_lowercase();
    if category.is_empty() || category.chars().count() > 40 {
        return Err(ApiError::bad_request(
            "invalid_task",
            "Category must be 1 to 40 characters.",
        ));
    }
    if !(0..=3).contains(&spec.priority) {
        return Err(ApiError::bad_request(
            "invalid_task",
            "Priority must be between 0 and 3.",
        ));
    }
    if let Some(project_id) = &spec.project_id {
        let exists: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM project WHERE id = ?1")
            .bind(project_id)
            .fetch_one(&state.pool)
            .await
            .map_err(|e| ApiError::internal(e, "validate task project"))?;
        if exists == 0 {
            return Err(ApiError::not_found("Project not found."));
        }
    }
    let agent_id = spec
        .agent_id
        .clone()
        .unwrap_or_else(|| MAIN_AGENT_ID.to_owned());
    let agent = agents::require_agent(&state.pool, &agent_id).await?;
    if agent.status != "active" {
        return Err(ApiError::conflict(
            "agent_not_active",
            "The assigned agent is not active.",
        ));
    }

    let task_id = new_id();
    let run_id = new_id();
    let now = now_iso();
    let root_task_id = spec.root_task_id.clone().unwrap_or_else(|| task_id.clone());
    let root_run_id = spec.root_run_id.clone().unwrap_or_else(|| run_id.clone());
    let context_pack = json!({
        "depth": spec.depth,
        "project_id": spec.project_id,
        "actor_kind": spec.created_by,
        "max_depth": spec.max_depth,
        "delegated_tools": spec.delegated_tools,
    });

    let mut tx = state
        .pool
        .begin()
        .await
        .map_err(|e| ApiError::internal(e, "begin task create"))?;
    sqlx::query(
        "INSERT INTO task (id, title, description, category, project_id, parent_task_id, parent_run_id, root_task_id, created_by, assigned_agent_id, status, priority, acceptance_criteria_json, context_json, delegated_tools_json, max_depth, chat_id, created_at, updated_at)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, 'queued', ?11, ?12, ?13, ?14, ?15, ?16, ?17, ?17)",
    )
    .bind(&task_id)
    .bind(spec.title.trim())
    .bind(spec.description.trim())
    .bind(&category)
    .bind(&spec.project_id)
    .bind(&spec.parent_task_id)
    .bind(&spec.parent_run_id)
    .bind(&root_task_id)
    .bind(&spec.created_by)
    .bind(&agent.id)
    .bind(spec.priority)
    .bind(crate::util::to_json(&spec.acceptance_criteria))
    .bind(crate::util::to_json(&spec.context))
    .bind(spec.delegated_tools.as_ref().map(crate::util::to_json))
    .bind(spec.max_depth)
    .bind(&spec.chat_id)
    .bind(&now)
    .execute(&mut *tx)
    .await
    .map_err(|e| ApiError::internal(e, "insert task"))?;
    sqlx::query(
        "INSERT INTO agent_run (id, task_id, agent_id, agent_version_id, status, parent_run_id, root_run_id, trigger_kind, context_pack_json, state_json, attempt, max_attempts, available_at, created_at, updated_at)
         VALUES (?1, ?2, ?3, ?4, 'queued', ?5, ?6, ?7, ?8, '{}', 1, 2, ?9, ?9, ?9)",
    )
    .bind(&run_id)
    .bind(&task_id)
    .bind(&agent.id)
    .bind(&agent.version_id)
    .bind(&spec.parent_run_id)
    .bind(&root_run_id)
    .bind(&spec.trigger_kind)
    .bind(crate::util::to_json(&context_pack))
    .bind(&now)
    .execute(&mut *tx)
    .await
    .map_err(|e| ApiError::internal(e, "insert run"))?;
    tx.commit()
        .await
        .map_err(|e| ApiError::internal(e, "commit task create"))?;

    if let Some(chat_id) = &spec.chat_id {
        let auto_title = if spec.created_by == "owner" && spec.parent_task_id.is_none() {
            truncate(&spec.title.trim().replace('\n', " "), 60)
        } else {
            String::new()
        };
        let _ = sqlx::query(
            "UPDATE chat SET updated_at = ?1, title = CASE WHEN ?2 != '' AND title IN ('', 'New chat') THEN ?2 ELSE title END WHERE id = ?3",
        )
        .bind(&now)
        .bind(&auto_title)
        .bind(chat_id)
        .execute(&state.pool)
        .await;
    }

    let _ = audit::activity(
        &state.pool,
        if spec.created_by == "agent" {
            "agent"
        } else {
            "owner"
        },
        None,
        &spec.actor_name,
        "task.created",
        "task",
        Some(&task_id),
        &format!("Created task: {}", truncate(&spec.title, 100)),
    )
    .await;

    let view = task_detail(&state.pool, &task_id)
        .await?
        .ok_or_else(|| ApiError::internal("task missing after create", "create_task_with_run"))?;
    Ok((task_id, run_id, view))
}

/// Owner-created task from the chat composer or tasks API.
pub async fn create_owner_task(
    state: &AppState,
    args: &Value,
    actor: &str,
) -> Result<Value, ApiError> {
    let description = args
        .get("description")
        .or_else(|| args.get("prompt"))
        .and_then(Value::as_str)
        .unwrap_or("")
        .trim()
        .to_owned();
    let title = args
        .get("title")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|title| !title.is_empty())
        .map(str::to_owned)
        .unwrap_or_else(|| truncate(&description.replace('\n', " "), 72));
    let category = args
        .get("category")
        .and_then(Value::as_str)
        .unwrap_or("general")
        .to_owned();
    let priority = args.get("priority").and_then(Value::as_i64).unwrap_or(1);
    let project_id = args
        .get("project_id")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|id| !id.is_empty())
        .map(str::to_owned);
    let agent_id = args
        .get("agent_id")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|id| !id.is_empty())
        .map(str::to_owned);
    let effective_agent = agent_id.clone().unwrap_or_else(|| MAIN_AGENT_ID.to_owned());
    let requested_chat = args
        .get("chat_id")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|id| !id.is_empty())
        .map(str::to_owned);
    let chat_id = match requested_chat {
        Some(id) => {
            let owner: Option<String> =
                sqlx::query_scalar("SELECT agent_id FROM chat WHERE id = ?1")
                    .bind(&id)
                    .fetch_optional(&state.pool)
                    .await
                    .map_err(|e| ApiError::internal(e, "validate chat"))?;
            if owner.as_deref() != Some(effective_agent.as_str()) {
                return Err(ApiError::not_found("Chat not found for this agent."));
            }
            Some(id)
        }
        None => Some(ensure_default_chat(&state.pool, &effective_agent).await?),
    };
    let acceptance: Vec<String> = args
        .get("acceptance_criteria")
        .and_then(Value::as_array)
        .map(|items| {
            items
                .iter()
                .filter_map(Value::as_str)
                .map(str::to_owned)
                .collect()
        })
        .unwrap_or_default();

    let mut context = args
        .get("context")
        .cloned()
        .filter(Value::is_object)
        .unwrap_or_else(|| json!({}));
    if args.get("self_edit").and_then(Value::as_bool) == Some(true) {
        context["self_edit"] = json!(true);
    }
    let spec = NewTask {
        title,
        description: description.clone(),
        category,
        priority,
        project_id: project_id.clone(),
        agent_id,
        created_by: "owner".to_owned(),
        actor_name: "Owner".to_owned(),
        parent_task_id: None,
        parent_run_id: None,
        root_task_id: None,
        root_run_id: None,
        depth: 0,
        trigger_kind: "owner".to_owned(),
        context,
        acceptance_criteria: acceptance,
        max_depth: None,
        delegated_tools: None,
        chat_id,
    };
    let (task_id, _run_id, view) = create_task_with_run(state, spec).await?;
    let display_name = crate::settings::load_settings(&state.pool)
        .await
        .map(|settings| settings.profile.display_name)
        .unwrap_or_else(|_| "User".to_owned());
    let display_name = if display_name.trim().is_empty() {
        "User".to_owned()
    } else {
        display_name
    };
    let _ = rooms::post_message(
        &state.pool,
        &task_id,
        "owner",
        Some(actor),
        &display_name,
        "message",
        &description,
    )
    .await;
    let _ = project_id;
    Ok(view)
}

fn capability_score(agent: &AgentView, category: &str) -> i64 {
    let lower_category = category.to_ascii_lowercase();
    let tokens: Vec<&str> = lower_category
        .split(|ch: char| !ch.is_alphanumeric())
        .filter(|token| token.len() >= 3)
        .collect();
    let haystack = format!(
        "{} {} {}",
        agent.name.to_ascii_lowercase(),
        agent.description.to_ascii_lowercase(),
        agent.capability_profile.to_string().to_ascii_lowercase()
    );
    let task_types = agent
        .capability_profile
        .get("task_types")
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default();
    let mut score = 0;
    if task_types
        .iter()
        .filter_map(Value::as_str)
        .any(|task_type| task_type.eq_ignore_ascii_case(&lower_category))
    {
        score += 20;
    }
    for token in &tokens {
        if haystack.contains(token) {
            score += 5;
        }
    }
    score
}

async fn pick_delegate_target(
    pool: &SqlitePool,
    category: &str,
    parent_agent_id: &str,
) -> Result<AgentView, ApiError> {
    let candidates = agents::list_agents(pool).await?;
    let mut eligible: Vec<AgentView> = candidates
        .into_iter()
        .filter(|agent| agent.status == "active" && !agent.is_main && agent.id != parent_agent_id)
        .collect();
    if eligible.is_empty() {
        return Err(ApiError::conflict(
            "no_specialist_available",
            "No active specialist agent is available. Create one first or pass agent_id explicitly.",
        ));
    }
    eligible.sort_by_key(|agent| {
        (
            -capability_score(agent, category),
            agent.name.to_ascii_lowercase(),
        )
    });
    Ok(eligible.remove(0))
}

/// Delegate a task to any other active agent from inside an agent run.
pub async fn delegate_child(
    state: &AppState,
    parent: &DelegationContext<'_>,
    args: &Value,
    handoff: bool,
) -> Result<Value, ApiError> {
    let title = args
        .get("title")
        .and_then(Value::as_str)
        .unwrap_or("")
        .trim()
        .to_owned();
    let description = args
        .get("description")
        .and_then(Value::as_str)
        .unwrap_or("")
        .trim()
        .to_owned();
    validate_task_fields(&title, &description)?;
    let category = args
        .get("category")
        .and_then(Value::as_str)
        .unwrap_or("general")
        .trim()
        .to_ascii_lowercase();
    let priority = args
        .get("priority")
        .and_then(Value::as_i64)
        .unwrap_or(1)
        .clamp(0, 3);

    let target = match args
        .get("agent_id")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|id| !id.is_empty())
    {
        Some(id) => {
            if id == parent.agent.id {
                return Err(ApiError::bad_request(
                    "delegation_to_self_denied",
                    "An agent cannot delegate a task to itself.",
                ));
            }
            let agent = agents::require_agent(&state.pool, id).await?;
            if agent.status != "active" {
                return Err(ApiError::conflict(
                    "agent_not_active",
                    "The target agent is not active.",
                ));
            }
            agent
        }
        None => pick_delegate_target(&state.pool, &category, &parent.agent.id).await?,
    };

    let target_chat_id = ensure_default_chat(&state.pool, &target.id).await?;
    let event_title = title.clone();
    let spec = NewTask {
        title,
        description: description.clone(),
        category,
        priority,
        project_id: parent.project_id.map(str::to_owned),
        agent_id: Some(target.id.clone()),
        created_by: "agent".to_owned(),
        actor_name: parent.agent.name.clone(),
        parent_task_id: Some(parent.task_id.to_owned()),
        parent_run_id: Some(parent.run_id.to_owned()),
        root_task_id: Some(parent.root_task_id.to_owned()),
        root_run_id: Some(parent.root_run_id.to_owned()),
        depth: parent.depth + 1,
        trigger_kind: if handoff { "handoff" } else { "delegation" }.to_owned(),
        context: json!({
            "delegated_by_agent_id": parent.agent.id,
            "delegated_by_run_id": parent.run_id,
            "handoff": handoff,
            "self_edit": parent.self_edit,
        }),
        acceptance_criteria: vec![],
        max_depth: None,
        delegated_tools: None,
        chat_id: Some(target_chat_id),
    };
    let (task_id, run_id, _view) = create_task_with_run(state, spec).await?;
    let _ = rooms::post_message(
        &state.pool,
        &task_id,
        "agent",
        Some(&parent.agent.id),
        &parent.agent.name,
        "delegation",
        &description,
    )
    .await;
    if let Ok(Some(parent_chat_id)) = chat_for_task(&state.pool, parent.task_id).await {
        let content = format!(
            "{} delegated task \"{}\" to {}",
            parent.agent.name,
            truncate(&event_title, 120),
            target.name
        );
        let _ = append_chat_event(
            &state.pool,
            &parent.agent.id,
            Some(&parent_chat_id),
            Some(parent.task_id),
            "delegated",
            &content,
            json!({
                "target_agent_id": target.id,
                "target_agent_name": target.name,
                "task_title": event_title,
                "child_task_id": task_id
            }),
        )
        .await;
    }
    let _ = audit::record(
        &state.pool,
        AuditEntry {
            actor: &format!("agent:{}", parent.agent.id),
            action: "task.delegated",
            target: Some(&task_id),
            policy_decision: Some("ALLOW"),
            details: json!({
                "parent_task_id": parent.task_id,
                "parent_run_id": parent.run_id,
                "target_agent_id": target.id,
                "target_agent_name": target.name,
                "handoff": handoff,
                "depth": parent.depth + 1,
            }),
            correlation_id: None,
        },
    )
    .await;
    Ok(json!({
        "task_id": task_id,
        "run_id": run_id,
        "agent_id": target.id,
        "agent_name": target.name,
        "status": "queued",
        "message": "Child task created. Its result will be delivered to this run when all children finish.",
    }))
}

fn run_view(row: &sqlx::sqlite::SqliteRow) -> Value {
    json!({
        "id": row.get::<String, _>("id"),
        "task_id": row.get::<String, _>("task_id"),
        "agent_id": row.get::<String, _>("agent_id"),
        "agent_version_id": row.get::<String, _>("agent_version_id"),
        "status": row.get::<String, _>("status"),
        "parent_run_id": row.get::<Option<String>, _>("parent_run_id"),
        "root_run_id": row.get::<Option<String>, _>("root_run_id"),
        "trigger_kind": row.get::<String, _>("trigger_kind"),
        "model_provider_id": row.get::<Option<String>, _>("model_provider_id"),
        "model_name": row.get::<Option<String>, _>("model_name"),
        "result": row.get::<Option<String>, _>("result"),
        "error": row.get::<Option<String>, _>("error"),
        "error_category": row.get::<Option<String>, _>("error_category"),
        "attempt": row.get::<i64, _>("attempt"),
        "max_attempts": row.get::<i64, _>("max_attempts"),
        "started_at": row.get::<Option<String>, _>("started_at"),
        "ended_at": row.get::<Option<String>, _>("ended_at"),
        "created_at": row.get::<String, _>("created_at"),
        "updated_at": row.get::<String, _>("updated_at"),
    })
}

pub async fn get_run(pool: &SqlitePool, run_id: &str) -> Result<Option<Value>, ApiError> {
    let row = sqlx::query(
        "SELECT r.*, COALESCE(a.name, r.agent_id) AS agent_name FROM agent_run r LEFT JOIN agent a ON a.id = r.agent_id WHERE r.id = ?1",
    )
    .bind(run_id)
    .fetch_optional(pool)
    .await
    .map_err(|e| ApiError::internal(e, "get run"))?;
    let Some(row) = row else { return Ok(None) };
    let mut view = run_view(&row);
    view["agent_name"] = json!(row.get::<String, _>("agent_name"));
    let calls = sqlx::query("SELECT * FROM tool_call WHERE run_id = ?1 ORDER BY created_at ASC")
        .bind(run_id)
        .fetch_all(pool)
        .await
        .map_err(|e| ApiError::internal(e, "run tool calls"))?;
    let calls: Vec<Value> = calls
        .iter()
        .map(|call| {
            json!({
                "id": call.get::<String, _>("id"),
                "tool_id": call.get::<String, _>("tool_id"),
                "tool_version": call.get::<i64, _>("tool_version"),
                "decision": call.get::<String, _>("decision"),
                "status": call.get::<String, _>("status"),
                "risk_score": call.get::<i64, _>("risk_score"),
                "risk": crate::util::parse_json(&call.get::<String, _>("risk_json")),
                "policy": crate::util::parse_json(&call.get::<String, _>("policy_json")),
                "arguments": crate::util::parse_json(&call.get::<String, _>("arguments_json")),
                "result": call.get::<Option<String>, _>("result"),
                "error": call.get::<Option<String>, _>("error"),
                "approval_id": call.get::<Option<String>, _>("approval_id"),
                "correlation_id": call.get::<Option<String>, _>("correlation_id"),
                "started_at": call.get::<Option<String>, _>("started_at"),
                "ended_at": call.get::<Option<String>, _>("ended_at"),
                "created_at": call.get::<String, _>("created_at"),
            })
        })
        .collect();
    view["tool_calls"] = Value::Array(calls);
    let state = crate::util::parse_json(&row.get::<String, _>("state_json"));
    view["message_count"] = json!(
        state
            .get("messages")
            .and_then(Value::as_array)
            .map(|m| m.len())
            .unwrap_or(0)
    );
    Ok(Some(view))
}

/// Task view with its runs, assigned agent name, and current status.
pub async fn task_detail(pool: &SqlitePool, id: &str) -> Result<Option<Value>, ApiError> {
    let row = sqlx::query(
        "SELECT t.*, COALESCE(a.name, t.assigned_agent_id) AS agent_name FROM task t LEFT JOIN agent a ON a.id = t.assigned_agent_id WHERE t.id = ?1",
    )
    .bind(id)
    .fetch_optional(pool)
    .await
    .map_err(|e| ApiError::internal(e, "get task"))?;
    let Some(row) = row else { return Ok(None) };
    let runs_rows = sqlx::query(
        "SELECT r.*, COALESCE(a.name, r.agent_id) AS agent_name FROM agent_run r LEFT JOIN agent a ON a.id = r.agent_id WHERE r.task_id = ?1 ORDER BY r.created_at ASC",
    )
    .bind(id)
    .fetch_all(pool)
    .await
    .map_err(|e| ApiError::internal(e, "task runs"))?;
    let runs: Vec<Value> = runs_rows
        .iter()
        .map(|run| {
            let mut view = run_view(run);
            view["agent_name"] = json!(run.get::<String, _>("agent_name"));
            view
        })
        .collect();
    let latest = runs.last().cloned();
    let active_run_id = runs
        .iter()
        .rev()
        .find(|run| {
            run["status"].as_str().is_some_and(|status| {
                matches!(
                    status,
                    "queued" | "running" | "waiting_approval" | "waiting_children" | "waiting_user"
                )
            })
        })
        .and_then(|run| run["id"].as_str().map(str::to_owned));
    let child_count: i64 =
        sqlx::query_scalar("SELECT COUNT(*) FROM task WHERE parent_task_id = ?1")
            .bind(id)
            .fetch_one(pool)
            .await
            .map_err(|e| ApiError::internal(e, "task child count"))?;
    Ok(Some(json!({
        "id": row.get::<String, _>("id"),
        "title": row.get::<String, _>("title"),
        "description": row.get::<String, _>("description"),
        "category": row.get::<String, _>("category"),
        "project_id": row.get::<Option<String>, _>("project_id"),
        "parent_task_id": row.get::<Option<String>, _>("parent_task_id"),
        "parent_run_id": row.get::<Option<String>, _>("parent_run_id"),
        "root_task_id": row.get::<Option<String>, _>("root_task_id"),
        "chat_id": row.get::<Option<String>, _>("chat_id"),
        "created_by": row.get::<String, _>("created_by"),
        "assigned_agent_id": row.get::<Option<String>, _>("assigned_agent_id"),
        "agent_name": row.get::<Option<String>, _>("agent_name"),
        "status": row.get::<String, _>("status"),
        "priority": row.get::<i64, _>("priority"),
        "acceptance_criteria": crate::util::parse_json(&row.get::<String, _>("acceptance_criteria_json")),
        "context": crate::util::parse_json(&row.get::<String, _>("context_json")),
        "delegated_tools": row.get::<Option<String>, _>("delegated_tools_json").map(|raw| crate::util::parse_json(&raw)),
        "result": row.get::<Option<String>, _>("result"),
        "error": row.get::<Option<String>, _>("error"),
        "thinking": row.get::<Option<String>, _>("thinking"),
        "live_content": row.get::<String, _>("live_content"),
        "live_thinking": row.get::<String, _>("live_thinking"),
        "created_at": row.get::<String, _>("created_at"),
        "updated_at": row.get::<String, _>("updated_at"),
        "completed_at": row.get::<Option<String>, _>("completed_at"),
        "runs": runs,
        "latest_run": latest,
        "active_run_id": active_run_id,
        "child_count": child_count,
    })))
}

pub async fn list_tasks(
    pool: &SqlitePool,
    status: Option<&str>,
    project_id: Option<&str>,
    agent_id: Option<&str>,
    limit: i64,
) -> Result<Vec<Value>, ApiError> {
    let rows = sqlx::query(
        "SELECT id FROM task WHERE (?1 IS NULL OR status = ?1) AND (?2 IS NULL OR project_id = ?2) AND (?3 IS NULL OR assigned_agent_id = ?3) ORDER BY created_at DESC LIMIT ?4",
    )
    .bind(status)
    .bind(project_id)
    .bind(agent_id)
    .bind(limit.clamp(1, 200))
    .fetch_all(pool)
    .await
    .map_err(|e| ApiError::internal(e, "list tasks"))?;
    let mut out = Vec::with_capacity(rows.len());
    for row in rows {
        let id: String = row.get("id");
        if let Some(task) = task_detail(pool, &id).await? {
            out.push(task);
        }
    }
    Ok(out)
}

fn chat_view(row: &sqlx::sqlite::SqliteRow) -> Value {
    json!({
        "id": row.get::<String, _>("id"),
        "agent_id": row.get::<String, _>("agent_id"),
        "title": row.get::<String, _>("title"),
        "created_at": row.get::<String, _>("created_at"),
        "updated_at": row.get::<String, _>("updated_at"),
    })
}

/// Return the newest chat for an agent, creating a default chat on first use
/// and moving older tasks that were created before chats existed into it.
pub async fn ensure_default_chat(pool: &SqlitePool, agent_id: &str) -> Result<String, ApiError> {
    if let Some(id) = sqlx::query_scalar::<_, String>(
        "SELECT id FROM chat WHERE agent_id = ?1 ORDER BY created_at DESC, rowid DESC LIMIT 1",
    )
    .bind(agent_id)
    .fetch_optional(pool)
    .await
    .map_err(|e| ApiError::internal(e, "find default chat"))?
    {
        return Ok(id);
    }
    let id = new_id();
    let now = now_iso();
    sqlx::query(
        "INSERT INTO chat (id, agent_id, title, created_at, updated_at) VALUES (?1, ?2, 'New chat', ?3, ?3)",
    )
    .bind(&id)
    .bind(agent_id)
    .bind(&now)
    .execute(pool)
    .await
    .map_err(|e| ApiError::internal(e, "create default chat"))?;
    let cleared: i64 = sqlx::query_scalar(
        "SELECT COALESCE(cleared_task_rowid, 0) FROM conversation_reset WHERE agent_id = ?1",
    )
    .bind(agent_id)
    .fetch_optional(pool)
    .await
    .ok()
    .flatten()
    .unwrap_or(0);
    let _ = sqlx::query(
        "UPDATE task SET chat_id = ?1 WHERE assigned_agent_id = ?2 AND chat_id IS NULL AND ((parent_task_id IS NULL AND created_by = 'owner' AND rowid > ?3) OR parent_task_id IS NOT NULL)",
    )
    .bind(&id)
    .bind(agent_id)
    .bind(cleared)
    .execute(pool)
    .await;
    Ok(id)
}

pub async fn list_chats(pool: &SqlitePool, agent_id: &str) -> Result<Vec<Value>, ApiError> {
    agents::require_agent(pool, agent_id).await?;
    ensure_default_chat(pool, agent_id).await?;
    let rows = sqlx::query(
        "SELECT id, agent_id, title, created_at, updated_at FROM chat WHERE agent_id = ?1 ORDER BY updated_at DESC, rowid DESC",
    )
    .bind(agent_id)
    .fetch_all(pool)
    .await
    .map_err(|e| ApiError::internal(e, "list chats"))?;
    Ok(rows.iter().map(chat_view).collect())
}

pub async fn create_chat(
    pool: &SqlitePool,
    agent_id: &str,
    title: Option<&str>,
) -> Result<Value, ApiError> {
    agents::require_agent(pool, agent_id).await?;
    let title = title
        .map(str::trim)
        .filter(|value| !value.is_empty())
        .map(|value| truncate(value, 120))
        .unwrap_or_else(|| "New chat".to_owned());
    let id = new_id();
    let now = now_iso();
    sqlx::query(
        "INSERT INTO chat (id, agent_id, title, created_at, updated_at) VALUES (?1, ?2, ?3, ?4, ?4)",
    )
    .bind(&id)
    .bind(agent_id)
    .bind(&title)
    .bind(&now)
    .execute(pool)
    .await
    .map_err(|e| ApiError::internal(e, "create chat"))?;
    Ok(json!({
        "id": id,
        "agent_id": agent_id,
        "title": title,
        "created_at": now,
        "updated_at": now,
    }))
}

pub async fn rename_chat(pool: &SqlitePool, chat_id: &str, title: &str) -> Result<Value, ApiError> {
    let title = title.trim();
    if title.is_empty() || title.chars().count() > 120 {
        return Err(ApiError::bad_request(
            "invalid_chat_title",
            "Chat name is required and must be 120 characters or fewer.",
        ));
    }
    let updated = sqlx::query("UPDATE chat SET title = ?1 WHERE id = ?2")
        .bind(title)
        .bind(chat_id)
        .execute(pool)
        .await
        .map_err(|e| ApiError::internal(e, "rename chat"))?;
    if updated.rows_affected() == 0 {
        return Err(ApiError::not_found("Chat not found."));
    }
    let row =
        sqlx::query("SELECT id, agent_id, title, created_at, updated_at FROM chat WHERE id = ?1")
            .bind(chat_id)
            .fetch_one(pool)
            .await
            .map_err(|e| ApiError::internal(e, "read renamed chat"))?;
    Ok(chat_view(&row))
}

/// Delete a chat and its event markers. Task history stays on the Tasks page.
pub async fn delete_chat(pool: &SqlitePool, chat_id: &str, actor: &str) -> Result<Value, ApiError> {
    let agent_id: Option<String> = sqlx::query_scalar("SELECT agent_id FROM chat WHERE id = ?1")
        .bind(chat_id)
        .fetch_optional(pool)
        .await
        .map_err(|e| ApiError::internal(e, "find chat to delete"))?;
    let Some(agent_id) = agent_id else {
        return Err(ApiError::not_found("Chat not found."));
    };
    sqlx::query("DELETE FROM chat_event WHERE chat_id = ?1")
        .bind(chat_id)
        .execute(pool)
        .await
        .map_err(|e| ApiError::internal(e, "delete chat events"))?;
    sqlx::query("UPDATE task SET chat_id = NULL WHERE chat_id = ?1")
        .bind(chat_id)
        .execute(pool)
        .await
        .map_err(|e| ApiError::internal(e, "unlink chat tasks"))?;
    sqlx::query("DELETE FROM chat WHERE id = ?1")
        .bind(chat_id)
        .execute(pool)
        .await
        .map_err(|e| ApiError::internal(e, "delete chat"))?;
    let _ = audit::record(
        pool,
        AuditEntry {
            actor,
            action: "chat.deleted",
            target: Some(chat_id),
            policy_decision: Some("ALLOW"),
            details: json!({"agent_id": agent_id}),
            correlation_id: None,
        },
    )
    .await;
    Ok(json!({"ok": true, "agent_id": agent_id}))
}

/// Find the chat a task belongs to, attaching legacy tasks to the agent's
/// default chat when they have no link yet.
pub async fn chat_for_task(pool: &SqlitePool, task_id: &str) -> Result<Option<String>, ApiError> {
    let row = sqlx::query("SELECT chat_id, assigned_agent_id FROM task WHERE id = ?1")
        .bind(task_id)
        .fetch_optional(pool)
        .await
        .map_err(|e| ApiError::internal(e, "find task chat"))?;
    let Some(row) = row else {
        return Ok(None);
    };
    let chat_id: Option<String> = row.get("chat_id");
    if let Some(chat_id) = chat_id {
        return Ok(Some(chat_id));
    }
    let agent_id: Option<String> = row.get("assigned_agent_id");
    let Some(agent_id) = agent_id else {
        return Ok(None);
    };
    let chat_id = ensure_default_chat(pool, &agent_id).await?;
    let _ = sqlx::query("UPDATE task SET chat_id = ?1 WHERE id = ?2")
        .bind(&chat_id)
        .bind(task_id)
        .execute(pool)
        .await;
    Ok(Some(chat_id))
}

/// Add a timeline event (for example a browser opening) to an agent chat.
pub async fn append_chat_event(
    pool: &SqlitePool,
    agent_id: &str,
    chat_id: Option<&str>,
    task_id: Option<&str>,
    kind: &str,
    content: &str,
    data: Value,
) -> Result<Value, ApiError> {
    let id = new_id();
    let now = now_iso();
    sqlx::query(
        "INSERT INTO chat_event (id, agent_id, chat_id, task_id, kind, content, data_json, created_at) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)",
    )
    .bind(&id)
    .bind(agent_id)
    .bind(chat_id)
    .bind(task_id)
    .bind(kind)
    .bind(content)
    .bind(crate::util::to_json(&data))
    .bind(&now)
    .execute(pool)
    .await
    .map_err(|e| ApiError::internal(e, "append chat event"))?;
    if let Some(chat_id) = chat_id {
        let _ = sqlx::query("UPDATE chat SET updated_at = ?1 WHERE id = ?2")
            .bind(&now)
            .bind(chat_id)
            .execute(pool)
            .await;
    }
    Ok(json!({
        "item_type": "event",
        "id": id,
        "agent_id": agent_id,
        "chat_id": chat_id,
        "task_id": task_id,
        "kind": kind,
        "content": content,
        "data": data,
        "created_at": now,
    }))
}

/// Items for the newest chat with one agent. Kept for older clients.
pub async fn conversation_tasks(
    pool: &SqlitePool,
    agent_id: &str,
    limit: i64,
) -> Result<Vec<Value>, ApiError> {
    agents::require_agent(pool, agent_id).await?;
    let chat_id = ensure_default_chat(pool, agent_id).await?;
    conversation_chat(pool, agent_id, &chat_id, limit).await
}

/// Conversation items (messages and events) for one chat, newest first.
pub async fn conversation_chat(
    pool: &SqlitePool,
    agent_id: &str,
    chat_id: &str,
    limit: i64,
) -> Result<Vec<Value>, ApiError> {
    let exists: i64 =
        sqlx::query_scalar("SELECT COUNT(*) FROM chat WHERE id = ?1 AND agent_id = ?2")
            .bind(chat_id)
            .bind(agent_id)
            .fetch_one(pool)
            .await
            .map_err(|e| ApiError::internal(e, "validate chat for agent"))?;
    if exists == 0 {
        return Err(ApiError::not_found("Chat not found for this agent."));
    }
    let limit = limit.clamp(1, 300);
    let display_name = crate::settings::load_settings(pool)
        .await
        .map(|settings| settings.profile.display_name)
        .unwrap_or_else(|_| "User".to_owned());
    let display_name = if display_name.trim().is_empty() {
        "User".to_owned()
    } else {
        display_name
    };
    let rows = sqlx::query(
        "SELECT t.id, t.title, t.description, t.status, t.result, t.error, t.thinking, t.live_content, t.live_thinking, t.created_at, t.completed_at, t.chat_id, t.parent_task_id, t.created_by, COALESCE(a.name, t.assigned_agent_id) AS agent_name, pa.name AS delegator_name
         FROM task t LEFT JOIN agent a ON a.id = t.assigned_agent_id
         LEFT JOIN task pt ON pt.id = t.parent_task_id
         LEFT JOIN agent pa ON pa.id = pt.assigned_agent_id
         WHERE t.chat_id = ?1
         ORDER BY t.created_at DESC, t.rowid DESC LIMIT ?2",
    )
    .bind(chat_id)
    .bind(limit)
    .fetch_all(pool)
    .await
    .map_err(|e| ApiError::internal(e, "list conversation tasks"))?;
    let events = sqlx::query(
        "SELECT id, kind, content, data_json, task_id, created_at FROM chat_event WHERE chat_id = ?1 ORDER BY created_at ASC LIMIT ?2",
    )
    .bind(chat_id)
    .bind(limit)
    .fetch_all(pool)
    .await
    .map_err(|e| ApiError::internal(e, "list chat events"))?;
    let mut merged: Vec<(String, i64, Value)> = Vec::with_capacity(rows.len() + events.len());
    for row in &rows {
        let created_by: String = row.get("created_by");
        let sender_name = match created_by.as_str() {
            "owner" => display_name.clone(),
            "system" => "Agent OS".to_owned(),
            "job" => "Scheduler".to_owned(),
            _ => row
                .get::<Option<String>, _>("delegator_name")
                .unwrap_or_else(|| "Agent".to_owned()),
        };
        let created_at: String = row.get("created_at");
        merged.push((
            created_at.clone(),
            0,
            json!({
                "item_type": "task",
                "id": row.get::<String, _>("id"),
                "title": row.get::<String, _>("title"),
                "description": row.get::<String, _>("description"),
                "status": row.get::<String, _>("status"),
                "result": row.get::<Option<String>, _>("result"),
                "error": row.get::<Option<String>, _>("error"),
                "thinking": row.get::<Option<String>, _>("thinking"),
                "live_content": row.get::<String, _>("live_content"),
                "live_thinking": row.get::<String, _>("live_thinking"),
                "created_at": created_at,
                "completed_at": row.get::<Option<String>, _>("completed_at"),
                "agent_name": row.get::<Option<String>, _>("agent_name"),
                "chat_id": row.get::<Option<String>, _>("chat_id"),
                "parent_task_id": row.get::<Option<String>, _>("parent_task_id"),
                "created_by": created_by,
                "sender_name": sender_name,
            }),
        ));
    }
    for event in &events {
        let created_at: String = event.get("created_at");
        merged.push((
            created_at.clone(),
            1,
            json!({
                "item_type": "event",
                "id": event.get::<String, _>("id"),
                "kind": event.get::<String, _>("kind"),
                "content": event.get::<String, _>("content"),
                "data": crate::util::parse_json(&event.get::<String, _>("data_json")),
                "task_id": event.get::<Option<String>, _>("task_id"),
                "created_at": created_at,
            }),
        ));
    }
    merged.sort_by(|a, b| b.0.cmp(&a.0).then(b.1.cmp(&a.1)));
    merged.truncate(limit as usize);
    Ok(merged.into_iter().map(|(_, _, item)| item).collect())
}

/// Start a fresh chat with one agent. Active chat tasks are cancelled and the
/// older chat stays visible in the chat list.
pub async fn clear_conversation(
    state: &AppState,
    agent_id: &str,
    actor: &str,
) -> Result<Value, ApiError> {
    let agent = agents::require_agent(&state.pool, agent_id).await?;
    let active: Vec<String> = sqlx::query_scalar(
        "SELECT id FROM task WHERE assigned_agent_id = ?1 AND created_by = 'owner' AND parent_task_id IS NULL AND status IN ('queued','running','waiting_approval','waiting_user')",
    )
    .bind(agent_id)
    .fetch_all(&state.pool)
    .await
    .map_err(|e| ApiError::internal(e, "find active chat tasks"))?;
    for task_id in active {
        let _ = cancel_task(&state.pool, &task_id, actor).await;
    }
    let rowid: i64 = sqlx::query_scalar("SELECT COALESCE(MAX(rowid), 0) FROM task")
        .fetch_one(&state.pool)
        .await
        .map_err(|e| ApiError::internal(e, "read conversation marker"))?;
    let now = now_iso();
    sqlx::query(
        "INSERT INTO conversation_reset (agent_id, cleared_at, cleared_task_rowid) VALUES (?1, ?2, ?3)
         ON CONFLICT(agent_id) DO UPDATE SET cleared_at = excluded.cleared_at, cleared_task_rowid = excluded.cleared_task_rowid",
    )
    .bind(agent_id)
    .bind(&now)
    .bind(rowid)
    .execute(&state.pool)
    .await
    .map_err(|e| ApiError::internal(e, "clear conversation"))?;
    let chat = create_chat(&state.pool, agent_id, Some("New chat")).await?;
    let _ = audit::record(
        &state.pool,
        AuditEntry {
            actor,
            action: "conversation.cleared",
            target: Some(agent_id),
            policy_decision: Some("ALLOW"),
            details: json!({"agent_name": agent.name, "chat_id": chat["id"]}),
            correlation_id: None,
        },
    )
    .await;
    let _ = audit::activity(
        &state.pool,
        "owner",
        Some(actor),
        "User",
        "conversation.cleared",
        "agent",
        Some(agent_id),
        &format!("Started a new chat with {}", agent.name),
    )
    .await;
    Ok(json!({"ok": true, "cleared_at": now, "chat": chat}))
}

async fn collect_descendants(pool: &SqlitePool, root: &str) -> Result<Vec<String>, ApiError> {
    let mut seen = HashSet::new();
    let mut queue = VecDeque::new();
    queue.push_back(root.to_owned());
    let mut out = Vec::new();
    while let Some(current) = queue.pop_front() {
        let children =
            sqlx::query_scalar::<_, String>("SELECT id FROM task WHERE parent_task_id = ?1")
                .bind(&current)
                .fetch_all(pool)
                .await
                .map_err(|e| ApiError::internal(e, "collect child tasks"))?;
        for child in children {
            if seen.insert(child.clone()) {
                queue.push_back(child.clone());
                out.push(child);
            }
        }
    }
    Ok(out)
}

async fn cancel_single_task(pool: &SqlitePool, task_id: &str, actor: &str) -> Result<(), ApiError> {
    let now = now_iso();
    sqlx::query(
        "UPDATE task SET status = 'cancelled', error = 'Cancelled by owner', completed_at = ?1, updated_at = ?1, live_content = '', live_thinking = '' WHERE id = ?2 AND status NOT IN ('completed','failed','cancelled')",
    )
    .bind(&now)
    .bind(task_id)
    .execute(pool)
    .await
    .map_err(|e| ApiError::internal(e, "cancel task"))?;
    let active_runs = sqlx::query_scalar::<_, String>(
        "SELECT id FROM agent_run WHERE task_id = ?1 AND status IN ('queued','running','waiting_approval','waiting_children','waiting_user')",
    )
    .bind(task_id)
    .fetch_all(pool)
    .await
    .map_err(|e| ApiError::internal(e, "active runs for cancel"))?;
    for run_id in &active_runs {
        sqlx::query(
            "UPDATE agent_run SET status = 'cancelled', ended_at = ?1, updated_at = ?1, error = 'Cancelled by owner', error_category = 'cancelled' WHERE id = ?2",
        )
        .bind(&now)
        .bind(run_id)
        .execute(pool)
        .await
        .map_err(|e| ApiError::internal(e, "cancel run"))?;
        sqlx::query(
            "UPDATE approval SET status = 'cancelled', decided_at = ?1, decision_note = 'Run cancelled' WHERE run_id = ?2 AND status = 'pending'",
        )
        .bind(&now)
        .bind(run_id)
        .execute(pool)
        .await
        .map_err(|e| ApiError::internal(e, "cancel run approvals"))?;
        sqlx::query(
            "UPDATE tool_call SET status = 'cancelled', ended_at = ?1 WHERE run_id = ?2 AND status = 'pending_approval'",
        )
        .bind(&now)
        .bind(run_id)
        .execute(pool)
        .await
        .map_err(|e| ApiError::internal(e, "cancel pending tool calls"))?;
    }
    let _ = audit::record(
        pool,
        AuditEntry {
            actor,
            action: "task.cancelled",
            target: Some(task_id),
            policy_decision: Some("ALLOW"),
            details: json!({"cancelled_runs": active_runs.len()}),
            correlation_id: None,
        },
    )
    .await;
    Ok(())
}

/// Cancel a task and all of its descendants, revoking pending approvals.
pub async fn cancel_task(pool: &SqlitePool, task_id: &str, actor: &str) -> Result<Value, ApiError> {
    let status: Option<String> = sqlx::query_scalar("SELECT status FROM task WHERE id = ?1")
        .bind(task_id)
        .fetch_optional(pool)
        .await
        .map_err(|e| ApiError::internal(e, "read task status"))?;
    let Some(status) = status else {
        return Err(ApiError::not_found("Task not found."));
    };
    if matches!(status.as_str(), "completed" | "failed" | "cancelled") {
        return Err(ApiError::conflict(
            "task_not_cancellable",
            "This task has already finished and cannot be cancelled.",
        ));
    }
    let descendants = collect_descendants(pool, task_id).await?;
    for id in descendants
        .iter()
        .chain(std::iter::once(&task_id.to_owned()))
    {
        cancel_single_task(pool, id, actor).await?;
    }
    let _ = audit::activity(
        pool,
        "owner",
        Some(actor),
        "Owner",
        "task.cancelled",
        "task",
        Some(task_id),
        "Cancelled a task and its descendants",
    )
    .await;
    task_detail(pool, task_id)
        .await?
        .ok_or_else(|| ApiError::not_found("Task not found."))
}

/// Owner retry: create a fresh run for a failed or cancelled task.
pub async fn retry_task(state: &AppState, task: &Value, actor: &str) -> Result<Value, ApiError> {
    let task_id = task["id"].as_str().unwrap_or_default();
    let status = task["status"].as_str().unwrap_or_default();
    if !matches!(status, "failed" | "cancelled") {
        return Err(ApiError::conflict(
            "task_not_retryable",
            "Only failed or cancelled tasks can be retried.",
        ));
    }
    let agent_id = task["assigned_agent_id"].as_str().unwrap_or(MAIN_AGENT_ID);
    let agent = agents::require_agent(&state.pool, agent_id).await?;
    if agent.status != "active" {
        return Err(ApiError::conflict(
            "agent_not_active",
            "The assigned agent is not active.",
        ));
    }
    let previous = sqlx::query(
        "SELECT attempt, parent_run_id, root_run_id, context_pack_json FROM agent_run WHERE task_id = ?1 ORDER BY created_at DESC LIMIT 1",
    )
    .bind(task_id)
    .fetch_optional(&state.pool)
    .await
    .map_err(|e| ApiError::internal(e, "read previous run"))?;
    let (attempt, parent_run_id, root_run_id, context_pack) = match &previous {
        Some(row) => (
            row.get::<i64, _>("attempt") + 1,
            row.get::<Option<String>, _>("parent_run_id"),
            row.get::<Option<String>, _>("root_run_id"),
            row.get::<String, _>("context_pack_json"),
        ),
        None => (1, None, None, "{}".to_owned()),
    };
    let run_id = new_id();
    let now = now_iso();
    sqlx::query(
        "INSERT INTO agent_run (id, task_id, agent_id, agent_version_id, status, parent_run_id, root_run_id, trigger_kind, context_pack_json, state_json, attempt, max_attempts, available_at, created_at, updated_at)
         VALUES (?1, ?2, ?3, ?4, 'queued', ?5, ?6, 'retry', ?7, '{}', ?8, 2, ?9, ?9, ?9)",
    )
    .bind(&run_id)
    .bind(task_id)
    .bind(&agent.id)
    .bind(&agent.version_id)
    .bind(&parent_run_id)
    .bind(&root_run_id)
    .bind(&context_pack)
    .bind(attempt)
    .bind(&now)
    .execute(&state.pool)
    .await
    .map_err(|e| ApiError::internal(e, "insert retry run"))?;
    sqlx::query(
        "UPDATE task SET status = 'queued', result = NULL, error = NULL, completed_at = NULL, thinking = NULL, live_content = '', live_thinking = '', updated_at = ?1 WHERE id = ?2",
    )
    .bind(&now)
    .bind(task_id)
    .execute(&state.pool)
    .await
    .map_err(|e| ApiError::internal(e, "reset task for retry"))?;

    let _ = audit::record(
        &state.pool,
        AuditEntry {
            actor,
            action: "task.retried",
            target: Some(task_id),
            policy_decision: Some("ALLOW"),
            details: json!({"run_id": run_id, "attempt": attempt}),
            correlation_id: None,
        },
    )
    .await;
    let _ = audit::activity(
        &state.pool,
        "owner",
        Some(actor),
        "Owner",
        "task.retried",
        "task",
        Some(task_id),
        "Retried a task with a fresh run",
    )
    .await;
    task_detail(&state.pool, task_id)
        .await?
        .ok_or_else(|| ApiError::not_found("Task not found."))
}

fn child_result_summary(row: &sqlx::sqlite::SqliteRow) -> String {
    let task_title: String = row.get("task_title");
    let agent_name: String = row.get("agent_name");
    let status: String = row.get("status");
    let result: Option<String> = row.get("result");
    let error: Option<String> = row.get("error");
    match status.as_str() {
        "completed" => format!(
            "- {task_title} [{agent_name}] COMPLETED:\n{}",
            truncate(result.as_deref().unwrap_or("(no result text)"), 3000)
        ),
        _ => format!(
            "- {task_title} [{agent_name}] {status_upper}: {}\n{}",
            error.as_deref().unwrap_or("(no error detail)"),
            truncate(result.as_deref().unwrap_or(""), 1500),
            status_upper = status.to_ascii_uppercase()
        ),
    }
}

/// Graph of agents and delegation links between them.
pub async fn delegation_network(pool: &SqlitePool) -> Result<Value, ApiError> {
    let agent_rows = sqlx::query(
        "SELECT id, name, status, is_main, created_at, icon_json FROM agent WHERE deleted_at IS NULL ORDER BY created_at ASC, rowid ASC",
    )
    .fetch_all(pool)
    .await
    .map_err(|e| ApiError::internal(e, "list network agents"))?;
    let nodes: Vec<Value> = agent_rows
        .iter()
        .map(|row| {
            json!({
                "id": row.get::<String, _>("id"),
                "name": row.get::<String, _>("name"),
                "status": row.get::<String, _>("status"),
                "is_main": row.get::<i64, _>("is_main") == 1,
                "created_at": row.get::<String, _>("created_at"),
                "icon": crate::util::parse_json(&row.get::<String, _>("icon_json")),
            })
        })
        .collect();
    let edge_rows = sqlx::query(
        "SELECT pt.assigned_agent_id AS source, t.assigned_agent_id AS target, COUNT(*) AS count, MAX(t.created_at) AS last_at
         FROM task t JOIN task pt ON pt.id = t.parent_task_id
         JOIN agent source_agent ON source_agent.id = pt.assigned_agent_id AND source_agent.deleted_at IS NULL
         JOIN agent target_agent ON target_agent.id = t.assigned_agent_id AND target_agent.deleted_at IS NULL
         WHERE pt.assigned_agent_id IS NOT NULL AND t.assigned_agent_id IS NOT NULL
           AND pt.assigned_agent_id != t.assigned_agent_id
           AND t.status IN ('queued','running','waiting_approval','waiting_children','waiting_user')
         GROUP BY pt.assigned_agent_id, t.assigned_agent_id
         ORDER BY count DESC, last_at DESC",
    )
    .fetch_all(pool)
    .await
    .map_err(|e| ApiError::internal(e, "list delegation links"))?;
    let edges: Vec<Value> = edge_rows
        .iter()
        .map(|row| {
            json!({
                "source": row.get::<String, _>("source"),
                "target": row.get::<String, _>("target"),
                "count": row.get::<i64, _>("count"),
                "last_at": row.get::<String, _>("last_at"),
            })
        })
        .collect();
    Ok(json!({"nodes": nodes, "edges": edges}))
}

/// Called by the worker when a run finishes. If all children of the parent run
/// are terminal, deliver their results to the parent transcript and re-queue
/// the parent. Idempotent via the `children_delivered` marker in parent state.
pub async fn wake_parent_for_children(
    pool: &SqlitePool,
    parent_run_id: &str,
) -> Result<bool, ApiError> {
    let active: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM agent_run WHERE parent_run_id = ?1 AND status IN ('queued','running','waiting_approval','waiting_children','waiting_user')",
    )
    .bind(parent_run_id)
    .fetch_one(pool)
    .await
    .map_err(|e| ApiError::internal(e, "count children for parent"))?;
    if active > 0 {
        return Ok(false);
    }
    let parent = sqlx::query("SELECT id, status, state_json FROM agent_run WHERE id = ?1")
        .bind(parent_run_id)
        .fetch_optional(pool)
        .await
        .map_err(|e| ApiError::internal(e, "read parent run"))?;
    let Some(parent) = parent else {
        return Ok(false);
    };
    let status: String = parent.get("status");
    if status != "waiting_children" {
        return Ok(false);
    }
    let children = sqlx::query(
        "SELECT r.id, r.status, r.result, r.error, t.title AS task_title, COALESCE(a.name, r.agent_id) AS agent_name FROM agent_run r JOIN task t ON t.id = r.task_id LEFT JOIN agent a ON a.id = r.agent_id WHERE r.parent_run_id = ?1 ORDER BY r.created_at ASC",
    )
    .bind(parent_run_id)
    .fetch_all(pool)
    .await
    .map_err(|e| ApiError::internal(e, "read child results"))?;
    let mut state = crate::util::parse_json(&parent.get::<String, _>("state_json"));
    let delivered_count = state
        .get("children_delivered")
        .and_then(Value::as_i64)
        .unwrap_or(0);
    let child_ids: Vec<String> = children
        .iter()
        .map(|row| row.get::<String, _>("id"))
        .collect();
    let already: Vec<String> = state
        .get("children_delivered_ids")
        .and_then(Value::as_array)
        .map(|items| {
            items
                .iter()
                .filter_map(Value::as_str)
                .map(str::to_owned)
                .collect()
        })
        .unwrap_or_default();
    if delivered_count as usize != children.len() || already != child_ids {
        let summaries: Vec<String> = children.iter().map(child_result_summary).collect();
        let content = format!(
            "Delegated child tasks have finished. Use these results to continue or synthesize the final answer:\n\n{}",
            summaries.join("\n\n")
        );
        if let Some(messages) = state.get_mut("messages").and_then(Value::as_array_mut) {
            messages.push(json!({"role": "user", "content": content}));
        }
        if let Some(object) = state.as_object_mut() {
            object.insert("children_delivered".to_owned(), json!(children.len()));
            object.insert("children_delivered_ids".to_owned(), json!(child_ids));
        }
        sqlx::query(
            "UPDATE agent_run SET state_json = ?1, status = 'queued', available_at = ?2, updated_at = ?2 WHERE id = ?3 AND status = 'waiting_children'",
        )
        .bind(crate::util::to_json(&state))
        .bind(now_iso())
        .bind(parent_run_id)
        .execute(pool)
        .await
        .map_err(|e| ApiError::internal(e, "wake parent run"))?;
        // The parent task moves back to running/queued state.
        let _ = sqlx::query(
            "UPDATE task SET status = 'queued', updated_at = ?1 WHERE id = (SELECT task_id FROM agent_run WHERE id = ?2) AND status IN ('running','queued','waiting_approval','waiting_user')",
        )
        .bind(now_iso())
        .bind(parent_run_id)
        .execute(pool)
        .await;
    }
    Ok(true)
}
