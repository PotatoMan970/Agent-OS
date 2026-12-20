//! Minimal MCP client over streamable HTTP.
//!
//! Owner-added MCP servers are called with JSON-RPC 2.0. Each request opens a
//! short session (initialize, initialized, then the real call). Discovered
//! tools are registered in the normal tool gateway so policy and approvals
//! apply to every call.

use std::collections::HashSet;
use std::time::Duration;

use serde::Deserialize;
use serde_json::{Value, json};
use sqlx::{Row, SqlitePool};

use crate::audit::{self, AuditEntry};
use crate::error::ApiError;
use crate::state::AppState;
use crate::util::{new_id, now_iso, to_json, truncate};
use crate::vault;

const PROTOCOL_VERSION: &str = "2024-11-05";

#[derive(Debug, Deserialize)]
pub struct McpServerInput {
    pub name: String,
    pub url: String,
    #[serde(default, alias = "token")]
    pub auth_token: Option<String>,
}

#[derive(Debug, Clone)]
struct ServerRow {
    id: String,
    name: String,
    url: String,
    credential_ciphertext: Option<String>,
    status: String,
    last_error: Option<String>,
    tools_json: String,
    created_at: String,
    updated_at: String,
}

impl ServerRow {
    fn from_row(row: &sqlx::sqlite::SqliteRow) -> Self {
        Self {
            id: row.get("id"),
            name: row.get("name"),
            url: row.get("url"),
            credential_ciphertext: row.get("credential_ciphertext"),
            status: row.get("status"),
            last_error: row.get("last_error"),
            tools_json: row.get("tools_json"),
            created_at: row.get("created_at"),
            updated_at: row.get("updated_at"),
        }
    }

    fn view(&self) -> Value {
        json!({
            "id": self.id,
            "name": self.name,
            "url": self.url,
            "status": self.status,
            "last_error": self.last_error,
            "tools": crate::util::parse_json(&self.tools_json),
            "has_token": self.credential_ciphertext.as_deref().is_some_and(|v| !v.is_empty()),
            "created_at": self.created_at,
            "updated_at": self.updated_at,
        })
    }
}

fn normalize_url(raw: &str) -> Result<String, String> {
    let parsed =
        url::Url::parse(raw.trim()).map_err(|_| "Enter a valid MCP server URL.".to_owned())?;
    if !matches!(parsed.scheme(), "http" | "https") {
        return Err("MCP server URL must use http or https.".to_owned());
    }
    if !parsed.username().is_empty() || parsed.password().is_some() {
        return Err("MCP server URL must not contain credentials.".to_owned());
    }
    if parsed.host_str().is_none() {
        return Err("MCP server URL must include a host.".to_owned());
    }
    Ok(raw.trim().to_owned())
}

fn decrypt_token(state: &AppState, row: &ServerRow) -> Result<Option<String>, ApiError> {
    match row.credential_ciphertext.as_deref() {
        Some(ciphertext) if !ciphertext.is_empty() => {
            let token = vault::decrypt_text(&state.config.master_key, ciphertext)
                .map_err(|e| ApiError::internal(e, "decrypt MCP token"))?;
            Ok(Some(token))
        }
        _ => Ok(None),
    }
}

async fn get_server_row(pool: &SqlitePool, id: &str) -> Result<Option<ServerRow>, ApiError> {
    let row = sqlx::query("SELECT * FROM mcp_server WHERE id = ?1")
        .bind(id)
        .fetch_optional(pool)
        .await
        .map_err(|e| ApiError::internal(e, "get MCP server"))?;
    Ok(row.as_ref().map(ServerRow::from_row))
}

pub async fn list_servers(pool: &SqlitePool) -> Result<Vec<Value>, ApiError> {
    let rows = sqlx::query("SELECT * FROM mcp_server ORDER BY name ASC")
        .fetch_all(pool)
        .await
        .map_err(|e| ApiError::internal(e, "list MCP servers"))?;
    Ok(rows
        .iter()
        .map(|row| ServerRow::from_row(row).view())
        .collect())
}

struct Session {
    url: String,
    token: Option<String>,
    session_id: Option<String>,
}

