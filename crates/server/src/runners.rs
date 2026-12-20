//! Local runner pairing, outbound WebSocket connections, and policy-approved
//! command dispatch. Runners connect outbound to the server; the server never
//! opens an inbound connection to the runner.

use std::collections::HashMap;
use std::sync::LazyLock;
use std::time::Duration;

use axum::extract::ws::{Message, WebSocket, WebSocketUpgrade};
use axum::extract::{Extension, State};
use axum::http::{HeaderMap, StatusCode};
use axum::response::Response;
use chrono::Duration as ChronoDuration;
use futures_util::{SinkExt, StreamExt};
use serde::Deserialize;
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use sqlx::{Row, SqlitePool};
use tokio::sync::{Mutex, mpsc};

use crate::audit::{self, AuditEntry, constant_time_eq};
use crate::error::ApiError;
use crate::middleware::RequestId;
use crate::state::AppState;
use crate::util::{new_id, now, now_iso, parse_time, to_json, truncate};
use crate::vault::random_token;

static CONNECTIONS: LazyLock<Mutex<HashMap<String, mpsc::UnboundedSender<String>>>> =
    LazyLock::new(|| Mutex::new(HashMap::new()));

fn hash_token(token: &str) -> String {
    hex::encode(Sha256::digest(token.as_bytes()))
}

fn normalize_code(code: &str) -> String {
    code.chars()
        .filter(|ch| ch.is_ascii_alphanumeric())
        .map(|ch| ch.to_ascii_uppercase())
        .collect()
}

fn generate_pairing_code() -> String {
    const ALPHABET: &[u8] = b"ABCDEFGHJKLMNPQRSTUVWXYZ23456789";
    let bytes = crate::vault::random_bytes(12);
    let code: String = bytes
        .iter()
        .map(|byte| ALPHABET[*byte as usize % ALPHABET.len()] as char)
        .collect();
    format!("{}-{}-{}", &code[0..4], &code[4..8], &code[8..12])
}

pub async fn create_pairing(pool: &SqlitePool, actor: &str) -> Result<Value, ApiError> {
    let code = generate_pairing_code();
    let id = new_id();
    let created = now();
    let expires_at = crate::util::iso(created + ChronoDuration::minutes(10));
    sqlx::query(
        "INSERT INTO runner_pairing (id, code_hash, expires_at, created_at) VALUES (?1, ?2, ?3, ?4)",
    )
    .bind(&id)
    .bind(hash_token(&normalize_code(&code)))
    .bind(&expires_at)
    .bind(crate::util::iso(created))
    .execute(pool)
    .await
    .map_err(|e| ApiError::internal(e, "create runner pairing"))?;
    let _ = audit::record(
        pool,
        AuditEntry {
            actor,
            action: "runner.pairing_created",
            target: Some(&id),
            policy_decision: Some("ALLOW"),
            details: json!({"expires_at": expires_at}),
            correlation_id: None,
        },
    )
    .await;
    Ok(
        json!({"code": code, "expires_at": expires_at, "instructions": "Run `agent-os-local-runner enroll --server <url> --code <code> --name <device>` on the machine you want to pair."}),
    )
}

#[derive(Debug, Deserialize)]
pub struct EnrollInput {
    pub code: String,
    pub device_name: String,
    #[serde(default)]
    pub capabilities: Vec<String>,
    #[serde(default)]
    pub version: Option<String>,
}

