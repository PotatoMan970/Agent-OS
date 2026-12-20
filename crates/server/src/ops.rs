//! Cross-cutting owner features: activity timeline, global search, dashboard,
//! run inspector, proactive suggestions, and maintenance.

use chrono::Duration as ChronoDuration;
use serde_json::{Value, json};
use sqlx::{Row, SqlitePool};

use crate::audit;
use crate::error::ApiError;
use crate::memory;
use crate::notifications;
use crate::settings::load_settings;
use crate::state::AppState;
use crate::util::{new_id, now, now_iso, truncate};

fn like_pattern(query: &str) -> String {
    let cleaned: String = query
        .chars()
        .filter(|ch| !matches!(ch, '%' | '_' | '\\'))
        .take(80)
        .collect();
    format!("%{}%", cleaned.trim())
}

pub async fn list_activity(pool: &SqlitePool, limit: i64, offset: i64) -> Result<Value, ApiError> {
    let rows =
        sqlx::query("SELECT * FROM activity_event ORDER BY created_at DESC LIMIT ?1 OFFSET ?2")
            .bind(limit.clamp(1, 100))
            .bind(offset.max(0))
            .fetch_all(pool)
            .await
            .map_err(|e| ApiError::internal(e, "list activity"))?;
    let total: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM activity_event")
        .fetch_one(pool)
        .await
        .map_err(|e| ApiError::internal(e, "count activity"))?;
    let items: Vec<Value> = rows
        .iter()
        .map(|row| {
            json!({
                "id": row.get::<String, _>("id"),
                "actor_kind": row.get::<String, _>("actor_kind"),
                "actor_id": row.get::<Option<String>, _>("actor_id"),
                "actor_name": row.get::<String, _>("actor_name"),
                "event_type": row.get::<String, _>("event_type"),
                "entity_type": row.get::<String, _>("entity_type"),
                "entity_id": row.get::<Option<String>, _>("entity_id"),
                "summary": row.get::<String, _>("summary"),
                "created_at": row.get::<String, _>("created_at"),
            })
        })
        .collect();
    Ok(json!({"items": items, "total": total}))
}