/// Send one JSON-RPC message. Returns the parsed response body and the
/// `Mcp-Session-Id` header when the server sends one.
async fn post_message(
    state: &AppState,
    session: &mut Session,
    body: &Value,
    expect_response: bool,
) -> Result<Option<Value>, String> {
    let mut request = state
        .http
        .post(&session.url)
        .timeout(Duration::from_secs(30))
        .header("content-type", "application/json")
        .header("accept", "application/json, text/event-stream")
        .header("mcp-protocol-version", PROTOCOL_VERSION);
    if let Some(token) = &session.token {
        request = request.bearer_auth(token);
    }
    if let Some(session_id) = &session.session_id {
        request = request.header("mcp-session-id", session_id);
    }
    let response = request
        .json(body)
        .send()
        .await
        .map_err(|e| format!("Could not reach the MCP server: {e}"))?;
    let status = response.status();
    if let Some(value) = response.headers().get("mcp-session-id")
        && let Ok(text) = value.to_str()
        && !text.trim().is_empty()
    {
        session.session_id = Some(text.trim().to_owned());
    }
    let content_type = response
        .headers()
        .get("content-type")
        .and_then(|value| value.to_str().ok())
        .unwrap_or("")
        .to_ascii_lowercase();
    let text = response
        .text()
        .await
        .map_err(|e| format!("Could not read the MCP server response: {e}"))?;
    if !status.is_success() {
        return Err(format!(
            "MCP server returned HTTP {}: {}",
            status.as_u16(),
            truncate(text.trim(), 240)
        ));
    }
    if !expect_response {
        return Ok(None);
    }
    if content_type.contains("text/event-stream") {
        return parse_sse_response(&text);
    }
    if text.trim().is_empty() {
        return Ok(None);
    }
    let value: Value = serde_json::from_str(&text)
        .map_err(|_| "MCP server returned an invalid JSON response.".to_owned())?;
    Ok(Some(value))
}

fn parse_sse_response(text: &str) -> Result<Option<Value>, String> {
    for event in parse_sse_events(text) {
        if let Ok(value) = serde_json::from_str::<Value>(&event)
            && (value.get("result").is_some() || value.get("error").is_some())
        {
            return Ok(Some(value));
        }
    }
    Ok(None)
}

fn parse_sse_events(text: &str) -> Vec<String> {
    let mut events = Vec::new();
    let mut data_lines: Vec<String> = Vec::new();
    for line in text.lines().chain(std::iter::once("")) {
        if line.is_empty() {
            if !data_lines.is_empty() {
                events.push(data_lines.join("\n"));
                data_lines.clear();
            }
            continue;
        }
        if let Some(rest) = line.strip_prefix("data:") {
            data_lines.push(rest.strip_prefix(' ').unwrap_or(rest).to_owned());
        }
    }
    events
}

fn rpc_result(response: Option<Value>, method: &str) -> Result<Value, String> {
    let response =
        response.ok_or_else(|| format!("MCP server returned no response to {method}."))?;
    if let Some(error) = response.get("error") {
        let message = error
            .get("message")
            .and_then(Value::as_str)
            .unwrap_or("unknown MCP error");
        return Err(format!("MCP server error: {message}"));
    }
    Ok(response.get("result").cloned().unwrap_or(Value::Null))
}

async fn open_session(state: &AppState, row: &ServerRow) -> Result<(Session, Value), String> {
    let mut session = Session {
        url: row.url.clone(),
        token: decrypt_token(state, row).map_err(|e| e.to_string())?,
        session_id: None,
    };
    let init = json!({
        "jsonrpc": "2.0",
        "id": 1,
        "method": "initialize",
        "params": {
            "protocolVersion": PROTOCOL_VERSION,
            "capabilities": {},
            "clientInfo": {"name": "Agent OS", "version": env!("CARGO_PKG_VERSION")}
        }
    });
    let response = post_message(state, &mut session, &init, true).await?;
    let result = rpc_result(response, "initialize")?;
    let initialized = json!({
        "jsonrpc": "2.0",
        "method": "notifications/initialized"
    });
    let _ = post_message(state, &mut session, &initialized, false).await;
    Ok((session, result))
}

