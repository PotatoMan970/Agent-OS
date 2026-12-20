//! Notification inbox and preference-aware delivery to Web Push.
//!
//! The inbox is durable in SQLite. Web Push is the only outbound notification
//! channel; quiet hours suppress push for non-critical categories while the
//! inbox entry is still recorded.

use serde_json::{Value, json};
use sqlx::{Row, SqlitePool};

use crate::error::ApiError;
use crate::settings::{Settings, in_quiet_hours, load_settings};
use crate::state::AppState;
use crate::util::{new_id, now, now_iso, truncate};

fn preference_enabled(settings: &Settings, category: &str) -> bool {
    match category {
        "job_completed" => settings.notifications.job_completed,
        "job_failed" => settings.notifications.job_failed,
        "approval_required" => settings.notifications.approval_required,
        "task_completed" => settings.notifications.task_completed,
        "task_failed" => settings.notifications.task_failed,
        "suggestion" => settings.notifications.suggestion,
        "test" | "system" => true,
        _ => true,
    }
}

pub async fn create_notification(
    state: &AppState,
    category: &str,
    priority: &str,
    title: &str,
    body: &str,
    deep_link: Option<&str>,
    dedupe_key: Option<&str>,
) -> Result<Option<String>, ApiError> {
    let settings = load_settings(&state.pool)
        .await
        .map_err(|e| ApiError::internal(e, "load settings for notification"))?;
    if !preference_enabled(&settings, category) {
        return Ok(None);
    }
    let id = new_id();
    let created_at = now_iso();
    let inserted = sqlx::query(
        "INSERT OR IGNORE INTO notification (id, category, priority, title, body, deep_link, dedupe_key, created_at) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)",
    )
    .bind(&id)
    .bind(category)
    .bind(priority)
    .bind(truncate(title, 140))
    .bind(truncate(body, 500))
    .bind(deep_link)
    .bind(dedupe_key)
    .bind(&created_at)
    .execute(&state.pool)
    .await
    .map_err(|e| ApiError::internal(e, "insert notification"))?;
    if inserted.rows_affected() == 0 {
        return Ok(None);
    }

    let critical = priority == "critical" || category == "approval_required";
    let quiet = in_quiet_hours(&settings, now());
    if !(quiet && !critical) {
        // Push delivery must never break the triggering workflow. Failures are
        // recorded on the subscription row and logged inside push::deliver.
        if let Err(error) =
            crate::push::deliver_best_effort(state, &id, title, body, deep_link).await
        {
            tracing::warn!(%error, notification_id = %id, "web push delivery failed");
        }
    }
    Ok(Some(id))
}

pub async fn notify_job_finished(
    state: &AppState,
    job_name: &str,
    job_id: &str,
    run_id: &str,
    success: bool,
    result: Option<&str>,
    error: Option<&str>,
) -> Result<(), ApiError> {
    let category = if success {
        "job_completed"
    } else {
        "job_failed"
    };
    let title = format!(
        "Job {}: {job_name}",
        if success { "completed" } else { "failed" }
    );
    let body = if success {
        result
            .unwrap_or("The job finished successfully.")
            .to_owned()
    } else {
        error.unwrap_or("The job failed.").to_owned()
    };
    let deep_link = format!("/jobs/{job_id}?run={run_id}");
    create_notification(
        state,
        category,
        if success { "normal" } else { "high" },
        &title,
        &body,
        Some(&deep_link),
        Some(&format!("job:{run_id}:{category}")),
    )
    .await?;
    Ok(())
}

pub async fn notify_approval_required(
    state: &AppState,
    approval_id: &str,
    summary: &str,
    risk_score: i64,
) -> Result<(), ApiError> {
    create_notification(
        state,
        "approval_required",
        "critical",
        "Approval required",
        &format!("{summary} (risk score {risk_score}). Open Approvals to allow or reject."),
        Some("/approvals"),
        Some(&format!("approval:{approval_id}")),
    )
    .await?;
    Ok(())
}

pub async fn notify_task_finished(
    state: &AppState,
    task_id: &str,
    title: &str,
    success: bool,
    summary: Option<&str>,
) -> Result<(), ApiError> {
    let category = if success {
        "task_completed"
    } else {
        "task_failed"
    };
    create_notification(
        state,
        category,
        if success { "normal" } else { "high" },
        &format!(
            "Task {}: {}",
            if success { "completed" } else { "failed" },
            truncate(title, 100)
        ),
        summary.unwrap_or(if success {
            "The task finished successfully."
        } else {
            "The task failed. Open it for details."
        }),
        Some(&format!("/tasks/{task_id}")),
        Some(&format!("task:{task_id}:{category}")),
    )
    .await?;
    Ok(())
}

pub async fn list_notifications(
    pool: &SqlitePool,
    unread_only: bool,
    limit: i64,
) -> Result<Value, ApiError> {
    let rows = sqlx::query(
        "SELECT * FROM notification WHERE (?1 = 0 OR read_at IS NULL) ORDER BY created_at DESC LIMIT ?2",
    )
    .bind(if unread_only { 1 } else { 0 })
    .bind(limit.clamp(1, 200))
    .fetch_all(pool)
    .await
    .map_err(|e| ApiError::internal(e, "list notifications"))?;
    let unread: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM notification WHERE read_at IS NULL")
        .fetch_one(pool)
        .await
        .map_err(|e| ApiError::internal(e, "unread notification count"))?;
    let items: Vec<Value> = rows
        .iter()
        .map(|row| {
            json!({
                "id": row.get::<String, _>("id"),
                "category": row.get::<String, _>("category"),
                "priority": row.get::<String, _>("priority"),
                "title": row.get::<String, _>("title"),
                "body": row.get::<String, _>("body"),
                "deep_link": row.get::<Option<String>, _>("deep_link"),
                "read": row.get::<Option<String>, _>("read_at").is_some(),
                "read_at": row.get::<Option<String>, _>("read_at"),
                "created_at": row.get::<String, _>("created_at"),
            })
        })
        .collect();
    Ok(json!({"items": items, "unread": unread}))
}

pub async fn mark_read(pool: &SqlitePool, id: &str) -> Result<Value, ApiError> {
    let result =
        sqlx::query("UPDATE notification SET read_at = COALESCE(read_at, ?1) WHERE id = ?2")
            .bind(now_iso())
            .bind(id)
            .execute(pool)
            .await
            .map_err(|e| ApiError::internal(e, "mark notification read"))?;
    if result.rows_affected() == 0 {
        return Err(ApiError::not_found("Notification not found."));
    }
    Ok(json!({"ok": true, "id": id}))
}

pub async fn mark_all_read(pool: &SqlitePool) -> Result<Value, ApiError> {
    let result = sqlx::query("UPDATE notification SET read_at = ?1 WHERE read_at IS NULL")
        .bind(now_iso())
        .execute(pool)
        .await
        .map_err(|e| ApiError::internal(e, "mark all notifications read"))?;
    Ok(json!({"ok": true, "updated": result.rows_affected()}))
}