/// Global owner search across tasks, projects, agents, jobs, artifacts,
/// skills, and memories. Results are snippets only; the UI deep-links to the
/// authoritative screen.
pub async fn search_all(pool: &SqlitePool, query: &str, limit: i64) -> Result<Value, ApiError> {
    let query = query.trim();
    if query.is_empty() {
        return Ok(json!({"query": "", "sections": []}));
    }
    if query.chars().count() > 200 {
        return Err(ApiError::bad_request(
            "invalid_query",
            "Search query is too long.",
        ));
    }
    let pattern = like_pattern(query);
    let per_section = limit.clamp(1, 10);
    let mut sections: Vec<Value> = Vec::new();

    let tasks = sqlx::query(
        "SELECT id, title, status, category FROM task WHERE title LIKE ?1 ESCAPE '\\' OR description LIKE ?1 ESCAPE '\\' ORDER BY updated_at DESC LIMIT ?2",
    )
    .bind(&pattern)
    .bind(per_section)
    .fetch_all(pool)
    .await
    .map_err(|e| ApiError::internal(e, "search tasks"))?;
    if !tasks.is_empty() {
        sections.push(json!({
            "type": "tasks", "label": "Tasks",
            "items": tasks.iter().map(|row| json!({
                "id": row.get::<String, _>("id"),
                "title": row.get::<String, _>("title"),
                "subtitle": format!("{} · {}", row.get::<String, _>("status"), row.get::<String, _>("category")),
                "deep_link": format!("/tasks/{}", row.get::<String, _>("id")),
            })).collect::<Vec<_>>()
        }));
    }
    let projects = sqlx::query(
        "SELECT id, name, description, status FROM project WHERE name LIKE ?1 ESCAPE '\\' OR description LIKE ?1 ESCAPE '\\' OR instructions LIKE ?1 ESCAPE '\\' ORDER BY updated_at DESC LIMIT ?2",
    )
    .bind(&pattern)
    .bind(per_section)
    .fetch_all(pool)
    .await
    .map_err(|e| ApiError::internal(e, "search projects"))?;
    if !projects.is_empty() {
        sections.push(json!({
            "type": "projects", "label": "Projects",
            "items": projects.iter().map(|row| json!({
                "id": row.get::<String, _>("id"),
                "title": row.get::<String, _>("name"),
                "subtitle": truncate(&row.get::<String, _>("description"), 120),
                "deep_link": format!("/projects/{}", row.get::<String, _>("id")),
            })).collect::<Vec<_>>()
        }));
    }
    let agents = sqlx::query(
        "SELECT id, name, description, status FROM agent WHERE name LIKE ?1 ESCAPE '\\' OR description LIKE ?1 ESCAPE '\\' ORDER BY name ASC LIMIT ?2",
    )
    .bind(&pattern)
    .bind(per_section)
    .fetch_all(pool)
    .await
    .map_err(|e| ApiError::internal(e, "search agents"))?;
    if !agents.is_empty() {
        sections.push(json!({
            "type": "agents", "label": "Agents",
            "items": agents.iter().map(|row| json!({
                "id": row.get::<String, _>("id"),
                "title": row.get::<String, _>("name"),
                "subtitle": format!("{} · {}", row.get::<String, _>("status"), truncate(&row.get::<String, _>("description"), 100)),
                "deep_link": "/agents",
            })).collect::<Vec<_>>()
        }));
    }
    let jobs = sqlx::query(
        "SELECT id, name, kind, trigger_type, enabled FROM job WHERE name LIKE ?1 ESCAPE '\\' OR description LIKE ?1 ESCAPE '\\' ORDER BY updated_at DESC LIMIT ?2",
    )
    .bind(&pattern)
    .bind(per_section)
    .fetch_all(pool)
    .await
    .map_err(|e| ApiError::internal(e, "search jobs"))?;
    if !jobs.is_empty() {
        sections.push(json!({
            "type": "jobs", "label": "Jobs",
            "items": jobs.iter().map(|row| json!({
                "id": row.get::<String, _>("id"),
                "title": row.get::<String, _>("name"),
                "subtitle": format!("{} · {}", row.get::<String, _>("kind"), row.get::<String, _>("trigger_type")),
                "deep_link": format!("/jobs/{}", row.get::<String, _>("id")),
            })).collect::<Vec<_>>()
        }));
    }
    let artifacts = sqlx::query(
        "SELECT id, name, version, mime_type FROM artifact WHERE name LIKE ?1 ESCAPE '\\' ORDER BY created_at DESC LIMIT ?2",
    )
    .bind(&pattern)
    .bind(per_section)
    .fetch_all(pool)
    .await
    .map_err(|e| ApiError::internal(e, "search artifacts"))?;
    if !artifacts.is_empty() {
        sections.push(json!({
            "type": "artifacts", "label": "Artifacts",
            "items": artifacts.iter().map(|row| json!({
                "id": row.get::<String, _>("id"),
                "title": format!("{} v{}", row.get::<String, _>("name"), row.get::<i64, _>("version")),
                "subtitle": row.get::<String, _>("mime_type"),
                "deep_link": "/artifacts",
            })).collect::<Vec<_>>()
        }));
    }
    let skills = sqlx::query(
        "SELECT id, name, description, trust_status FROM skill WHERE name LIKE ?1 ESCAPE '\\' OR description LIKE ?1 ESCAPE '\\' ORDER BY updated_at DESC LIMIT ?2",
    )
    .bind(&pattern)
    .bind(per_section)
    .fetch_all(pool)
    .await
    .map_err(|e| ApiError::internal(e, "search skills"))?;
    if !skills.is_empty() {
        sections.push(json!({
            "type": "skills", "label": "Skills",
            "items": skills.iter().map(|row| json!({
                "id": row.get::<String, _>("id"),
                "title": row.get::<String, _>("name"),
                "subtitle": format!("{} · {}", row.get::<String, _>("trust_status"), truncate(&row.get::<String, _>("description"), 100)),
                "deep_link": "/skills",
            })).collect::<Vec<_>>()
        }));
    }
    let memories = memory::search_memory(pool, query, None, None, per_section).await?;
    if !memories.is_empty() {
        sections.push(json!({
            "type": "memories", "label": "Memories",
            "items": memories.iter().map(|memory| json!({
                "id": memory["id"],
                "title": memory["title"],
                "subtitle": format!("{} · {}", memory["scope_type"], truncate(memory["content"].as_str().unwrap_or(""), 120)),
                "deep_link": "/memory",
            })).collect::<Vec<_>>()
        }));
    }
    Ok(json!({"query": query, "sections": sections}))
}