async fn fetch_tools(state: &AppState, row: &ServerRow) -> Result<Vec<Value>, String> {
    let (mut session, _) = open_session(state, row).await?;
    let request = json!({
        "jsonrpc": "2.0",
        "id": 2,
        "method": "tools/list",
        "params": {}
    });
    let response = post_message(state, &mut session, &request, true).await?;
    let result = rpc_result(response, "tools/list")?;
    let mut tools = Vec::new();
    if let Some(items) = result.get("tools").and_then(Value::as_array) {
        for item in items {
            let Some(name) = item.get("name").and_then(Value::as_str) else {
                continue;
            };
            if name.trim().is_empty() {
                continue;
            }
            let schema = item
                .get("inputSchema")
                .cloned()
                .unwrap_or_else(|| json!({"type": "object", "properties": {}}));
            tools.push(json!({
                "name": name,
                "description": item.get("description").and_then(Value::as_str).unwrap_or(""),
                "input_schema": schema,
            }));
        }
    }
    Ok(tools)
}

fn sanitize_tool_name(raw: &str) -> String {
    let cleaned: String = raw
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || c == '_' || c == '-' || c == '.' {
                c
            } else {
                '_'
            }
        })
        .collect();
    let trimmed = cleaned.trim_matches('.').to_owned();
    if trimmed.is_empty() {
        "tool".to_owned()
    } else {
        trimmed
    }
}

fn tool_spec_metadata(server_id: &str, tool_name: &str) -> Value {
    let axes: [f64; 8] = [1.0, 2.0, 2.0, 3.0, 1.0, 2.0, 2.0, 1.0];
    let mut map = serde_json::Map::new();
    for (axis, value) in crate::settings::AXES.iter().zip(axes) {
        map.insert((*axis).to_owned(), json!(value));
    }
    json!({
        "axes": map,
        "external_network": true,
        "writes_files": false,
        "executes_code": false,
        "mcp_server_id": server_id,
        "mcp_tool_name": tool_name,
    })
}

async fn register_server_tools(
    pool: &SqlitePool,
    row: &ServerRow,
    tools: &[Value],
) -> Result<(), ApiError> {
    let now = now_iso();
    let mut keep = HashSet::new();
    let mut seen = HashSet::new();
    for tool in tools {
        let raw_name = tool["name"].as_str().unwrap_or("tool");
        let mut id_name = sanitize_tool_name(raw_name);
        if !seen.insert(id_name.clone()) {
            let mut counter = 2;
            loop {
                let candidate = format!("{id_name}_{counter}");
                if seen.insert(candidate.clone()) {
                    id_name = candidate;
                    break;
                }
                counter += 1;
            }
        }
        let tool_id = format!("mcp.{}.{}", row.id, id_name);
        keep.insert(tool_id.clone());
        let raw_description = tool["description"].as_str().unwrap_or("").trim();
        let description = if raw_description.is_empty() {
            format!("Tool {raw_name} from MCP server {}.", row.name)
        } else {
            format!("{raw_description} (MCP server: {})", row.name)
        };
        let schema = tool
            .get("input_schema")
            .cloned()
            .unwrap_or_else(|| json!({"type": "object", "properties": {}}));
        let metadata = tool_spec_metadata(&row.id, raw_name);
        let permissions = json!([format!("run.tool.{tool_id}")]);
        sqlx::query(
            "INSERT INTO tool (id, name, description, adapter, schema_json, risk_class, risk_metadata_json, required_permissions_json, enabled, version, created_at, updated_at)
             VALUES (?1, ?1, ?2, 'mcp', ?3, 'high', ?4, ?5, 1, 1, ?6, ?6)
             ON CONFLICT(id) DO UPDATE SET
                description = excluded.description,
                schema_json = excluded.schema_json,
                risk_metadata_json = excluded.risk_metadata_json,
                updated_at = excluded.updated_at",
        )
        .bind(&tool_id)
        .bind(truncate(&description, 500))
        .bind(to_json(&schema))
        .bind(to_json(&metadata))
        .bind(to_json(&permissions))
        .bind(&now)
        .execute(pool)
        .await
        .map_err(|e| ApiError::internal(e, "register MCP tool"))?;
    }
    let prefix = format!("mcp.{}.", row.id);
    let existing: Vec<String> = sqlx::query_scalar("SELECT id FROM tool WHERE id LIKE ?1")
        .bind(format!("{prefix}%"))
        .fetch_all(pool)
        .await
        .map_err(|e| ApiError::internal(e, "list MCP tools"))?;
    for existing_id in existing {
        if !keep.contains(&existing_id) {
            sqlx::query("DELETE FROM tool WHERE id = ?1")
                .bind(&existing_id)
                .execute(pool)
                .await
                .map_err(|e| ApiError::internal(e, "remove stale MCP tool"))?;
        }
    }
    Ok(())
}