/// Public enrollment endpoint. A valid, unused, unexpired pairing code created
/// by the authenticated owner is exchanged once for a bearer token.
pub async fn enroll(state: &AppState, input: EnrollInput) -> Result<Value, ApiError> {
    let device_name = input.device_name.trim();
    if device_name.is_empty() || device_name.chars().count() > 80 {
        return Err(ApiError::bad_request(
            "invalid_runner",
            "Device name is required and must be 80 characters or fewer.",
        ));
    }
    let code_hash = hash_token(&normalize_code(&input.code));
    let now_dt = now();
    let now_text = crate::util::iso(now_dt);
    let row =
        sqlx::query("SELECT id, expires_at, used_at FROM runner_pairing WHERE code_hash = ?1")
            .bind(&code_hash)
            .fetch_optional(&state.pool)
            .await
            .map_err(|e| ApiError::internal(e, "read pairing code"))?;
    let Some(row) = row else {
        return Err(ApiError::forbidden(
            "invalid_pairing_code",
            "The pairing code is invalid, expired, or already used.",
        ));
    };
    if row.get::<Option<String>, _>("used_at").is_some()
        || parse_time(&row.get::<String, _>("expires_at")).is_none_or(|at| at <= now_dt)
    {
        return Err(ApiError::forbidden(
            "invalid_pairing_code",
            "The pairing code is invalid, expired, or already used.",
        ));
    }
    let pairing_id: String = row.get("id");
    let used =
        sqlx::query("UPDATE runner_pairing SET used_at = ?1 WHERE id = ?2 AND used_at IS NULL")
            .bind(&now_text)
            .bind(&pairing_id)
            .execute(&state.pool)
            .await
            .map_err(|e| ApiError::internal(e, "consume pairing code"))?;
    if used.rows_affected() != 1 {
        return Err(ApiError::forbidden(
            "invalid_pairing_code",
            "The pairing code is invalid, expired, or already used.",
        ));
    }

    let token = format!("rnr_{}", random_token(32));
    let runner_id = new_id();
    let capabilities = if input.capabilities.is_empty() {
        vec!["shell.exec".to_owned()]
    } else {
        input.capabilities.iter().take(20).cloned().collect()
    };
    sqlx::query(
        "INSERT INTO runner (id, device_name, token_hash, capabilities_json, version, status, enrolled_at, last_seen_at) VALUES (?1, ?2, ?3, ?4, ?5, 'online', ?6, ?6)",
    )
    .bind(&runner_id)
    .bind(device_name)
    .bind(hash_token(&token))
    .bind(to_json(&capabilities))
    .bind(input.version.as_deref().map(|value| truncate(value, 60)))
    .bind(&now_text)
    .execute(&state.pool)
    .await
    .map_err(|e| ApiError::internal(e, "insert runner"))?;

    let _ = audit::record(
        &state.pool,
        AuditEntry {
            actor: "owner",
            action: "runner.enrolled",
            target: Some(&runner_id),
            policy_decision: Some("ALLOW"),
            details: json!({"device_name": device_name, "capabilities": capabilities}),
            correlation_id: None,
        },
    )
    .await;
    let _ = audit::activity(
        &state.pool,
        "system",
        None,
        "Runner",
        "runner.enrolled",
        "runner",
        Some(&runner_id),
        &format!("Paired local runner {device_name}"),
    )
    .await;
    Ok(
        json!({"runner_id": runner_id, "token": token, "device_name": device_name, "capabilities": capabilities}),
    )
}

fn runner_view(row: &sqlx::sqlite::SqliteRow) -> Value {
    let status: String = row.get("status");
    let last_seen: Option<String> = row.get("last_seen_at");
    let stale = status == "online"
        && last_seen
            .as_deref()
            .and_then(parse_time)
            .is_none_or(|at| (now() - at) > ChronoDuration::seconds(45));
    let effective = if row.get::<Option<String>, _>("revoked_at").is_some() {
        "revoked"
    } else if stale {
        "offline"
    } else {
        status.as_str()
    };
    json!({
        "id": row.get::<String, _>("id"),
        "device_name": row.get::<String, _>("device_name"),
        "capabilities": crate::util::parse_json(&row.get::<String, _>("capabilities_json")),
        "version": row.get::<Option<String>, _>("version"),
        "status": effective,
        "enrolled_at": row.get::<String, _>("enrolled_at"),
        "last_seen_at": last_seen,
        "revoked_at": row.get::<Option<String>, _>("revoked_at"),
    })
}

pub async fn list_runners(pool: &SqlitePool) -> Result<Vec<Value>, ApiError> {
    let rows = sqlx::query("SELECT * FROM runner ORDER BY enrolled_at DESC")
        .fetch_all(pool)
        .await
        .map_err(|e| ApiError::internal(e, "list runners"))?;
    Ok(rows.iter().map(runner_view).collect())
}

pub async fn get_runner(pool: &SqlitePool, id: &str) -> Result<Option<Value>, ApiError> {
    let row = sqlx::query("SELECT * FROM runner WHERE id = ?1")
        .bind(id)
        .fetch_optional(pool)
        .await
        .map_err(|e| ApiError::internal(e, "get runner"))?;
    Ok(row.as_ref().map(runner_view))
}

pub async fn revoke_runner(pool: &SqlitePool, id: &str, actor: &str) -> Result<Value, ApiError> {
    let now_text = now_iso();
    let changed = sqlx::query(
        "UPDATE runner SET status = 'revoked', revoked_at = COALESCE(revoked_at, ?1) WHERE id = ?2",
    )
    .bind(&now_text)
    .bind(id)
    .execute(pool)
    .await
    .map_err(|e| ApiError::internal(e, "revoke runner"))?;
    if changed.rows_affected() == 0 {
        return Err(ApiError::not_found("Runner not found."));
    }
    if let Some(sender) = CONNECTIONS.lock().await.remove(id) {
        let _ = sender.send(json!({"type": "revoked"}).to_string());
    }
    let _ = audit::record(
        pool,
        AuditEntry {
            actor,
            action: "runner.revoked",
            target: Some(id),
            policy_decision: Some("ALLOW"),
            details: json!({}),
            correlation_id: None,
        },
    )
    .await;
    get_runner(pool, id)
        .await?
        .ok_or_else(|| ApiError::not_found("Runner not found."))
}