/// Owner dashboard snapshot: everything the Overview screen needs in one
/// round trip.
pub async fn dashboard(state: &AppState) -> Result<Value, ApiError> {
    let pool = &state.pool;
    let count = |sql: &'static str| {
        let pool = pool.clone();
        async move {
            sqlx::query_scalar::<_, i64>(sql)
                .fetch_one(&pool)
                .await
                .unwrap_or(0)
        }
    };
    let tasks_total = count("SELECT COUNT(*) FROM task").await;
    let tasks_active =
        count("SELECT COUNT(*) FROM task WHERE status IN ('queued','running','waiting_approval','waiting_user')")
            .await;
    let tasks_completed = count("SELECT COUNT(*) FROM task WHERE status = 'completed'").await;
    let tasks_failed = count("SELECT COUNT(*) FROM task WHERE status = 'failed'").await;
    let agents_active = count("SELECT COUNT(*) FROM agent WHERE status = 'active'").await;
    let agents_total = count("SELECT COUNT(*) FROM agent").await;
    let jobs_enabled = count("SELECT COUNT(*) FROM job WHERE enabled = 1").await;
    let jobs_total = count("SELECT COUNT(*) FROM job").await;
    let pending_approvals = crate::tools::pending_approval_count(pool).await?;
    let unread_notifications: i64 =
        sqlx::query_scalar("SELECT COUNT(*) FROM notification WHERE read_at IS NULL")
            .fetch_one(pool)
            .await
            .map_err(|e| ApiError::internal(e, "dashboard notifications"))?;
    let open_suggestions = count("SELECT COUNT(*) FROM suggestion WHERE status = 'open'").await;
    let memories_count = count("SELECT COUNT(*) FROM memory WHERE status = 'active'").await;
    let artifacts_count = count("SELECT COUNT(*) FROM artifact").await;
    let projects_count = count("SELECT COUNT(*) FROM project WHERE status = 'active'").await;
    let online_runners =
        count("SELECT COUNT(*) FROM runner WHERE revoked_at IS NULL AND status = 'online'").await;
    let provider_ready =
        count("SELECT COUNT(*) FROM provider WHERE enabled = 1 AND status = 'ready'").await;
    let model_count = count("SELECT COUNT(*) FROM model").await;
    let audit_count = count("SELECT COUNT(*) FROM audit_event").await;
    let (audit_chain_ok, _) = audit::verify_audit_chain(pool)
        .await
        .map_err(|e| ApiError::internal(e, "verify audit chain"))?;

    let usage = sqlx::query(
        "SELECT COALESCE(SUM(input_tokens), 0) AS input_tokens, COALESCE(SUM(output_tokens), 0) AS output_tokens, COUNT(*) AS calls FROM model_usage",
    )
    .fetch_one(pool)
    .await
    .map_err(|e| ApiError::internal(e, "dashboard usage"))?;

    let recent_tasks = sqlx::query(
        "SELECT t.id, t.title, t.status, COALESCE(a.name, '') AS agent_name, t.updated_at FROM task t LEFT JOIN agent a ON a.id = t.assigned_agent_id ORDER BY t.updated_at DESC LIMIT 6",
    )
    .fetch_all(pool)
    .await
    .map_err(|e| ApiError::internal(e, "dashboard tasks"))?;
    let upcoming_jobs = sqlx::query(
        "SELECT id, name, trigger_type, next_run_at, last_run_at, enabled FROM job ORDER BY (next_run_at IS NULL) ASC, next_run_at ASC LIMIT 5",
    )
    .fetch_all(pool)
    .await
    .map_err(|e| ApiError::internal(e, "dashboard jobs"))?;
    let activity = list_activity(pool, 12, 0).await?;

    let settings = load_settings(pool)
        .await
        .map_err(|e| ApiError::internal(e, "dashboard settings"))?;

    Ok(json!({
        "tasks": {"total": tasks_total, "active": tasks_active, "completed": tasks_completed, "failed": tasks_failed},
        "agents": {"active": agents_active, "total": agents_total},
        "jobs": {"enabled": jobs_enabled, "total": jobs_total},
        "pending_approvals": pending_approvals,
        "unread_notifications": unread_notifications,
        "open_suggestions": open_suggestions,
        "memories": memories_count,
        "artifacts": artifacts_count,
        "projects": projects_count,
        "runners_online": online_runners,
        "providers_ready": provider_ready,
        "models": model_count,
        "audit": {"events": audit_count, "chain_ok": audit_chain_ok},
        "usage": {
            "input_tokens": usage.get::<i64, _>("input_tokens"),
            "output_tokens": usage.get::<i64, _>("output_tokens"),
            "calls": usage.get::<i64, _>("calls"),
        },
        "recent_tasks": recent_tasks.iter().map(|row| json!({
            "id": row.get::<String, _>("id"),
            "title": row.get::<String, _>("title"),
            "status": row.get::<String, _>("status"),
            "agent_name": row.get::<String, _>("agent_name"),
            "updated_at": row.get::<String, _>("updated_at"),
        })).collect::<Vec<_>>(),
        "upcoming_jobs": upcoming_jobs.iter().map(|row| json!({
            "id": row.get::<String, _>("id"),
            "name": row.get::<String, _>("name"),
            "trigger_type": row.get::<String, _>("trigger_type"),
            "next_run_at": row.get::<Option<String>, _>("next_run_at"),
            "last_run_at": row.get::<Option<String>, _>("last_run_at"),
            "enabled": row.get::<i64, _>("enabled") != 0,
        })).collect::<Vec<_>>(),
        "recent_activity": activity["items"],
        "settings_summary": {"timezone": settings.timezone, "proactive_enabled": settings.proactive.enabled},
        "phase": agent_os_contracts::PHASE,
    }))
}

