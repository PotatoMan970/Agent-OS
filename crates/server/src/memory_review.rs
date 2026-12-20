//! Nightly memory review.
//!
//! At midnight in the user's timezone, the main agent gets a maintenance task
//! that reads chats with new messages since the last review and saves anything
//! worth remembering with `memory.save`. If the system is busy at midnight,
//! the review moves 2 hours later, and 2 more hours for each check that still
//! finds active work.

use chrono::{DateTime, Duration as ChronoDuration, SecondsFormat, TimeZone, Utc};
use chrono_tz::Tz;
use serde_json::json;
use sqlx::{Row, SqlitePool};

use crate::agents::{self, MAIN_AGENT_ID};
use crate::error::ApiError;
use crate::settings;
use crate::state::AppState;
use crate::tasks::{self, NewTask};
use crate::util::{now_iso, truncate};

const NEXT_AT_KEY: &str = "memory_review_next_at";
const LAST_RUN_KEY: &str = "memory_review_last_run";
const DEFER_HOURS: i64 = 2;
const MAX_CHATS: i64 = 15;
const MAX_CHAT_CHARS: usize = 3500;

async fn get_meta(pool: &SqlitePool, key: &str) -> Result<Option<String>, sqlx::Error> {
    sqlx::query_scalar("SELECT value FROM system_metadata WHERE key = ?1")
        .bind(key)
        .fetch_optional(pool)
        .await
}

async fn set_meta(pool: &SqlitePool, key: &str, value: &str) -> Result<(), sqlx::Error> {
    sqlx::query(
        "INSERT INTO system_metadata (key, value) VALUES (?1, ?2) ON CONFLICT(key) DO UPDATE SET value = excluded.value, updated_at = ?3",
    )
    .bind(key)
    .bind(value)
    .bind(now_iso())
    .execute(pool)
    .await?;
    Ok(())
}

/// The next local midnight strictly after `at` in timezone `tz`.
pub fn next_local_midnight(tz: Tz, at: DateTime<Utc>) -> DateTime<Utc> {
    let local = at.with_timezone(&tz);
    let mut date = local
        .date_naive()
        .succ_opt()
        .unwrap_or_else(|| local.date_naive());
    for _ in 0..3 {
        let Some(naive) = date.and_hms_opt(0, 0, 0) else {
            break;
        };
        let candidate = tz
            .from_local_datetime(&naive)
            .earliest()
            .unwrap_or_else(|| tz.from_utc_datetime(&naive))
            .with_timezone(&Utc);
        if candidate > at {
            return candidate;
        }
        let Some(next) = date.succ_opt() else {
            break;
        };
        date = next;
    }
    at + ChronoDuration::days(1)
}

async fn workspace_busy(pool: &SqlitePool) -> Result<bool, sqlx::Error> {
    let active_runs: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM agent_run WHERE status IN ('queued','running','waiting_approval','waiting_children','waiting_user')",
    )
    .fetch_one(pool)
    .await?;
    let active_jobs: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM job_run WHERE status IN ('queued','running','waiting')",
    )
    .fetch_one(pool)
    .await?;
    Ok(active_runs > 0 || active_jobs > 0)
}

