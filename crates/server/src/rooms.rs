//! Shared task rooms: durable conversation between the owner and agents.

use serde_json::{Value, json};
use sqlx::{Row, SqlitePool};

use crate::error::ApiError;
use crate::util::{new_id, now_iso, truncate};

async fn ensure_room(pool: &SqlitePool, task_id: &str) -> Result<String, ApiError> {
    if let Some(id) = sqlx::query_scalar::<_, String>("SELECT id FROM room WHERE task_id = ?1")
        .bind(task_id)
        .fetch_optional(pool)
        .await
        .map_err(|e| ApiError::internal(e, "find room"))?
    {
        return Ok(id);
    }
    let title: String = sqlx::query_scalar("SELECT title FROM task WHERE id = ?1")
        .bind(task_id)
        .fetch_optional(pool)
        .await
        .map_err(|e| ApiError::internal(e, "read task title for room"))?
        .ok_or_else(|| ApiError::not_found("Task not found."))?;
    let id = new_id();
    sqlx::query("INSERT INTO room (id, task_id, title, created_at) VALUES (?1, ?2, ?3, ?4)")
        .bind(&id)
        .bind(task_id)
        .bind(truncate(&title, 120))
        .bind(now_iso())
        .execute(pool)
        .await
        .map_err(|e| ApiError::internal(e, "create room"))?;
    Ok(id)
}

pub async fn post_message(
    pool: &SqlitePool,
    task_id: &str,
    sender_kind: &str,
    sender_id: Option<&str>,
    sender_name: &str,
    kind: &str,
    content: &str,
) -> Result<Value, ApiError> {
    let room_id = ensure_room(pool, task_id).await?;
    let content = content.trim();
    if content.is_empty() || content.chars().count() > 20_000 {
        return Err(ApiError::bad_request(
            "invalid_message",
            "Message content is required and must be 20,000 characters or fewer.",
        ));
    }
    let id = new_id();
    let created_at = now_iso();
    sqlx::query(
        "INSERT INTO room_message (id, room_id, sender_kind, sender_id, sender_name, kind, content, created_at)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)",
    )
    .bind(&id)
    .bind(&room_id)
    .bind(sender_kind)
    .bind(sender_id)
    .bind(sender_name)
    .bind(kind)
    .bind(content)
    .bind(&created_at)
    .execute(pool)
    .await
    .map_err(|e| ApiError::internal(e, "post room message"))?;
    Ok(json!({
        "id": id,
        "room_id": room_id,
        "task_id": task_id,
        "sender_kind": sender_kind,
        "sender_id": sender_id,
        "sender_name": sender_name,
        "kind": kind,
        "content": content,
        "created_at": created_at,
    }))
}

pub async fn room_for_task(pool: &SqlitePool, task_id: &str) -> Result<Value, ApiError> {
    let task_exists: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM task WHERE id = ?1")
        .bind(task_id)
        .fetch_one(pool)
        .await
        .map_err(|e| ApiError::internal(e, "check task for room"))?;
    if task_exists == 0 {
        return Err(ApiError::not_found("Task not found."));
    }
    let room = sqlx::query("SELECT id, title, created_at FROM room WHERE task_id = ?1")
        .bind(task_id)
        .fetch_optional(pool)
        .await
        .map_err(|e| ApiError::internal(e, "read room"))?;
    let Some(room) = room else {
        return Ok(json!({"task_id": task_id, "room": null, "messages": []}));
    };
    let room_id: String = room.get("id");
    let rows = sqlx::query(
        "SELECT * FROM room_message WHERE room_id = ?1 ORDER BY created_at ASC LIMIT 500",
    )
    .bind(&room_id)
    .fetch_all(pool)
    .await
    .map_err(|e| ApiError::internal(e, "list room messages"))?;
    let messages: Vec<Value> = rows
        .iter()
        .map(|row| {
            json!({
                "id": row.get::<String, _>("id"),
                "sender_kind": row.get::<String, _>("sender_kind"),
                "sender_id": row.get::<Option<String>, _>("sender_id"),
                "sender_name": row.get::<String, _>("sender_name"),
                "kind": row.get::<String, _>("kind"),
                "content": row.get::<String, _>("content"),
                "created_at": row.get::<String, _>("created_at"),
            })
        })
        .collect();
    Ok(json!({
        "task_id": task_id,
        "room": {
            "id": room_id,
            "title": room.get::<String, _>("title"),
            "created_at": room.get::<String, _>("created_at"),
        },
        "messages": messages,
    }))
}