pub async fn run_inspector(pool: &SqlitePool, run_id: &str) -> Result<Option<Value>, ApiError> {
    let row = sqlx::query(
        "SELECT r.*, t.title AS task_title, COALESCE(a.name, r.agent_id) AS agent_name FROM agent_run r JOIN task t ON t.id = r.task_id LEFT JOIN agent a ON a.id = r.agent_id WHERE r.id = ?1",
    )
    .bind(run_id)
    .fetch_optional(pool)
    .await
    .map_err(|e| ApiError::internal(e, "inspector run"))?;
    let Some(row) = row else { return Ok(None) };
    let calls = sqlx::query("SELECT * FROM tool_call WHERE run_id = ?1 ORDER BY created_at ASC")
        .bind(run_id)
        .fetch_all(pool)
        .await
        .map_err(|e| ApiError::internal(e, "inspector tool calls"))?;
    let tool_calls: Vec<Value> = calls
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
                "action_hash": call.get::<String, _>("action_hash"),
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
    let approvals = sqlx::query("SELECT * FROM approval WHERE run_id = ?1 ORDER BY created_at ASC")
        .bind(run_id)
        .fetch_all(pool)
        .await
        .map_err(|e| ApiError::internal(e, "inspector approvals"))?;
    let approvals: Vec<Value> = approvals
        .iter()
        .map(|ap| {
            json!({
                "id": ap.get::<String, _>("id"),
                "status": ap.get::<String, _>("status"),
                "summary": ap.get::<String, _>("summary"),
                "action_hash": ap.get::<String, _>("action_hash"),
                "action": crate::util::parse_json(&ap.get::<String, _>("action_json")),
                "risk_score": ap.get::<i64, _>("risk_score"),
                "reason_codes": crate::util::parse_json(&ap.get::<String, _>("reason_codes_json")),
                "created_at": ap.get::<String, _>("created_at"),
                "expires_at": ap.get::<String, _>("expires_at"),
                "decided_at": ap.get::<Option<String>, _>("decided_at"),
                "decision_note": ap.get::<Option<String>, _>("decision_note"),
                "consumed_at": ap.get::<Option<String>, _>("consumed_at"),
            })
        })
        .collect();
    let usage = sqlx::query("SELECT * FROM model_usage WHERE run_id = ?1 ORDER BY created_at ASC")
        .bind(run_id)
        .fetch_all(pool)
        .await
        .map_err(|e| ApiError::internal(e, "inspector usage"))?;
    let usage: Vec<Value> = usage
        .iter()
        .map(|u| {
            json!({
                "id": u.get::<String, _>("id"),
                "provider_id": u.get::<Option<String>, _>("provider_id"),
                "model_name": u.get::<Option<String>, _>("model_name"),
                "input_tokens": u.get::<i64, _>("input_tokens"),
                "output_tokens": u.get::<i64, _>("output_tokens"),
                "latency_ms": u.get::<i64, _>("latency_ms"),
                "created_at": u.get::<String, _>("created_at"),
            })
        })
        .collect();
    Ok(Some(json!({
        "run": {
            "id": row.get::<String, _>("id"),
            "task_id": row.get::<String, _>("task_id"),
            "task_title": row.get::<String, _>("task_title"),
            "agent_id": row.get::<String, _>("agent_id"),
            "agent_name": row.get::<String, _>("agent_name"),
            "agent_version_id": row.get::<String, _>("agent_version_id"),
            "status": row.get::<String, _>("status"),
            "parent_run_id": row.get::<Option<String>, _>("parent_run_id"),
            "root_run_id": row.get::<Option<String>, _>("root_run_id"),
            "trigger_kind": row.get::<String, _>("trigger_kind"),
            "model_provider_id": row.get::<Option<String>, _>("model_provider_id"),
            "model_name": row.get::<Option<String>, _>("model_name"),
            "attempt": row.get::<i64, _>("attempt"),
            "max_attempts": row.get::<i64, _>("max_attempts"),
            "result": row.get::<Option<String>, _>("result"),
            "error": row.get::<Option<String>, _>("error"),
            "error_category": row.get::<Option<String>, _>("error_category"),
            "started_at": row.get::<Option<String>, _>("started_at"),
            "ended_at": row.get::<Option<String>, _>("ended_at"),
            "created_at": row.get::<String, _>("created_at"),
            "updated_at": row.get::<String, _>("updated_at"),
        },
        "context_pack": crate::util::parse_json(&row.get::<String, _>("context_pack_json")),
        "state": crate::util::parse_json(&row.get::<String, _>("state_json")),
        "tool_calls": tool_calls,
        "approvals": approvals,
        "model_usage": usage,
    })))
}