async fn sync_server(state: &AppState, id: &str) -> Result<Value, ApiError> {
    let row = get_server_row(&state.pool, id)
        .await?
        .ok_or_else(|| ApiError::not_found("MCP server not found."))?;
    let now = now_iso();
    match fetch_tools(state, &row).await {
        Ok(tools) => {
            register_server_tools(&state.pool, &row, &tools).await?;
            sqlx::query(
                "UPDATE mcp_server SET status = 'ready', last_error = NULL, tools_json = ?1, updated_at = ?2 WHERE id = ?3",
            )
            .bind(to_json(&json!(tools)))
            .bind(&now)
            .bind(id)
            .execute(&state.pool)
            .await
            .map_err(|e| ApiError::internal(e, "update MCP server tools"))?;
            let updated = get_server_row(&state.pool, id)
                .await?
                .ok_or_else(|| ApiError::not_found("MCP server not found."))?;
            Ok(updated.view())
        }
        Err(message) => {
            sqlx::query(
                "UPDATE mcp_server SET status = 'error', last_error = ?1, updated_at = ?2 WHERE id = ?3",
            )
            .bind(&message)
            .bind(&now)
            .bind(id)
            .execute(&state.pool)
            .await
            .map_err(|e| ApiError::internal(e, "record MCP server error"))?;
            Err(ApiError::bad_gateway("mcp_server_error", message))
        }
    }
}

pub async fn create_server(
    state: &AppState,
    input: McpServerInput,
    actor: &str,
) -> Result<Value, ApiError> {
    let name = input.name.trim();
    if name.is_empty() || name.chars().count() > 80 {
        return Err(ApiError::bad_request(
            "invalid_mcp_server",
            "MCP server name is required and must be 80 characters or fewer.",
        ));
    }
    let url = normalize_url(&input.url)
        .map_err(|message| ApiError::bad_request("invalid_mcp_server", message))?;
    let credential = match input
        .auth_token
        .as_deref()
        .map(str::trim)
        .filter(|value| !value.is_empty())
    {
        Some(token) => Some(
            vault::encrypt_text(&state.config.master_key, token)
                .map_err(|e| ApiError::internal(e, "encrypt MCP token"))?,
        ),
        None => None,
    };
    let id = new_id();
    let now = now_iso();
    sqlx::query(
        "INSERT INTO mcp_server (id, name, url, credential_ciphertext, status, last_error, tools_json, created_at, updated_at)
         VALUES (?1, ?2, ?3, ?4, 'unknown', NULL, '[]', ?5, ?5)",
    )
    .bind(&id)
    .bind(name)
    .bind(&url)
    .bind(&credential)
    .bind(&now)
    .execute(&state.pool)
    .await
    .map_err(|e| ApiError::internal(e, "insert MCP server"))?;

    let _ = audit::record(
        &state.pool,
        AuditEntry {
            actor,
            action: "mcp_server.created",
            target: Some(&id),
            policy_decision: Some("ALLOW"),
            details: json!({"name": name, "url": url, "has_token": credential.is_some()}),
            correlation_id: None,
        },
    )
    .await;
    let _ = audit::activity(
        &state.pool,
        "owner",
        Some(actor),
        "Owner",
        "mcp_server.created",
        "mcp_server",
        Some(&id),
        &format!("Added MCP server {name}"),
    )
    .await;

    match sync_server(state, &id).await {
        Ok(view) => Ok(view),
        Err(_) => {
            let row = get_server_row(&state.pool, &id).await?.ok_or_else(|| {
                ApiError::internal("MCP server missing after create", "create MCP server")
            })?;
            Ok(row.view())
        }
    }
}