async fn find_runner_by_token(
    pool: &SqlitePool,
    token: &str,
) -> Result<Option<(String, String)>, ApiError> {
    let row = sqlx::query(
        "SELECT id, device_name FROM runner WHERE token_hash = ?1 AND revoked_at IS NULL",
    )
    .bind(hash_token(token))
    .fetch_optional(pool)
    .await
    .map_err(|e| ApiError::internal(e, "runner token lookup"))?;
    Ok(row.map(|row| (row.get("id"), row.get("device_name"))))
}

fn bearer_token(headers: &HeaderMap) -> Option<String> {
    headers
        .get(axum::http::header::AUTHORIZATION)
        .and_then(|value| value.to_str().ok())
        .and_then(|value| value.strip_prefix("Bearer "))
        .map(str::trim)
        .filter(|token| !token.is_empty())
        .map(str::to_owned)
}

/// WebSocket upgrade for local runners. Authentication uses the runner bearer
/// token from enrollment, not the owner session or CSRF header.
pub async fn runner_ws(
    ws: WebSocketUpgrade,
    State(state): State<AppState>,
    Extension(RequestId(request_id)): Extension<RequestId>,
    headers: HeaderMap,
) -> Response {
    let Some(token) = bearer_token(&headers) else {
        return ApiError::unauthorized("Runner bearer token is required.")
            .into_response(&request_id);
    };
    match find_runner_by_token(&state.pool, &token).await {
        Ok(Some((runner_id, _name))) => {
            ws.on_upgrade(move |socket| handle_runner_socket(state, runner_id, socket))
        }
        Ok(None) => {
            ApiError::unauthorized("Runner token is invalid or revoked.").into_response(&request_id)
        }
        Err(error) => error.into_response(&request_id),
    }
}

async fn handle_runner_socket(state: AppState, runner_id: String, socket: WebSocket) {
    let (mut sink, mut stream) = socket.split();
    let (out_tx, mut out_rx) = mpsc::unbounded_channel::<String>();
    CONNECTIONS.lock().await.insert(runner_id.clone(), out_tx);
    let now_text = now_iso();
    let _ = sqlx::query("UPDATE runner SET status = 'online', last_seen_at = ?1 WHERE id = ?2 AND revoked_at IS NULL")
        .bind(&now_text)
        .bind(&runner_id)
        .execute(&state.pool)
        .await;

    let mut ticker = tokio::time::interval(Duration::from_millis(250));
    let mut last_seen_write = std::time::Instant::now();
    loop {
        tokio::select! {
            outgoing = out_rx.recv() => {
                match outgoing {
                    Some(text) => {
                        if sink.send(Message::Text(text.into())).await.is_err() {
                            break;
                        }
                    }
                    None => break,
                }
            }
            incoming = stream.next() => {
                match incoming {
                    Some(Ok(Message::Text(text))) => {
                        handle_runner_message(&state, &runner_id, text.as_str()).await;
                    }
                    Some(Ok(Message::Close(_))) | None => break,
                    Some(Ok(_)) => {}
                    Some(Err(_)) => break,
                }
            }
            _ = ticker.tick() => {
                // Check revocation or server-side disconnect requests.
                if let Some(sender) = CONNECTIONS.lock().await.get(&runner_id)
                    && sender.is_closed()
                {
                    break;
                }
                let revoked: Option<String> = sqlx::query_scalar(
                    "SELECT COALESCE(revoked_at, '') FROM runner WHERE id = ?1",
                )
                .bind(&runner_id)
                .fetch_optional(&state.pool)
                .await
                .ok()
                .flatten();
                if revoked.as_deref() != Some("") {
                    let _ = sink.send(Message::Text(json!({"type": "revoked"}).to_string().into())).await;
                    break;
                }
                if last_seen_write.elapsed() >= Duration::from_secs(10) {
                    let now_text = now_iso();
                    let _ = sqlx::query("UPDATE runner SET last_seen_at = ?1, status = 'online' WHERE id = ?2 AND revoked_at IS NULL")
                        .bind(&now_text)
                        .bind(&runner_id)
                        .execute(&state.pool)
                        .await;
                    last_seen_write = std::time::Instant::now();
                }
                match dispatch_queued_commands(&state, &runner_id).await {
                    Ok(commands) => {
                        for command in commands {
                            if sink.send(Message::Text(command.into())).await.is_err() {
                                CONNECTIONS.lock().await.remove(&runner_id);
                                return;
                            }
                        }
                    }
                    Err(error) => tracing::error!(%error, %runner_id, "runner command dispatch failed"),
                }
            }
        }
    }
    CONNECTIONS.lock().await.remove(&runner_id);
    let now_text = now_iso();
    let _ = sqlx::query("UPDATE runner SET status = 'offline', last_seen_at = ?1 WHERE id = ?2 AND revoked_at IS NULL")
        .bind(&now_text)
        .bind(&runner_id)
        .execute(&state.pool)
        .await;
}