async fn insert_suggestion(
    state: &AppState,
    kind: &str,
    title: &str,
    body: &str,
    deep_link: &str,
    dedupe_key: &str,
) -> Result<bool, ApiError> {
    let id = new_id();
    let now_text = now_iso();
    let inserted = sqlx::query(
        "INSERT OR IGNORE INTO suggestion (id, kind, title, body, deep_link, status, dedupe_key, created_at, updated_at) VALUES (?1, ?2, ?3, ?4, ?5, 'open', ?6, ?7, ?7)",
    )
    .bind(&id)
    .bind(kind)
    .bind(title)
    .bind(body)
    .bind(deep_link)
    .bind(dedupe_key)
    .bind(&now_text)
    .execute(&state.pool)
    .await
    .map_err(|e| ApiError::internal(e, "insert suggestion"))?;
    if inserted.rows_affected() == 0 {
        return Ok(false);
    }
    let settings = load_settings(&state.pool)
        .await
        .map_err(|e| ApiError::internal(e, "load settings for suggestion"))?;
    if settings.notifications.suggestion {
        let _ = notifications::create_notification(
            state,
            "suggestion",
            "normal",
            &format!("Suggestion: {title}"),
            body,
            Some(deep_link),
            Some(&format!("suggestion:{dedupe_key}")),
        )
        .await;
    }
    Ok(true)
}