pub async fn refresh_server(state: &AppState, id: &str, actor: &str) -> Result<Value, ApiError> {
    let view = sync_server(state, id).await?;
    let _ = audit::record(
        &state.pool,
        AuditEntry {
            actor,
            action: "mcp_server.refreshed",
            target: Some(id),
            policy_decision: Some("ALLOW"),
            details: json!({}),
            correlation_id: None,
        },
    )
    .await;
    Ok(view)
}

pub async fn delete_server(pool: &SqlitePool, id: &str, actor: &str) -> Result<(), ApiError> {
    let row = get_server_row(pool, id)
        .await?
        .ok_or_else(|| ApiError::not_found("MCP server not found."))?;
    sqlx::query("DELETE FROM tool WHERE id LIKE ?1")
        .bind(format!("mcp.{id}.%"))
        .execute(pool)
        .await
        .map_err(|e| ApiError::internal(e, "delete MCP tools"))?;
    sqlx::query("DELETE FROM mcp_server WHERE id = ?1")
        .bind(id)
        .execute(pool)
        .await
        .map_err(|e| ApiError::internal(e, "delete MCP server"))?;
    let _ = audit::record(
        pool,
        AuditEntry {
            actor,
            action: "mcp_server.deleted",
            target: Some(id),
            policy_decision: Some("ALLOW"),
            details: json!({"name": row.name}),
            correlation_id: None,
        },
    )
    .await;
    Ok(())
}

pub async fn call_tool(
    state: &AppState,
    server_id: &str,
    tool_name: &str,
    arguments: &Value,
) -> Result<Value, String> {
    let row = get_server_row(&state.pool, server_id)
        .await
        .map_err(|e| e.to_string())?
        .ok_or_else(|| "The MCP server for this tool no longer exists.".to_owned())?;
    let (mut session, _) = open_session(state, &row).await?;
    let request = json!({
        "jsonrpc": "2.0",
        "id": 3,
        "method": "tools/call",
        "params": {"name": tool_name, "arguments": arguments}
    });
    let response = post_message(state, &mut session, &request, true).await?;
    let result = rpc_result(response, "tools/call")?;
    let is_error = result
        .get("isError")
        .and_then(Value::as_bool)
        .unwrap_or(false);
    let content = result
        .get("content")
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default();
    let mut text_parts = Vec::new();
    for item in &content {
        match item.get("type").and_then(Value::as_str).unwrap_or("") {
            "text" => {
                if let Some(text) = item.get("text").and_then(Value::as_str) {
                    text_parts.push(text.to_owned());
                }
            }
            other => text_parts.push(format!("[{other} content omitted]")),
        }
    }
    let text = truncate(&text_parts.join("\n\n"), 16_000);
    let mut output = json!({
        "server": row.name,
        "tool": tool_name,
        "text": text,
        "is_error": is_error,
    });
    if let Some(structured) = result.get("structuredContent") {
        output["structured_content"] = structured.clone();
    }
    Ok(output)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sse_responses_are_parsed_across_multiple_events() {
        let body = "event: message\ndata: {\"jsonrpc\":\"2.0\",\"method\":\"notifications/progress\"}\n\ndata: {\"jsonrpc\":\"2.0\",\"id\":2,\"result\":{\"tools\":[]}}\n\n";
        let parsed = parse_sse_response(body).unwrap().unwrap();
        assert!(parsed.get("result").is_some());
        assert_eq!(parsed["id"], 2);
    }

    #[test]
    fn tool_names_are_sanitized() {
        assert_eq!(sanitize_tool_name("read/file things"), "read_file_things");
        assert_eq!(sanitize_tool_name(".."), "tool");
    }

    #[test]
    fn urls_must_be_http_without_credentials() {
        assert!(normalize_url("http://127.0.0.1:3001/mcp").is_ok());
        assert!(normalize_url("https://example.com/mcp").is_ok());
        assert!(normalize_url("ftp://example.com/mcp").is_err());
        assert!(normalize_url("https://user:pass@example.com/mcp").is_err());
    }
}