async fn dispatch_queued_commands(
    state: &AppState,
    runner_id: &str,
) -> Result<Vec<String>, ApiError> {
    let now_text = now_iso();
    let rows = sqlx::query(
        "SELECT id, tool_id, arguments_json, expires_at FROM runner_command WHERE runner_id = ?1 AND status = 'queued' ORDER BY created_at ASC LIMIT 5",
    )
    .bind(runner_id)
    .fetch_all(&state.pool)
    .await
    .map_err(|e| ApiError::internal(e, "read queued runner commands"))?;
    let mut out = Vec::new();
    for row in rows {
        let id: String = row.get("id");
        let expires_at: String = row.get("expires_at");
        if parse_time(&expires_at).is_none_or(|at| at <= now()) {
            let _ = sqlx::query("UPDATE runner_command SET status = 'expired', error = 'expired before delivery', completed_at = ?1 WHERE id = ?2 AND status = 'queued'")
                .bind(&now_text)
                .bind(&id)
                .execute(&state.pool)
                .await;
            continue;
        }
        let claimed = sqlx::query(
            "UPDATE runner_command SET status = 'sent' WHERE id = ?1 AND status = 'queued'",
        )
        .bind(&id)
        .execute(&state.pool)
        .await
        .map_err(|e| ApiError::internal(e, "mark runner command sent"))?;
        if claimed.rows_affected() != 1 {
            continue;
        }
        let args = crate::util::parse_json(&row.get::<String, _>("arguments_json"));
        out.push(
            json!({
                "type": "command",
                "command": {
                    "id": id,
                    "tool_id": row.get::<String, _>("tool_id"),
                    "arguments": args,
                    "expires_at": expires_at,
                }
            })
            .to_string(),
        );
    }
    Ok(out)
}

async fn handle_runner_message(state: &AppState, runner_id: &str, text: &str) {
    let Ok(message) = serde_json::from_str::<Value>(text) else {
        return;
    };
    let now_text = now_iso();
    let _ = sqlx::query(
        "UPDATE runner SET last_seen_at = ?, status = 'online' WHERE id = ? AND revoked_at IS NULL",
    )
    .bind(&now_text)
    .bind(runner_id)
    .execute(&state.pool)
    .await;
    match message.get("type").and_then(Value::as_str) {
        Some("result") => {
            let Some(command_id) = message.get("command_id").and_then(Value::as_str) else {
                return;
            };
            let ok = message.get("ok").and_then(Value::as_bool).unwrap_or(false);
            let result = message.get("result").cloned().unwrap_or(Value::Null);
            let error = message
                .get("error")
                .and_then(Value::as_str)
                .map(|value| truncate(value, 2000));
            let _ = sqlx::query(
                "UPDATE runner_command SET status = ?1, result_json = ?2, error = ?3, completed_at = ?4 WHERE id = ?5 AND runner_id = ?6 AND status IN ('sent','queued')",
            )
            .bind(if ok { "completed" } else { "failed" })
            .bind(to_json(&result))
            .bind(&error)
            .bind(&now_text)
            .bind(command_id)
            .bind(runner_id)
            .execute(&state.pool)
            .await;
        }
        Some("hello") => {
            let capabilities = message
                .get("capabilities")
                .cloned()
                .unwrap_or_else(|| json!([]));
            let version = message.get("version").and_then(Value::as_str);
            let _ = sqlx::query("UPDATE runner SET capabilities_json = ?1, version = COALESCE(?2, version) WHERE id = ?3")
                .bind(to_json(&capabilities))
                .bind(version)
                .bind(runner_id)
                .execute(&state.pool)
                .await;
        }
        _ => {}
    }
}