/// Proactive, read-only review of durable signals. This never changes agent
/// configuration or policy; it only records suggestions and inbox items for
/// the owner to accept or dismiss. Self-expansion remains owner-gated.
pub async fn scan_suggestions(state: &AppState) -> Result<usize, ApiError> {
    let settings = load_settings(&state.pool)
        .await
        .map_err(|e| ApiError::internal(e, "load settings for scan"))?;
    if !settings.proactive.enabled {
        return Ok(0);
    }
    let threshold = settings.proactive.threshold.clamp(0.0, 1.0);
    let today = now().format("%Y-%m-%d").to_string();
    let since = crate::util::iso(now() - ChronoDuration::hours(24));
    let mut created = 0usize;

    // 1. Repeated failed jobs in the last 24h.
    let failed_jobs = sqlx::query(
        "SELECT job_id, COUNT(*) AS failures, MAX(error) AS last_error FROM job_run WHERE status = 'failed' AND ended_at >= ?1 GROUP BY job_id",
    )
    .bind(&since)
    .fetch_all(&state.pool)
    .await
    .map_err(|e| ApiError::internal(e, "scan failed jobs"))?;
    for row in failed_jobs {
        let failures: i64 = row.get("failures");
        let needed = (threshold * 3.0).ceil().max(1.0) as i64;
        if failures < needed {
            continue;
        }
        let job_id: String = row.get("job_id");
        let Some(job) = crate::jobs::get_job_row(&state.pool, &job_id).await? else {
            continue;
        };
        let title = format!(
            "Job \"{}\" failed {} time(s) in 24 hours",
            truncate(&job.name, 60),
            failures
        );
        let body = format!(
            "Review the job definition or trigger. Last error: {}",
            truncate(
                row.get::<Option<String>, _>("last_error")
                    .as_deref()
                    .unwrap_or("(none recorded)"),
                220
            )
        );
        let dedupe = format!("suggestion:job_failures:{job_id}:{today}");
        if insert_suggestion(
            state,
            "reliability",
            &title,
            &body,
            &format!("/jobs/{job_id}"),
            &dedupe,
        )
        .await?
        {
            created += 1;
        }
    }

    // 2. Skills waiting for owner validation (once per version).
    let quarantined = sqlx::query(
        "SELECT s.id, s.name, s.current_version_id, v.version FROM skill s JOIN skill_version v ON v.id = s.current_version_id WHERE s.trust_status = 'quarantine'",
    )
    .fetch_all(&state.pool)
    .await
    .map_err(|e| ApiError::internal(e, "scan quarantined skills"))?;
    for row in quarantined {
        let skill_id: String = row.get("id");
        let version: i64 = row.get("version");
        let name: String = row.get("name");
        let title = format!(
            "Skill \"{} v{}\" is waiting in quarantine",
            truncate(&name, 60),
            version
        );
        let body = "Review its instructions and validation report, then validate or reject it. Quarantined skills are never loaded by agents.".to_owned();
        let dedupe = format!("suggestion:skill_quarantine:{skill_id}:{version}");
        if insert_suggestion(state, "trust", &title, &body, "/skills", &dedupe).await? {
            created += 1;
        }
    }

    // 3. No specialist agents: suggest the owner let the main agent expand.
    let specialist_count: i64 =
        sqlx::query_scalar("SELECT COUNT(*) FROM agent WHERE is_main = 0 AND status = 'active'")
            .fetch_one(&state.pool)
            .await
            .map_err(|e| ApiError::internal(e, "scan specialists"))?;
    if specialist_count == 0 {
        let dedupe = format!("suggestion:no_specialists:{today}");
        if insert_suggestion(
            state,
            "capability_gap",
            "Add a specialist for delegated work",
            "Only the main orchestrator is active. Ask the main agent to create a specialist (for example research or developer); any agent.create call is policy-scored and requires your approval.",
            "/agents",
            &dedupe,
        )
        .await?
        {
            created += 1;
        }
    }

    // 4. Repeated policy denials for one agent in the last 24h.
    let denied = sqlx::query(
        "SELECT agent_id, COUNT(*) AS denials FROM tool_call WHERE status = 'denied' AND created_at >= ?1 AND agent_id IS NOT NULL GROUP BY agent_id",
    )
    .bind(&since)
    .fetch_all(&state.pool)
    .await
    .map_err(|e| ApiError::internal(e, "scan denied tool calls"))?;
    for row in denied {
        let count: i64 = row.get("denials");
        if count < (threshold * 3.0).ceil().max(2.0) as i64 {
            continue;
        }
        let agent_id: String = row.get("agent_id");
        let Some(agent) = crate::agents::get_agent(&state.pool, &agent_id).await? else {
            continue;
        };
        let title = format!(
            "Agent \"{}\" hit {} policy denial(s) in 24 hours",
            truncate(&agent.name, 60),
            count
        );
        let body = "Open the agent to review its instructions, tool allowlist, and permissions. Policy cannot be bypassed; adjust the agent or task instead.".to_owned();
        let dedupe = format!("suggestion:policy_denials:{agent_id}:{today}");
        if insert_suggestion(state, "security", &title, &body, "/agents", &dedupe).await? {
            created += 1;
        }
    }
    // 5. Recent failed runs grouped by error category: name the likely gap.
    let failed_runs = sqlx::query(
        "SELECT COALESCE(error_category, 'unknown') AS category, COUNT(*) AS failures, MAX(error) AS sample FROM agent_run WHERE status = 'failed' AND ended_at >= ?1 GROUP BY COALESCE(error_category, 'unknown')",
    )
    .bind(&since)
    .fetch_all(&state.pool)
    .await
    .map_err(|e| ApiError::internal(e, "scan failed runs"))?;
    for row in failed_runs {
        let category: String = row.get("category");
        let failures: i64 = row.get("failures");
        let (title, advice) = match category.as_str() {
            "configuration" => (
                "A task failed because model setup is incomplete",
                "Check that an enabled provider has a valid credential and a model in its catalog. Open Models & providers, refresh the catalog, and test the connection.",
            ),
            "connection" | "provider_http" => (
                "A task failed because the model provider did not answer",
                "Check provider health, base URL, and rate limits. Add a second provider or preferred fallback model so automatic routing can switch when one fails.",
            ),
            "provider_response" => (
                "A task failed because the model reply could not be used",
                "Try a stronger model or a model with reliable tool calling for this task. Check the run log for malformed tool arguments.",
            ),
            "cancelled" => continue,
            _ => (
                "Recent task runs failed",
                "Open the failed run, read the error, and classify the cause: missing tool, credential, permission, model limit, skill, or data.",
            ),
        };
        let sample = row.get::<Option<String>, _>("sample").unwrap_or_default();
        let body = format!(
            "{} failed run(s) in 24 hours ({}). {}{}",
            failures,
            category,
            advice,
            if sample.is_empty() {
                String::new()
            } else {
                format!(" Last error: {}", truncate(&sample, 220))
            }
        );
        let dedupe = format!("suggestion:run_failures:{category}:{today}");
        if insert_suggestion(state, "capability_gap", title, &body, "/tasks", &dedupe).await? {
            created += 1;
        }
    }
    Ok(created)
}