/// Build the review prompt from chats that changed since `since`. Returns
/// `None` when there is nothing new to review.
async fn build_review_prompt(pool: &SqlitePool, since: &str) -> Result<Option<String>, ApiError> {
    let chats = sqlx::query(
        "SELECT c.id, c.title, c.updated_at, COALESCE(a.name, c.agent_id) AS agent_name
         FROM chat c LEFT JOIN agent a ON a.id = c.agent_id
         WHERE c.updated_at > ?1
         ORDER BY c.updated_at DESC LIMIT ?2",
    )
    .bind(since)
    .bind(MAX_CHATS)
    .fetch_all(pool)
    .await
    .map_err(|e| ApiError::internal(e, "read chats for memory review"))?;

    let mut sections = Vec::new();
    for chat in &chats {
        let chat_id: String = chat.get("id");
        let title: String = chat.get("title");
        let agent_name: String = chat.get("agent_name");
        let updated_at: String = chat.get("updated_at");
        let tasks = sqlx::query(
            "SELECT description, result, created_by, status, created_at FROM task WHERE chat_id = ?1 ORDER BY created_at ASC",
        )
        .bind(&chat_id)
        .fetch_all(pool)
        .await
        .map_err(|e| ApiError::internal(e, "read chat tasks for memory review"))?;
        let events = sqlx::query(
            "SELECT content, created_at FROM chat_event WHERE chat_id = ?1 ORDER BY created_at ASC",
        )
        .bind(&chat_id)
        .fetch_all(pool)
        .await
        .map_err(|e| ApiError::internal(e, "read chat events for memory review"))?;
        if tasks.is_empty() && events.is_empty() {
            continue;
        }
        let mut transcript = String::new();
        for task in &tasks {
            let created_by: String = task.get("created_by");
            let description: String = task.get("description");
            let result: Option<String> = task.get("result");
            let status: String = task.get("status");
            let speaker = match created_by.as_str() {
                "owner" => "User".to_owned(),
                "system" => "System".to_owned(),
                _ => format!("Delegated task to {agent_name}"),
            };
            transcript.push_str(&format!(
                "\n[{speaker}] {}\n",
                truncate(description.trim(), 1200)
            ));
            if let Some(result) = result.filter(|text| !text.trim().is_empty()) {
                transcript.push_str(&format!(
                    "[{agent_name}] ({status}) {}\n",
                    truncate(result.trim(), 1500)
                ));
            } else if status != "completed" {
                transcript.push_str(&format!("[{agent_name}] status: {status}\n"));
            }
            if transcript.chars().count() > MAX_CHAT_CHARS {
                break;
            }
        }
        for event in &events {
            let content: String = event.get("content");
            transcript.push_str(&format!("\n[Event] {content}\n"));
            if transcript.chars().count() > MAX_CHAT_CHARS {
                break;
            }
        }
        if transcript.trim().is_empty() {
            continue;
        }
        sections.push(format!(
            "### Chat with {agent_name} — {title} (updated {updated_at})\n{}",
            truncate(&transcript, MAX_CHAT_CHARS)
        ));
    }
    if sections.is_empty() {
        return Ok(None);
    }
    let prompt = format!(
        "Nightly memory review. This is a background maintenance task, not a user message.\n\n\
Review the chats below that changed since {since}. Decide if anything should be saved as durable memory: facts about the user, their preferences and names, decisions, project details, constraints, or lessons for future work.\n\n\
Use memory.save to store each useful item. Use scope_type \"owner\" for facts about the user, \"shared\" for team-wide knowledge, and \"agent\" for your own notes. Give each memory a clear title. Do not save small talk, passwords or secrets, or duplicates of memories you already have. If nothing is worth saving, do nothing.\n\n\
When you are finished, reply with a short list of the memories you saved (or say that nothing new was saved).\n\n\
Chats since {since}:\n\n{}",
        sections.join("\n\n")
    );
    Ok(Some(prompt))
}