/// Choose a connected runner for a tool call.
pub async fn pick_connected_runner(
    pool: &SqlitePool,
    preferred: Option<&str>,
) -> Result<String, ApiError> {
    let connections = CONNECTIONS.lock().await;
    if let Some(id) = preferred {
        let exists: i64 =
            sqlx::query_scalar("SELECT COUNT(*) FROM runner WHERE id = ?1 AND revoked_at IS NULL")
                .bind(id)
                .fetch_one(pool)
                .await
                .map_err(|e| ApiError::internal(e, "check preferred runner"))?;
        if exists == 0 {
            return Err(ApiError::not_found("Runner not found."));
        }
        if connections.contains_key(id) {
            return Ok(id.to_owned());
        }
        return Err(ApiError::service_unavailable(
            "runner_offline",
            "The selected local runner is offline.",
        ));
    }
    let rows = sqlx::query_scalar::<_, String>(
        "SELECT id FROM runner WHERE revoked_at IS NULL ORDER BY enrolled_at ASC",
    )
    .fetch_all(pool)
    .await
    .map_err(|e| ApiError::internal(e, "list runners for dispatch"))?;
    for id in rows {
        if connections.contains_key(&id) {
            return Ok(id);
        }
    }
    Err(ApiError::service_unavailable(
        "no_runner_online",
        "No local runner is online. Start `agent-os-local-runner run` on a paired device.",
    ))
}

pub async fn enqueue_command(
    state: &AppState,
    runner_id: &str,
    run_id: &str,
    tool_id: &str,
    args: &Value,
    timeout_seconds: i64,
) -> Result<String, ApiError> {
    let id = new_id();
    let now_dt = now();
    let expires_at =
        crate::util::iso(now_dt + ChronoDuration::seconds(timeout_seconds.clamp(5, 120) + 15));
    sqlx::query(
        "INSERT INTO runner_command (id, runner_id, run_id, tool_id, arguments_json, status, expires_at, created_at) VALUES (?1, ?2, ?3, ?4, ?5, 'queued', ?6, ?7)",
    )
    .bind(&id)
    .bind(runner_id)
    .bind(run_id)
    .bind(tool_id)
    .bind(to_json(args))
    .bind(&expires_at)
    .bind(crate::util::iso(now_dt))
    .execute(&state.pool)
    .await
    .map_err(|e| ApiError::internal(e, "enqueue runner command"))?;
    Ok(id)
}

/// Wait for a runner command to complete. Polls SQLite so a reconnect or slow
/// runner does not hold locks.
pub async fn await_command(
    state: &AppState,
    command_id: &str,
    wait_seconds: u64,
) -> Result<Value, ApiError> {
    let deadline = tokio::time::Instant::now() + Duration::from_secs(wait_seconds);
    loop {
        let row =
            sqlx::query("SELECT status, result_json, error FROM runner_command WHERE id = ?1")
                .bind(command_id)
                .fetch_optional(&state.pool)
                .await
                .map_err(|e| ApiError::internal(e, "poll runner command"))?;
        let Some(row) = row else {
            return Err(ApiError::internal(
                "runner command disappeared",
                "await_command",
            ));
        };
        let status: String = row.get("status");
        match status.as_str() {
            "completed" => {
                let result = row
                    .get::<Option<String>, _>("result_json")
                    .map(|raw| crate::util::parse_json(&raw))
                    .unwrap_or(Value::Null);
                return Ok(result);
            }
            "failed" => {
                let message = row
                    .get::<Option<String>, _>("error")
                    .unwrap_or_else(|| "The local runner reported a failure.".to_owned());
                return Err(ApiError::service_unavailable(
                    "runner_command_failed",
                    message,
                ));
            }
            "expired" | "cancelled" => {
                return Err(ApiError::service_unavailable(
                    "runner_command_expired",
                    "The runner command expired or was cancelled before completion.",
                ));
            }
            _ => {}
        }
        if tokio::time::Instant::now() >= deadline {
            let _ = sqlx::query("UPDATE runner_command SET status = 'expired', error = 'timed out waiting for runner', completed_at = ?1 WHERE id = ?2 AND status IN ('queued','sent')")
                .bind(now_iso())
                .bind(command_id)
                .execute(&state.pool)
                .await;
            return Err(ApiError::service_unavailable(
                "runner_timeout",
                "Timed out waiting for the local runner to finish the command.",
            ));
        }
        tokio::time::sleep(Duration::from_millis(150)).await;
    }
}

#[allow(dead_code)]
pub fn constant_time_token_check(a: &str, b: &str) -> bool {
    constant_time_eq(a, b)
}

#[allow(dead_code)]
pub fn bad_request_status() -> StatusCode {
    StatusCode::BAD_REQUEST
}