/// Read-only diagnostic report for the Capability Gap Analyst agent and tools.
pub async fn capability_gaps(pool: &SqlitePool, days: i64) -> Result<Value, ApiError> {
    let days = days.clamp(1, 30);
    let since = crate::util::iso(now() - ChronoDuration::days(days));
    let mut gaps: Vec<Value> = Vec::new();

    let failed = sqlx::query(
        "SELECT COALESCE(error_category, 'unknown') AS category, COUNT(*) AS failures, MAX(error) AS sample FROM agent_run WHERE status = 'failed' AND ended_at >= ?1 GROUP BY COALESCE(error_category, 'unknown') ORDER BY failures DESC LIMIT 20",
    )
    .bind(&since)
    .fetch_all(pool)
    .await
    .map_err(|e| ApiError::internal(e, "capability gaps: failed runs"))?;
    for row in failed {
        let category: String = row.get("category");
        if category == "cancelled" {
            continue;
        }
        let (area, cause, recommendation) = match category.as_str() {
            "configuration" => (
                "model_configuration",
                "missing_credential_or_model",
                "Enable a provider with a valid credential and refresh its model catalog.",
            ),
            "connection" | "provider_http" => (
                "model_provider",
                "provider_unavailable_or_rate_limited",
                "Test the provider connection, check rate limits, and keep a second provider or preferred fallback model enabled.",
            ),
            "provider_response" => (
                "model_capability",
                "model_response_or_tool_call_limit",
                "Use a model with reliable tool calling or simplify the task for this step.",
            ),
            "internal" => (
                "infrastructure",
                "internal_error",
                "Read the failed run log and check the server log for the exact cause.",
            ),
            _ => (
                "unknown",
                "review_required",
                "Open the failed run, read the error, and classify the missing capability.",
            ),
        };
        gaps.push(json!({
            "area": area,
            "cause": cause,
            "count": row.get::<i64, _>("failures"),
            "error_category": category,
            "recommendation": recommendation,
            "sample": row.get::<Option<String>, _>("sample").map(|text| truncate(&text, 300)),
        }));
    }

    let enabled_providers: i64 =
        sqlx::query_scalar("SELECT COUNT(*) FROM provider WHERE enabled = 1")
            .fetch_one(pool)
            .await
            .map_err(|e| ApiError::internal(e, "capability gaps: providers"))?;
    let usable_providers: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM provider WHERE enabled = 1 AND status != 'error' AND (locality = 'local' OR (credential_ciphertext IS NOT NULL AND credential_ciphertext != ''))",
    )
    .fetch_one(pool)
    .await
    .map_err(|e| ApiError::internal(e, "capability gaps: usable providers"))?;
    if usable_providers == 0 {
        gaps.push(json!({
            "area": "model_provider",
            "cause": "missing_credential_or_provider",
            "count": 1,
            "recommendation": if enabled_providers == 0 {
                "Enable a provider and add its credential or local server URL."
            } else {
                "An enabled provider is missing a credential or is marked in error. Fix it and run the connection test."
            }
        }));
    }
    let model_count: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM model m JOIN provider p ON p.id = m.provider_id WHERE p.enabled = 1",
    )
    .fetch_one(pool)
    .await
    .map_err(|e| ApiError::internal(e, "capability gaps: models"))?;
    if usable_providers > 0 && model_count == 0 {
        gaps.push(json!({
            "area": "model_catalog",
            "cause": "no_models",
            "count": 1,
            "recommendation": "Refresh the provider model catalog or add a model manually."
        }));
    }

    let disabled_tools: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM tool WHERE enabled = 0")
        .fetch_one(pool)
        .await
        .map_err(|e| ApiError::internal(e, "capability gaps: tools"))?;
    if disabled_tools > 0 {
        gaps.push(json!({
            "area": "tool",
            "cause": "tools_disabled",
            "count": disabled_tools,
            "recommendation": "Review disabled tools on the Tools page and enable only what agents need."
        }));
    }
    let quarantined: i64 =
        sqlx::query_scalar("SELECT COUNT(*) FROM skill WHERE trust_status = 'quarantine'")
            .fetch_one(pool)
            .await
            .map_err(|e| ApiError::internal(e, "capability gaps: skills"))?;
    if quarantined > 0 {
        gaps.push(json!({
            "area": "skill",
            "cause": "skills_awaiting_validation",
            "count": quarantined,
            "recommendation": "Review quarantined skills and validate the safe ones so agents can use them."
        }));
    }
    let mcp_errors =
        sqlx::query("SELECT name, last_error FROM mcp_server WHERE status = 'error' LIMIT 10")
            .fetch_all(pool)
            .await
            .map_err(|e| ApiError::internal(e, "capability gaps: mcp"))?;
    for row in mcp_errors {
        gaps.push(json!({
            "area": "integration",
            "cause": "mcp_server_error",
            "count": 1,
            "name": row.get::<String, _>("name"),
            "recommendation": "Check the MCP server URL, token, and tool discovery on the Tools page.",
            "sample": row.get::<Option<String>, _>("last_error").map(|text| truncate(&text, 300)),
        }));
    }

    Ok(json!({
        "window_days": days,
        "gaps": gaps,
        "checked_at": now_iso(),
        "summary": {
            "enabled_providers": enabled_providers,
            "usable_providers": usable_providers,
            "models": model_count,
            "disabled_tools": disabled_tools,
            "quarantined_skills": quarantined
        }
    }))
}