/// Called on every worker tick. Safe to call repeatedly.
pub async fn maybe_schedule(state: &AppState) -> Result<(), ApiError> {
    let settings = settings::load_settings(&state.pool)
        .await
        .map_err(|e| ApiError::internal(e, "load settings for memory review"))?;
    let tz: Tz = settings.timezone.parse().unwrap_or(chrono_tz::UTC);
    let now = Utc::now();
    let stored_next = get_meta(&state.pool, NEXT_AT_KEY)
        .await
        .map_err(|e| ApiError::internal(e, "read memory review schedule"))?;
    let next_at = stored_next
        .as_deref()
        .and_then(|raw| DateTime::parse_from_rfc3339(raw).ok())
        .map(|value| value.with_timezone(&Utc))
        .unwrap_or_else(|| next_local_midnight(tz, now));
    if stored_next.is_none() {
        set_meta(
            &state.pool,
            NEXT_AT_KEY,
            &next_at.to_rfc3339_opts(SecondsFormat::Secs, true),
        )
        .await
        .map_err(|e| ApiError::internal(e, "store memory review schedule"))?;
    }
    if now < next_at {
        return Ok(());
    }

    if workspace_busy(&state.pool)
        .await
        .map_err(|e| ApiError::internal(e, "check active work for memory review"))?
    {
        let deferred = now + ChronoDuration::hours(DEFER_HOURS);
        set_meta(
            &state.pool,
            NEXT_AT_KEY,
            &deferred.to_rfc3339_opts(SecondsFormat::Secs, true),
        )
        .await
        .map_err(|e| ApiError::internal(e, "defer memory review"))?;
        return Ok(());
    }

    let since = get_meta(&state.pool, LAST_RUN_KEY)
        .await
        .map_err(|e| ApiError::internal(e, "read last memory review"))?
        .unwrap_or_else(|| "1970-01-01T00:00:00Z".to_owned());
    let prompt = build_review_prompt(&state.pool, &since).await?;
    let now_text = now_iso();
    if let Some(prompt) = prompt {
        let main = agents::require_agent(&state.pool, MAIN_AGENT_ID).await?;
        if main.status != "active" {
            let deferred = now + ChronoDuration::hours(DEFER_HOURS);
            set_meta(
                &state.pool,
                NEXT_AT_KEY,
                &deferred.to_rfc3339_opts(SecondsFormat::Secs, true),
            )
            .await
            .map_err(|e| ApiError::internal(e, "defer memory review for paused main agent"))?;
            return Ok(());
        }
        let chat_id = tasks::ensure_default_chat(&state.pool, MAIN_AGENT_ID).await?;
        let spec = NewTask {
            title: "Nightly memory review".to_owned(),
            description: prompt,
            category: "memory".to_owned(),
            priority: 0,
            project_id: None,
            agent_id: Some(MAIN_AGENT_ID.to_owned()),
            created_by: "system".to_owned(),
            actor_name: "Agent OS".to_owned(),
            parent_task_id: None,
            parent_run_id: None,
            root_task_id: None,
            root_run_id: None,
            depth: 0,
            trigger_kind: "schedule".to_owned(),
            context: json!({"memory_review": true, "since": since}),
            acceptance_criteria: vec![],
            max_depth: None,
            delegated_tools: None,
            chat_id: Some(chat_id),
        };
        tasks::create_task_with_run(state, spec).await?;
    }
    set_meta(&state.pool, LAST_RUN_KEY, &now_text)
        .await
        .map_err(|e| ApiError::internal(e, "store last memory review"))?;
    let next = next_local_midnight(tz, now);
    set_meta(
        &state.pool,
        NEXT_AT_KEY,
        &next.to_rfc3339_opts(SecondsFormat::Secs, true),
    )
    .await
    .map_err(|e| ApiError::internal(e, "store next memory review"))?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn next_midnight_is_two_hours_after_late_evening() {
        let tz: Tz = "UTC".parse().unwrap();
        let at = Utc
            .with_ymd_and_hms(2026, 5, 10, 22, 30, 0)
            .single()
            .unwrap();
        let next = next_local_midnight(tz, at);
        assert_eq!(
            next,
            Utc.with_ymd_and_hms(2026, 5, 11, 0, 0, 0).single().unwrap()
        );
    }

    #[test]
    fn next_midnight_from_local_timezone() {
        let tz: Tz = "Europe/Amsterdam".parse().unwrap();
        // 23:30 UTC on 10 May is 01:30 local on 11 May (UTC+2).
        let at = Utc
            .with_ymd_and_hms(2026, 5, 10, 23, 30, 0)
            .single()
            .unwrap();
        let next = next_local_midnight(tz, at);
        // Next local midnight is 12 May 00:00 local = 11 May 22:00 UTC.
        assert_eq!(
            next,
            Utc.with_ymd_and_hms(2026, 5, 11, 22, 0, 0)
                .single()
                .unwrap()
        );
    }
}