pub async fn list_suggestions(
    pool: &SqlitePool,
    status: Option<&str>,
    limit: i64,
) -> Result<Vec<Value>, ApiError> {
    let rows = sqlx::query(
        "SELECT * FROM suggestion WHERE (?1 IS NULL OR status = ?1) ORDER BY created_at DESC LIMIT ?2",
    )
    .bind(status)
    .bind(limit.clamp(1, 100))
    .fetch_all(pool)
    .await
    .map_err(|e| ApiError::internal(e, "list suggestions"))?;
    Ok(rows
        .iter()
        .map(|row| {
            json!({
                "id": row.get::<String, _>("id"),
                "kind": row.get::<String, _>("kind"),
                "title": row.get::<String, _>("title"),
                "body": row.get::<String, _>("body"),
                "deep_link": row.get::<Option<String>, _>("deep_link"),
                "status": row.get::<String, _>("status"),
                "created_at": row.get::<String, _>("created_at"),
                "updated_at": row.get::<String, _>("updated_at"),
            })
        })
        .collect())
}

pub async fn update_suggestion(
    pool: &SqlitePool,
    id: &str,
    status: &str,
) -> Result<Value, ApiError> {
    if !matches!(status, "open" | "accepted" | "dismissed") {
        return Err(ApiError::bad_request(
            "invalid_suggestion_status",
            "Suggestion status must be open, accepted, or dismissed.",
        ));
    }
    let changed = sqlx::query("UPDATE suggestion SET status = ?1, updated_at = ?2 WHERE id = ?3")
        .bind(status)
        .bind(now_iso())
        .bind(id)
        .execute(pool)
        .await
        .map_err(|e| ApiError::internal(e, "update suggestion"))?;
    if changed.rows_affected() == 0 {
        return Err(ApiError::not_found("Suggestion not found."));
    }
    let row = sqlx::query("SELECT * FROM suggestion WHERE id = ?1")
        .bind(id)
        .fetch_one(pool)
        .await
        .map_err(|e| ApiError::internal(e, "read suggestion"))?;
    Ok(json!({
        "id": row.get::<String, _>("id"),
        "kind": row.get::<String, _>("kind"),
        "title": row.get::<String, _>("title"),
        "body": row.get::<String, _>("body"),
        "deep_link": row.get::<Option<String>, _>("deep_link"),
        "status": row.get::<String, _>("status"),
        "created_at": row.get::<String, _>("created_at"),
        "updated_at": row.get::<String, _>("updated_at"),
    }))
}

/// Maintenance: prune very old activity rows. Audit events are retained.
pub async fn prune_old_activity(pool: &SqlitePool, keep_days: i64) -> Result<u64, ApiError> {
    let cutoff = crate::util::iso(now() - ChronoDuration::days(keep_days.max(7)));
    let result = sqlx::query("DELETE FROM activity_event WHERE created_at < ?1")
        .bind(&cutoff)
        .execute(pool)
        .await
        .map_err(|e| ApiError::internal(e, "prune activity"))?;
    Ok(result.rows_affected())
}

pub async fn system_status(state: &AppState) -> Result<Value, ApiError> {
    let backups = crate::backup::list_backups(state).await?;
    let last_backup = backups.first().cloned();
    let chromium = crate::browser::find_chromium(state.config.chromium_path.as_deref())
        .map(|path| path.to_string_lossy().to_string());
    let settings = load_settings(&state.pool)
        .await
        .map_err(|e| ApiError::internal(e, "system status settings"))?;
    Ok(json!({
        "version": env!("CARGO_PKG_VERSION"),
        "phase": agent_os_contracts::PHASE,
        "environment": state.config.environment.as_str(),
        "database": "SQLite (WAL, embedded migrations)",
        "jobs_engine": "Rust-native durable SQLite workflow engine",
        "chromium_path": chromium,
        "chromium_available": chromium.is_some(),
        "allow_private_network": settings.risk.allow_private_network,
        "quiet_hours_enabled": settings.quiet_hours.enabled,
        "backup_count": backups.len(),
        "last_backup": last_backup,
        "audit_chain_ok": audit::verify_audit_chain(&state.pool).await.map(|(ok, _)| ok).unwrap_or(false),
    }))
}
