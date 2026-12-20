//! HTTP routes for the complete Agent OS API (Phases 0-8).

use std::collections::HashMap;
use std::time::Instant;

use agent_os_contracts::{
    API_VERSION, APP_NAME, ComponentHealth, DatabaseMeta, HealthResponse, MetaResponse,
    ReadinessChecks, ReadyResponse,
};
use axum::body::Bytes;
use axum::extract::{DefaultBodyLimit, Extension, Path, Query, State};
use axum::http::header::{CACHE_CONTROL, CONTENT_DISPOSITION, CONTENT_TYPE, HeaderValue};
use axum::http::{HeaderMap, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::routing::{delete, get, patch, post};
use axum::{Json, Router};
use chrono::SecondsFormat;
use serde_json::{Value, json};
use sqlx::Row;
use tower_http::services::{ServeDir, ServeFile};

use crate::agents::{self, AgentInput, AppearanceInput};
use crate::artifacts;
use crate::audit::{self, AuditEntry};
use crate::auth::{self, CurrentSession, LoginRequest, SetupRequest};
use crate::backup;
use crate::db;
use crate::error::ApiError;
use crate::jobs::{self, JobCreate, JobPatch};
use crate::mcp::{self, McpServerInput};
use crate::memory::{self, MemoryAccess, MemoryInput};
use crate::middleware::{RequestId, request_context};
use crate::notifications;
use crate::ops;
use crate::projects::{self, ProjectInput, ProjectUpdate};
use crate::providers::{self, ModelInput, ProviderInput, ProviderUpdate};
use crate::push;
use crate::rooms;
use crate::runners;
use crate::settings;
use crate::skills::{self, SkillCreate, SkillVersionInput};
use crate::state::AppState;
use crate::tasks;
use crate::tools;
use crate::util::{now_iso, parse_json};

const API_BODY_LIMIT_BYTES: usize = 10 * 1024 * 1024;

/// Build the full router. API and health routes are matched before static
/// assets. Unknown non-API paths receive the app shell for SPA navigation.
pub fn router(state: AppState) -> Router {
    let health = Router::new()
        .route("/live", get(live))
        .route("/ready", get(ready))
        .fallback(health_not_found)
        .method_not_allowed_fallback(health_method_not_allowed);

    let public_api = Router::new()
        .route("/v1/meta", get(meta))
        .route("/v1/auth/status", get(auth_status))
        .route("/v1/auth/setup", post(auth_setup))
        .route("/v1/auth/login", post(auth_login))
        .route("/v1/hooks/{job_id}", post(webhook_receive))
        .route("/v1/runners/enroll", post(runner_enroll))
        .route("/v1/runner/ws", get(runners::runner_ws));

    let protected_api = Router::new()
        .route("/v1/auth/logout", post(auth_logout))
        .route("/v1/dashboard", get(dashboard))
        .route("/v1/system", get(system_status))
        // Agents
        .route("/v1/agents", get(agents_list).post(agents_create))
        .route("/v1/agents/templates", get(agents_templates))
        .route("/v1/agents/network", get(agents_network))
        .route(
            "/v1/agents/{id}",
            get(agents_get).put(agents_update).delete(agents_delete),
        )
        .route(
            "/v1/agents/{id}/conversation",
            get(agents_conversation_get).delete(agents_conversation_clear),
        )
        .route(
            "/v1/agents/{id}/chats",
            get(agents_chats_list).post(agents_chats_create),
        )
        .route("/v1/agents/{id}/browser/live", get(agents_browser_live))
        .route("/v1/agents/{id}/browser/stream", get(agents_browser_stream))
        .route(
            "/v1/agents/{id}/browser/live/input",
            post(agents_browser_input),
        )
        .route(
            "/v1/agents/{id}/browser/handover/complete",
            post(agents_browser_handover_complete),
        )
        .route("/v1/chats/{id}", patch(chats_rename).delete(chats_delete))
        .route("/v1/agents/{id}/status", post(agents_set_status))
        .route("/v1/agents/{id}/appearance", patch(agents_appearance))
        .route("/v1/agents/{id}/clone", post(agents_clone))
        .route("/v1/agents/{id}/versions", get(agents_versions))
        .route(
            "/v1/agents/{id}/versions/{version_id}/restore",
            post(agents_restore_version),
        )
        // Providers and models
        .route("/v1/providers", get(providers_list).post(providers_create))
        .route(
            "/v1/providers/{id}",
            patch(providers_update).delete(providers_delete),
        )
        .route("/v1/providers/{id}/refresh", post(providers_refresh))
        .route("/v1/providers/{id}/models", post(models_add))
        .route(
            "/v1/providers/{id}/models/{model_id}",
            delete(models_delete),
        )
        // Tasks, runs, rooms
        .route("/v1/tasks", get(tasks_list).post(tasks_create))
        .route("/v1/tasks/{id}", get(tasks_get))
        .route("/v1/tasks/{id}/cancel", post(tasks_cancel))
        .route("/v1/tasks/{id}/retry", post(tasks_retry))
        .route("/v1/tasks/{id}/room", get(task_room).post(task_room_post))
        .route("/v1/runs/{id}", get(runs_inspect))
        // Approvals
        .route("/v1/approvals", get(approvals_list))
        .route("/v1/approvals/{id}", get(approvals_get))
        .route("/v1/approvals/{id}/approve", post(approvals_approve))
        .route("/v1/approvals/{id}/reject", post(approvals_reject))
        // Jobs, events
        .route("/v1/jobs", get(jobs_list).post(jobs_create))
        .route(
            "/v1/jobs/{id}",
            get(jobs_get).patch(jobs_update).delete(jobs_delete),
        )
        .route("/v1/jobs/{id}/run", post(jobs_run))
        .route("/v1/jobs/{id}/rotate-secret", post(jobs_rotate_secret))
        .route("/v1/jobs/{id}/runs", get(jobs_runs))
        .route("/v1/job-runs", get(all_job_runs))
        .route("/v1/events", get(events_list).post(events_ingest))
        // Memory
        .route("/v1/memory", get(memory_list).post(memory_create))
        .route("/v1/memory/search", get(memory_search))
        .route(
            "/v1/memory/{id}",
            patch(memory_update).delete(memory_forget),
        )
        .route("/v1/memory/{id}/verify", post(memory_verify))
        // Projects
        .route("/v1/projects", get(projects_list).post(projects_create))
        .route(
            "/v1/projects/{id}",
            get(projects_get).patch(projects_update),
        )
        .route("/v1/projects/{id}/agents", post(projects_link_agent))
        .route(
            "/v1/projects/{id}/agents/{agent_id}",
            delete(projects_unlink_agent),
        )
        // Skills
        .route("/v1/skills", get(skills_list).post(skills_create))
        .route("/v1/skills/{id}", get(skills_get))
        .route("/v1/skills/{id}/versions", post(skills_add_version))
        .route("/v1/skills/{id}/validate", post(skills_validate))
        .route("/v1/skills/{id}/revoke", post(skills_revoke))
        // Artifacts
        .route("/v1/artifacts", get(artifacts_list).post(artifacts_create))
        .route("/v1/artifacts/{id}/download", get(artifacts_download))
        // Tools
        .route("/v1/tools", get(tools_list))
        .route("/v1/tools/execute", post(tools_execute))
        .route("/v1/tools/{id}", patch(tools_update))
        // MCP servers
        .route(
            "/v1/mcp-servers",
            get(mcp_servers_list).post(mcp_servers_create),
        )
        .route("/v1/mcp-servers/{id}", delete(mcp_servers_delete))
        .route("/v1/mcp-servers/{id}/refresh", post(mcp_servers_refresh))
        // Notifications, push
        .route("/v1/notifications", get(notifications_list))
        .route("/v1/notifications/read-all", post(notifications_read_all))
        .route("/v1/notifications/test", post(notifications_test))
        .route("/v1/notifications/{id}/read", post(notifications_read))
        .route("/v1/push/key", get(push_key))
        .route("/v1/push/subscribe", post(push_subscribe))
        .route("/v1/push/unsubscribe", post(push_unsubscribe))
        .route("/v1/push/subscriptions", get(push_subscriptions))
        // Runners
        .route("/v1/runners", get(runners_list))
        .route("/v1/runners/pairing", post(runners_pair))
        .route("/v1/runners/{id}/revoke", post(runners_revoke))
        // Settings, audit, activity, search, suggestions, backups
        .route("/v1/settings", get(settings_get).patch(settings_update))
        .route("/v1/system/reset", post(system_reset))
        .route("/v1/audit", get(audit_list))
        .route("/v1/activity", get(activity_list))
        .route("/v1/search", get(search))
        .route("/v1/suggestions", get(suggestions_list))
        .route("/v1/suggestions/scan", post(suggestions_scan))
        .route("/v1/suggestions/{id}", patch(suggestions_update))
        .route("/v1/backups", get(backups_list).post(backups_create))
        .route("/v1/backups/verify", post(backups_verify))
        .route("/v1/backups/{filename}/download", get(backups_download))
        .route_layer(axum::middleware::from_fn_with_state(
            state.clone(),
            auth::require_owner,
        ));

    let api = public_api
        .merge(protected_api)
        .fallback(api_not_found)
        .method_not_allowed_fallback(api_method_not_allowed)
        .layer(DefaultBodyLimit::max(API_BODY_LIMIT_BYTES));

    let assets = ServeDir::new(state.config.web_dir.clone())
        .fallback(ServeFile::new(state.config.web_dir.join("index.html")));

    Router::new()
        .nest("/health", health)
        .nest("/api", api)
        .fallback_service(assets)
        .with_state(state.clone())
        .layer(axum::middleware::from_fn_with_state(state, request_context))
}

// ---------------------------------------------------------------------------
// Health and metadata
// ---------------------------------------------------------------------------

async fn live() -> Json<HealthResponse> {
    Json(HealthResponse {
        status: "ok".to_owned(),
        service: "agent-os".to_owned(),
        version: env!("CARGO_PKG_VERSION").to_owned(),
    })
}

async fn ready(
    State(state): State<AppState>,
    Extension(RequestId(request_id)): Extension<RequestId>,
) -> Response {
    let started = Instant::now();
    let probe = db::probe(&state.pool).await;
    let latency_ms = started.elapsed().as_millis() as u64;

    let schema_version = match &probe {
        Ok(()) => db::schema_version(&state.pool).await,
        Err(_) => Err(anyhow::anyhow!("probe failed")),
    };

    match (probe, schema_version) {
        (Ok(()), Ok(version)) => {
            let body = ReadyResponse {
                status: "ready".to_owned(),
                checks: ReadinessChecks {
                    database: ComponentHealth {
                        status: "ok".to_owned(),
                        latency_ms,
                        schema_version: Some(version),
                    },
                },
            };
            Json(body).into_response()
        }
        (probe, schema_version) => {
            if let Err(error) = &probe {
                tracing::error!(%error, request_id = %request_id, "readiness database probe failed");
            }
            if let Err(error) = &schema_version {
                tracing::error!(%error, request_id = %request_id, "readiness schema check failed");
            }
            let body = ReadyResponse {
                status: "not_ready".to_owned(),
                checks: ReadinessChecks {
                    database: ComponentHealth {
                        status: "unavailable".to_owned(),
                        latency_ms,
                        schema_version: None,
                    },
                },
            };
            (StatusCode::SERVICE_UNAVAILABLE, Json(body)).into_response()
        }
    }
}

async fn meta(
    State(state): State<AppState>,
    Extension(RequestId(request_id)): Extension<RequestId>,
) -> Response {
    match db::metadata(&state.pool).await {
        Ok(storage) => Json(MetaResponse {
            name: APP_NAME.to_owned(),
            version: env!("CARGO_PKG_VERSION").to_owned(),
            api_version: API_VERSION.to_owned(),
            environment: state.config.environment.as_str().to_owned(),
            phase: agent_os_contracts::PHASE,
            instance_id: storage.instance_id,
            started_at: state.started_at.to_rfc3339_opts(SecondsFormat::Secs, true),
            uptime_seconds: state.started.elapsed().as_secs(),
            database: DatabaseMeta {
                engine: "SQLite".to_owned(),
                connected: true,
                schema_version: storage.schema_version,
            },
        })
        .into_response(),
        Err(error) => {
            tracing::error!(%error, request_id = %request_id, "metadata request failed");
            ApiError::service_unavailable("storage_unavailable", "The storage layer is not ready.")
                .into_response(&request_id)
        }
    }
}

async fn api_not_found(Extension(RequestId(request_id)): Extension<RequestId>) -> Response {
    ApiError::not_found("No API route matches this path.").into_response(&request_id)
}

async fn api_method_not_allowed(
    Extension(RequestId(request_id)): Extension<RequestId>,
) -> Response {
    ApiError::method_not_allowed("This HTTP method is not allowed for this API route.")
        .into_response(&request_id)
}

async fn health_not_found(Extension(RequestId(request_id)): Extension<RequestId>) -> Response {
    ApiError::not_found("No health route matches this path.").into_response(&request_id)
}

async fn health_method_not_allowed(
    Extension(RequestId(request_id)): Extension<RequestId>,
) -> Response {
    ApiError::method_not_allowed("This HTTP method is not allowed for this health route.")
        .into_response(&request_id)
}

// ---------------------------------------------------------------------------
// Small helpers
// ---------------------------------------------------------------------------

fn finish(result: Result<Value, ApiError>, request_id: &str) -> Response {
    match result {
        Ok(value) => Json(value).into_response(),
        Err(error) => error.into_response(request_id),
    }
}

fn q_i64(query: &HashMap<String, String>, key: &str, default: i64) -> i64 {
    query
        .get(key)
        .and_then(|value| value.parse::<i64>().ok())
        .unwrap_or(default)
}
fn q_opt<'a>(query: &'a HashMap<String, String>, key: &str) -> Option<&'a str> {
    query
        .get(key)
        .map(String::as_str)
        .map(str::trim)
        .filter(|value| !value.is_empty())
}

fn binary_download(filename: &str, mime: &str, bytes: Vec<u8>) -> Response {
    let mut response = bytes.into_response();
    let headers = response.headers_mut();
    headers.insert(
        CONTENT_TYPE,
        HeaderValue::from_static("application/octet-stream"),
    );
    if let Ok(value) = HeaderValue::from_str(mime) {
        headers.insert(CONTENT_TYPE, value);
    }
    let safe_name: String = filename
        .chars()
        .filter(|ch| ch.is_ascii_alphanumeric() || matches!(ch, '-' | '_' | '.' | ' '))
        .collect();
    if let Ok(value) = HeaderValue::from_str(&format!("attachment; filename=\"{safe_name}\"")) {
        headers.insert(CONTENT_DISPOSITION, value);
    }
    headers.insert(CACHE_CONTROL, HeaderValue::from_static("no-store"));
    response
}

// ---------------------------------------------------------------------------
// Auth (public status/setup/login; protected logout)
// ---------------------------------------------------------------------------

async fn auth_status(
    State(state): State<AppState>,
    Extension(RequestId(request_id)): Extension<RequestId>,
    headers: HeaderMap,
) -> Response {
    match auth::status(State(state), headers).await {
        Ok(Json(value)) => Json(value).into_response(),
        Err(error) => error.into_response(&request_id),
    }
}

async fn auth_setup(
    State(state): State<AppState>,
    request_id: RequestId,
    headers: HeaderMap,
    Json(body): Json<SetupRequest>,
) -> Response {
    auth::setup(State(state), request_id, headers, Json(body)).await
}

async fn auth_login(
    State(state): State<AppState>,
    request_id: RequestId,
    headers: HeaderMap,
    Json(body): Json<LoginRequest>,
) -> Response {
    auth::login(State(state), request_id, headers, Json(body)).await
}

async fn auth_logout(
    State(state): State<AppState>,
    request_id: RequestId,
    session: CurrentSession,
) -> Response {
    auth::logout(State(state), request_id, session).await
}

// ---------------------------------------------------------------------------
// Dashboard and system
// ---------------------------------------------------------------------------

async fn dashboard(
    State(state): State<AppState>,
    Extension(RequestId(request_id)): Extension<RequestId>,
) -> Response {
    finish(ops::dashboard(&state).await, &request_id)
}

async fn system_status(
    State(state): State<AppState>,
    Extension(RequestId(request_id)): Extension<RequestId>,
) -> Response {
    finish(ops::system_status(&state).await, &request_id)
}

// ---------------------------------------------------------------------------
// Agents
// ---------------------------------------------------------------------------

async fn agents_list(
    State(state): State<AppState>,
    Extension(RequestId(request_id)): Extension<RequestId>,
) -> Response {
    match agents::list_agents(&state.pool).await {
        Ok(items) => Json(json!({"items": items})).into_response(),
        Err(error) => error.into_response(&request_id),
    }
}

async fn agents_templates(Extension(RequestId(request_id)): Extension<RequestId>) -> Response {
    let _ = request_id;
    Json(json!({"items": agents::builtin_templates()})).into_response()
}

async fn agents_get(
    State(state): State<AppState>,
    Extension(RequestId(request_id)): Extension<RequestId>,
    Path(id): Path<String>,
) -> Response {
    match async {
        let agent = agents::require_agent(&state.pool, &id).await?;
        let versions = agents::versions(&state.pool, &id).await?;
        let mut value =
            serde_json::to_value(agent).map_err(|e| ApiError::internal(e, "serialize agent"))?;
        value["versions"] = json!(versions);
        Ok::<Value, ApiError>(value)
    }
    .await
    {
        Ok(value) => Json(value).into_response(),
        Err(error) => error.into_response(&request_id),
    }
}

async fn agents_create(
    State(state): State<AppState>,
    Extension(RequestId(request_id)): Extension<RequestId>,
    Json(input): Json<AgentInput>,
) -> Response {
    match agents::create_agent(&state.pool, &input, false, "owner", None).await {
        Ok(agent) => (StatusCode::CREATED, Json(json!({"agent": agent}))).into_response(),
        Err(error) => error.into_response(&request_id),
    }
}

async fn agents_update(
    State(state): State<AppState>,
    Extension(RequestId(request_id)): Extension<RequestId>,
    Path(id): Path<String>,
    Json(body): Json<Value>,
) -> Response {
    match async {
        let input: AgentInput = serde_json::from_value(body.clone()).map_err(|error| {
            ApiError::bad_request(
                "invalid_agent",
                format!("Agent payload is invalid: {error}"),
            )
        })?;
        let note = body
            .get("change_note")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|value| !value.is_empty());
        let agent = agents::update_agent(&state.pool, &id, &input, note, "owner", None).await?;
        Ok::<Value, ApiError>(json!({"agent": agent}))
    }
    .await
    {
        Ok(value) => Json(value).into_response(),
        Err(error) => error.into_response(&request_id),
    }
}

async fn agents_set_status(
    State(state): State<AppState>,
    Extension(RequestId(request_id)): Extension<RequestId>,
    Path(id): Path<String>,
    Json(body): Json<Value>,
) -> Response {
    match async {
        let status = body.get("status").and_then(Value::as_str).unwrap_or("");
        let agent = agents::set_agent_status(&state.pool, &id, status, "owner", None).await?;
        Ok::<Value, ApiError>(json!({"agent": agent}))
    }
    .await
    {
        Ok(value) => Json(value).into_response(),
        Err(error) => error.into_response(&request_id),
    }
}

async fn agents_clone(
    State(state): State<AppState>,
    Extension(RequestId(request_id)): Extension<RequestId>,
    Path(id): Path<String>,
) -> Response {
    match agents::clone_agent(&state.pool, &id, "owner", None).await {
        Ok(agent) => (StatusCode::CREATED, Json(json!({"agent": agent}))).into_response(),
        Err(error) => error.into_response(&request_id),
    }
}

async fn agents_delete(
    State(state): State<AppState>,
    Extension(RequestId(request_id)): Extension<RequestId>,
    Path(id): Path<String>,
) -> Response {
    match agents::delete_agent(&state.pool, &id, "owner", None).await {
        Ok(()) => Json(json!({"ok": true})).into_response(),
        Err(error) => error.into_response(&request_id),
    }
}

async fn agents_conversation_get(
    State(state): State<AppState>,
    Extension(RequestId(request_id)): Extension<RequestId>,
    Path(id): Path<String>,
    Query(query): Query<HashMap<String, String>>,
) -> Response {
    let limit = q_i64(&query, "limit", 60);
    let result = match q_opt(&query, "chat_id") {
        Some(chat_id) => tasks::conversation_chat(&state.pool, &id, chat_id, limit).await,
        None => tasks::conversation_tasks(&state.pool, &id, limit).await,
    };
    match result {
        Ok(items) => Json(json!({"items": items})).into_response(),
        Err(error) => error.into_response(&request_id),
    }
}

async fn agents_chats_list(
    State(state): State<AppState>,
    Extension(RequestId(request_id)): Extension<RequestId>,
    Path(id): Path<String>,
) -> Response {
    match tasks::list_chats(&state.pool, &id).await {
        Ok(items) => Json(json!({"items": items})).into_response(),
        Err(error) => error.into_response(&request_id),
    }
}

async fn agents_chats_create(
    State(state): State<AppState>,
    Extension(RequestId(request_id)): Extension<RequestId>,
    Path(id): Path<String>,
    Json(body): Json<Value>,
) -> Response {
    let title = body.get("title").and_then(Value::as_str);
    match tasks::create_chat(&state.pool, &id, title).await {
        Ok(chat) => (StatusCode::CREATED, Json(json!({"chat": chat}))).into_response(),
        Err(error) => error.into_response(&request_id),
    }
}

async fn chats_rename(
    State(state): State<AppState>,
    Extension(RequestId(request_id)): Extension<RequestId>,
    Path(id): Path<String>,
    Json(body): Json<Value>,
) -> Response {
    let title = body.get("title").and_then(Value::as_str).unwrap_or("");
    match tasks::rename_chat(&state.pool, &id, title).await {
        Ok(chat) => Json(json!({"chat": chat})).into_response(),
        Err(error) => error.into_response(&request_id),
    }
}

async fn chats_delete(
    State(state): State<AppState>,
    Extension(RequestId(request_id)): Extension<RequestId>,
    Path(id): Path<String>,
) -> Response {
    match tasks::delete_chat(&state.pool, &id, "owner").await {
        Ok(value) => Json(value).into_response(),
        Err(error) => error.into_response(&request_id),
    }
}

async fn agents_browser_live(
    State(state): State<AppState>,
    Extension(RequestId(request_id)): Extension<RequestId>,
    Path(id): Path<String>,
) -> Response {
    match crate::browser::live_snapshot(&id).await {
        Ok(mut value) => {
            let awaiting = crate::browser::handover_waiting(&state.pool, &id).await;
            value["awaiting_user"] = json!(awaiting);
            if value.get("width").is_none() {
                value["width"] = json!(1280);
                value["height"] = json!(900);
            }
            Json(value).into_response()
        }
        Err(error) => error.into_response(&request_id),
    }
}

async fn agents_browser_stream(
    ws: axum::extract::ws::WebSocketUpgrade,
    State(state): State<AppState>,
    Path(id): Path<String>,
) -> Response {
    ws.on_upgrade(move |socket| crate::browser::browser_stream(state, id, socket))
}

async fn agents_browser_input(
    State(state): State<AppState>,
    Extension(RequestId(request_id)): Extension<RequestId>,
    Path(id): Path<String>,
    Json(body): Json<Value>,
) -> Response {
    let action = body.get("action").and_then(Value::as_str).unwrap_or("");
    if action == "move" {
        let (Some(x), Some(y)) = (
            body.get("x").and_then(Value::as_f64),
            body.get("y").and_then(Value::as_f64),
        ) else {
            return ApiError::bad_request(
                "missing_pointer_coordinates",
                "`x` and `y` must be numbers.",
            )
            .into_response(&request_id);
        };
        return match crate::browser::browser_pointer_move(&id, x, y).await {
            Ok(value) => Json(value).into_response(),
            Err(error) => error.into_response(&request_id),
        };
    }
    let result = match action {
        "click" => {
            let (Some(x), Some(y)) = (
                body.get("x").and_then(Value::as_f64),
                body.get("y").and_then(Value::as_f64),
            ) else {
                return ApiError::bad_request(
                    "missing_click_coordinates",
                    "`x` and `y` must be numbers.",
                )
                .into_response(&request_id);
            };
            crate::browser::browser_click(&id, None, None, Some(x), Some(y)).await
        }
        "type" => {
            let Some(text) = body.get("text").and_then(Value::as_str) else {
                return ApiError::bad_request("missing_text", "`text` is required.")
                    .into_response(&request_id);
            };
            let selector = body.get("selector").and_then(Value::as_str);
            let submit = body.get("submit").and_then(Value::as_bool).unwrap_or(false);
            let clear = body.get("clear").and_then(Value::as_bool).unwrap_or(false);
            crate::browser::browser_type(&id, text, selector, submit, clear).await
        }
        "press" => {
            let Some(key) = body.get("key").and_then(Value::as_str) else {
                return ApiError::bad_request("missing_key", "`key` is required.")
                    .into_response(&request_id);
            };
            crate::browser::browser_press(&id, key).await
        }
        "scroll" => {
            let direction = body.get("direction").and_then(Value::as_str);
            let delta_y = body.get("delta_y").and_then(Value::as_i64);
            crate::browser::browser_scroll(&id, direction, delta_y).await
        }
        "drag" => {
            let (Some(from_x), Some(from_y), Some(to_x), Some(to_y)) = (
                body.get("from_x").and_then(Value::as_f64),
                body.get("from_y").and_then(Value::as_f64),
                body.get("to_x").and_then(Value::as_f64),
                body.get("to_y").and_then(Value::as_f64),
            ) else {
                return ApiError::bad_request(
                    "missing_drag_coordinates",
                    "`from_x`, `from_y`, `to_x`, and `to_y` must be numbers.",
                )
                .into_response(&request_id);
            };
            crate::browser::browser_drag(&id, from_x, from_y, to_x, to_y).await
        }
        _ => {
            return ApiError::bad_request(
                "invalid_browser_input",
                "`action` must be move, click, type, press, scroll, or drag.",
            )
            .into_response(&request_id);
        }
    };
    match result {
        Ok(_) => match crate::browser::live_snapshot(&id).await {
            Ok(mut value) => {
                let awaiting = crate::browser::handover_waiting(&state.pool, &id).await;
                value["awaiting_user"] = json!(awaiting);
                Json(value).into_response()
            }
            Err(error) => error.into_response(&request_id),
        },
        Err(error) => error.into_response(&request_id),
    }
}

async fn agents_browser_handover_complete(
    State(state): State<AppState>,
    Extension(RequestId(request_id)): Extension<RequestId>,
    Path(id): Path<String>,
) -> Response {
    match crate::browser::complete_handover(&state, &id).await {
        Ok(value) => Json(value).into_response(),
        Err(error) => error.into_response(&request_id),
    }
}

async fn agents_network(
    State(state): State<AppState>,
    Extension(RequestId(request_id)): Extension<RequestId>,
) -> Response {
    match crate::tasks::delegation_network(&state.pool).await {
        Ok(value) => Json(value).into_response(),
        Err(error) => error.into_response(&request_id),
    }
}

async fn agents_conversation_clear(
    State(state): State<AppState>,
    Extension(RequestId(request_id)): Extension<RequestId>,
    Path(id): Path<String>,
) -> Response {
    match tasks::clear_conversation(&state, &id, "owner").await {
        Ok(value) => Json(value).into_response(),
        Err(error) => error.into_response(&request_id),
    }
}

async fn agents_appearance(
    State(state): State<AppState>,
    Extension(RequestId(request_id)): Extension<RequestId>,
    Path(id): Path<String>,
    Json(input): Json<AppearanceInput>,
) -> Response {
    match agents::update_agent_appearance(&state.pool, &id, &input, "owner", None).await {
        Ok(agent) => Json(json!({"agent": agent})).into_response(),
        Err(error) => error.into_response(&request_id),
    }
}

async fn agents_versions(
    State(state): State<AppState>,
    Extension(RequestId(request_id)): Extension<RequestId>,
    Path(id): Path<String>,
) -> Response {
    match async {
        agents::require_agent(&state.pool, &id).await?;
        agents::versions(&state.pool, &id).await
    }
    .await
    {
        Ok(items) => Json(json!({"items": items})).into_response(),
        Err(error) => error.into_response(&request_id),
    }
}

async fn agents_restore_version(
    State(state): State<AppState>,
    Extension(RequestId(request_id)): Extension<RequestId>,
    Path((id, version_id)): Path<(String, String)>,
) -> Response {
    match agents::restore_version(&state.pool, &id, &version_id, "owner", None).await {
        Ok(agent) => Json(json!({"agent": agent})).into_response(),
        Err(error) => error.into_response(&request_id),
    }
}

// ---------------------------------------------------------------------------
// Providers and models
// ---------------------------------------------------------------------------

async fn providers_list(
    State(state): State<AppState>,
    Extension(RequestId(request_id)): Extension<RequestId>,
) -> Response {
    match providers::list_providers(&state.pool).await {
        Ok(items) => Json(json!({"items": items, "kinds": providers::KINDS})).into_response(),
        Err(error) => error.into_response(&request_id),
    }
}

async fn providers_create(
    State(state): State<AppState>,
    Extension(RequestId(request_id)): Extension<RequestId>,
    Json(input): Json<ProviderInput>,
) -> Response {
    match providers::create_provider(&state, input, "owner").await {
        Ok(provider) => (StatusCode::CREATED, Json(json!({"provider": provider}))).into_response(),
        Err(error) => error.into_response(&request_id),
    }
}

async fn providers_update(
    State(state): State<AppState>,
    Extension(RequestId(request_id)): Extension<RequestId>,
    Path(id): Path<String>,
    Json(input): Json<ProviderUpdate>,
) -> Response {
    match providers::update_provider(&state, &id, input, "owner").await {
        Ok(provider) => Json(json!({"provider": provider})).into_response(),
        Err(error) => error.into_response(&request_id),
    }
}

async fn providers_delete(
    State(state): State<AppState>,
    Extension(RequestId(request_id)): Extension<RequestId>,
    Path(id): Path<String>,
) -> Response {
    match providers::delete_provider(&state.pool, &id, "owner").await {
        Ok(()) => Json(json!({"ok": true})).into_response(),
        Err(error) => error.into_response(&request_id),
    }
}

async fn providers_refresh(
    State(state): State<AppState>,
    Extension(RequestId(request_id)): Extension<RequestId>,
    Path(id): Path<String>,
) -> Response {
    match providers::refresh_provider(&state, &id).await {
        Ok(value) => Json(value).into_response(),
        Err(error) => error.into_response(&request_id),
    }
}

async fn models_add(
    State(state): State<AppState>,
    Extension(RequestId(request_id)): Extension<RequestId>,
    Path(id): Path<String>,
    Json(input): Json<ModelInput>,
) -> Response {
    match providers::add_manual_model(&state.pool, &id, input, "owner").await {
        Ok(model) => (StatusCode::CREATED, Json(json!({"model": model}))).into_response(),
        Err(error) => error.into_response(&request_id),
    }
}

async fn models_delete(
    State(state): State<AppState>,
    Extension(RequestId(request_id)): Extension<RequestId>,
    Path((id, model_id)): Path<(String, String)>,
) -> Response {
    match providers::delete_model(&state.pool, &id, &model_id, "owner").await {
        Ok(()) => Json(json!({"ok": true})).into_response(),
        Err(error) => error.into_response(&request_id),
    }
}

// ---------------------------------------------------------------------------
// Tasks, runs, rooms
// ---------------------------------------------------------------------------

async fn tasks_list(
    State(state): State<AppState>,
    Extension(RequestId(request_id)): Extension<RequestId>,
    Query(query): Query<HashMap<String, String>>,
) -> Response {
    match tasks::list_tasks(
        &state.pool,
        q_opt(&query, "status"),
        q_opt(&query, "project_id"),
        q_opt(&query, "agent_id"),
        q_i64(&query, "limit", 50),
    )
    .await
    {
        Ok(items) => Json(json!({"items": items})).into_response(),
        Err(error) => error.into_response(&request_id),
    }
}

async fn tasks_create(
    State(state): State<AppState>,
    Extension(RequestId(request_id)): Extension<RequestId>,
    Json(args): Json<Value>,
) -> Response {
    match tasks::create_owner_task(&state, &args, "owner").await {
        Ok(task) => {
            let task_id = task["id"].clone();
            let run_id = task["active_run_id"].clone();
            (
                StatusCode::CREATED,
                Json(json!({"task": task, "task_id": task_id, "run_id": run_id})),
            )
                .into_response()
        }
        Err(error) => error.into_response(&request_id),
    }
}

async fn tasks_get(
    State(state): State<AppState>,
    Extension(RequestId(request_id)): Extension<RequestId>,
    Path(id): Path<String>,
) -> Response {
    match tasks::task_detail(&state.pool, &id).await {
        Ok(Some(task)) => Json(task).into_response(),
        Ok(None) => ApiError::not_found("Task not found.").into_response(&request_id),
        Err(error) => error.into_response(&request_id),
    }
}

async fn tasks_cancel(
    State(state): State<AppState>,
    Extension(RequestId(request_id)): Extension<RequestId>,
    Path(id): Path<String>,
) -> Response {
    match tasks::cancel_task(&state.pool, &id, "owner").await {
        Ok(task) => Json(task).into_response(),
        Err(error) => error.into_response(&request_id),
    }
}

async fn tasks_retry(
    State(state): State<AppState>,
    Extension(RequestId(request_id)): Extension<RequestId>,
    Path(id): Path<String>,
) -> Response {
    match async {
        let task = tasks::task_detail(&state.pool, &id)
            .await?
            .ok_or_else(|| ApiError::not_found("Task not found."))?;
        tasks::retry_task(&state, &task, "owner").await
    }
    .await
    {
        Ok(task) => Json(task).into_response(),
        Err(error) => error.into_response(&request_id),
    }
}

async fn task_room(
    State(state): State<AppState>,
    Extension(RequestId(request_id)): Extension<RequestId>,
    Path(id): Path<String>,
) -> Response {
    match rooms::room_for_task(&state.pool, &id).await {
        Ok(value) => Json(value).into_response(),
        Err(error) => error.into_response(&request_id),
    }
}

async fn task_room_post(
    State(state): State<AppState>,
    Extension(RequestId(request_id)): Extension<RequestId>,
    Path(id): Path<String>,
    Json(body): Json<Value>,
) -> Response {
    match async {
        let content = body.get("content").and_then(Value::as_str).unwrap_or("");
        let display_name = settings::load_settings(&state.pool)
            .await
            .map(|settings| settings.profile.display_name)
            .unwrap_or_else(|_| "User".to_owned());
        let display_name = if display_name.trim().is_empty() {
            "User".to_owned()
        } else {
            display_name
        };
        rooms::post_message(
            &state.pool,
            &id,
            "owner",
            Some("owner"),
            &display_name,
            "message",
            content,
        )
        .await
    }
    .await
    {
        Ok(message) => Json(json!({"message": message})).into_response(),
        Err(error) => error.into_response(&request_id),
    }
}

async fn runs_inspect(
    State(state): State<AppState>,
    Extension(RequestId(request_id)): Extension<RequestId>,
    Path(id): Path<String>,
) -> Response {
    match ops::run_inspector(&state.pool, &id).await {
        Ok(Some(value)) => Json(value).into_response(),
        Ok(None) => ApiError::not_found("Run not found.").into_response(&request_id),
        Err(error) => error.into_response(&request_id),
    }
}

// ---------------------------------------------------------------------------
// Approvals
// ---------------------------------------------------------------------------

async fn approvals_list(
    State(state): State<AppState>,
    Extension(RequestId(request_id)): Extension<RequestId>,
    Query(query): Query<HashMap<String, String>>,
) -> Response {
    match async {
        let items = tools::list_approvals(
            &state.pool,
            q_opt(&query, "status"),
            q_i64(&query, "limit", 100),
        )
        .await?;
        let pending = tools::pending_approval_count(&state.pool).await?;
        Ok::<Value, ApiError>(json!({"items": items, "pending": pending}))
    }
    .await
    {
        Ok(value) => Json(value).into_response(),
        Err(error) => error.into_response(&request_id),
    }
}

async fn approvals_get(
    State(state): State<AppState>,
    Extension(RequestId(request_id)): Extension<RequestId>,
    Path(id): Path<String>,
) -> Response {
    match tools::get_approval(&state.pool, &id).await {
        Ok(Some(value)) => Json(value).into_response(),
        Ok(None) => ApiError::not_found("Approval not found.").into_response(&request_id),
        Err(error) => error.into_response(&request_id),
    }
}

async fn approvals_approve(
    State(state): State<AppState>,
    Extension(RequestId(request_id)): Extension<RequestId>,
    Path(id): Path<String>,
    Json(body): Json<Value>,
) -> Response {
    let note = body.get("note").and_then(Value::as_str);
    match tools::decide_approval(&state, &id, true, note, "owner").await {
        Ok(value) => Json(json!({"approval": value})).into_response(),
        Err(error) => error.into_response(&request_id),
    }
}

async fn approvals_reject(
    State(state): State<AppState>,
    Extension(RequestId(request_id)): Extension<RequestId>,
    Path(id): Path<String>,
    Json(body): Json<Value>,
) -> Response {
    let note = body.get("note").and_then(Value::as_str);
    match tools::decide_approval(&state, &id, false, note, "owner").await {
        Ok(value) => Json(json!({"approval": value})).into_response(),
        Err(error) => error.into_response(&request_id),
    }
}

// ---------------------------------------------------------------------------
// Jobs, events, public webhooks
// ---------------------------------------------------------------------------

async fn jobs_list(
    State(state): State<AppState>,
    Extension(RequestId(request_id)): Extension<RequestId>,
) -> Response {
    match jobs::list_jobs(&state).await {
        Ok(items) => Json(json!({"items": items})).into_response(),
        Err(error) => error.into_response(&request_id),
    }
}

async fn jobs_create(
    State(state): State<AppState>,
    Extension(RequestId(request_id)): Extension<RequestId>,
    Json(input): Json<JobCreate>,
) -> Response {
    match jobs::create_job(&state, input, "owner", "owner").await {
        Ok(job) => (
            StatusCode::CREATED,
            Json(json!({"job": job, "webhook_secret": job["webhook_secret"]})),
        )
            .into_response(),
        Err(error) => error.into_response(&request_id),
    }
}

async fn jobs_get(
    State(state): State<AppState>,
    Extension(RequestId(request_id)): Extension<RequestId>,
    Path(id): Path<String>,
) -> Response {
    match jobs::get_job(&state, &id, true).await {
        Ok(Some(job)) => Json(job).into_response(),
        Ok(None) => ApiError::not_found("Job not found.").into_response(&request_id),
        Err(error) => error.into_response(&request_id),
    }
}

async fn jobs_update(
    State(state): State<AppState>,
    Extension(RequestId(request_id)): Extension<RequestId>,
    Path(id): Path<String>,
    Json(patch): Json<JobPatch>,
) -> Response {
    match jobs::update_job(&state, &id, patch, "owner").await {
        Ok(job) => {
            Json(json!({"job": job, "webhook_secret": job["webhook_secret"]})).into_response()
        }
        Err(error) => error.into_response(&request_id),
    }
}

async fn jobs_delete(
    State(state): State<AppState>,
    Extension(RequestId(request_id)): Extension<RequestId>,
    Path(id): Path<String>,
) -> Response {
    match jobs::delete_job(&state.pool, &id, "owner").await {
        Ok(()) => Json(json!({"ok": true})).into_response(),
        Err(error) => error.into_response(&request_id),
    }
}

async fn jobs_run(
    State(state): State<AppState>,
    Extension(RequestId(request_id)): Extension<RequestId>,
    Path(id): Path<String>,
) -> Response {
    match jobs::run_job_now(&state, &id, "owner").await {
        Ok(run) => (StatusCode::ACCEPTED, Json(json!({"run": run}))).into_response(),
        Err(error) => error.into_response(&request_id),
    }
}

async fn jobs_rotate_secret(
    State(state): State<AppState>,
    Extension(RequestId(request_id)): Extension<RequestId>,
    Path(id): Path<String>,
) -> Response {
    match jobs::rotate_webhook_secret(&state, &id, "owner").await {
        Ok(job) => {
            Json(json!({"job": job, "webhook_secret": job["webhook_secret"]})).into_response()
        }
        Err(error) => error.into_response(&request_id),
    }
}

async fn jobs_runs(
    State(state): State<AppState>,
    Extension(RequestId(request_id)): Extension<RequestId>,
    Path(id): Path<String>,
    Query(query): Query<HashMap<String, String>>,
) -> Response {
    match jobs::list_job_runs(&state.pool, Some(&id), q_i64(&query, "limit", 30)).await {
        Ok(items) => Json(json!({"items": items})).into_response(),
        Err(error) => error.into_response(&request_id),
    }
}

async fn all_job_runs(
    State(state): State<AppState>,
    Extension(RequestId(request_id)): Extension<RequestId>,
    Query(query): Query<HashMap<String, String>>,
) -> Response {
    match jobs::list_job_runs(&state.pool, None, q_i64(&query, "limit", 30)).await {
        Ok(items) => Json(json!({"items": items})).into_response(),
        Err(error) => error.into_response(&request_id),
    }
}

async fn events_list(
    State(state): State<AppState>,
    Extension(RequestId(request_id)): Extension<RequestId>,
    Query(query): Query<HashMap<String, String>>,
) -> Response {
    match jobs::list_events(&state.pool, q_i64(&query, "limit", 50)).await {
        Ok(items) => Json(json!({"items": items})).into_response(),
        Err(error) => error.into_response(&request_id),
    }
}

async fn events_ingest(
    State(state): State<AppState>,
    Extension(RequestId(request_id)): Extension<RequestId>,
    Json(body): Json<Value>,
) -> Response {
    match async {
        let source = body
            .get("source")
            .and_then(Value::as_str)
            .unwrap_or("owner");
        let event_type = body.get("event_type").and_then(Value::as_str).unwrap_or("");
        let dedupe_key = body
            .get("dedupe_key")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|v| !v.is_empty());
        let payload = body.get("payload").cloned().unwrap_or_else(|| json!({}));
        let correlation_id = body.get("correlation_id").and_then(Value::as_str);
        jobs::ingest_event(
            &state,
            source,
            event_type,
            dedupe_key,
            &payload,
            correlation_id,
        )
        .await
    }
    .await
    {
        Ok(value) => Json(value).into_response(),
        Err(error) => error.into_response(&request_id),
    }
}

async fn webhook_receive(
    State(state): State<AppState>,
    Extension(RequestId(request_id)): Extension<RequestId>,
    Path(job_id): Path<String>,
    headers: HeaderMap,
    body: Bytes,
) -> Response {
    let signature = headers
        .get("x-agent-os-signature")
        .and_then(|value| value.to_str().ok());
    let event_id = headers
        .get("x-agent-os-event-id")
        .and_then(|value| value.to_str().ok());
    match jobs::handle_webhook(&state, &job_id, signature, event_id, &body).await {
        Ok(value) => Json(value).into_response(),
        Err(error) => error.into_response(&request_id),
    }
}

// ---------------------------------------------------------------------------
// Memory
// ---------------------------------------------------------------------------

async fn memory_list(
    State(state): State<AppState>,
    Extension(RequestId(request_id)): Extension<RequestId>,
    Query(query): Query<HashMap<String, String>>,
) -> Response {
    match async {
        let items = memory::list_memories(
            &state.pool,
            q_opt(&query, "scope_type"),
            q_opt(&query, "scope_id"),
            q_opt(&query, "status"),
            q_i64(&query, "limit", 100),
        )
        .await?;
        let stats = memory::memory_stats(&state.pool).await?;
        Ok::<Value, ApiError>(json!({"items": items, "stats": stats}))
    }
    .await
    {
        Ok(value) => Json(value).into_response(),
        Err(error) => error.into_response(&request_id),
    }
}

async fn memory_create(
    State(state): State<AppState>,
    Extension(RequestId(request_id)): Extension<RequestId>,
    Json(input): Json<MemoryInput>,
) -> Response {
    match memory::save_memory(
        &state.pool,
        &input,
        &MemoryAccess::owner(),
        "owner",
        "owner",
        None,
    )
    .await
    {
        Ok(memory) => (StatusCode::CREATED, Json(json!({"memory": memory}))).into_response(),
        Err(error) => error.into_response(&request_id),
    }
}

async fn memory_search(
    State(state): State<AppState>,
    Extension(RequestId(request_id)): Extension<RequestId>,
    Query(query): Query<HashMap<String, String>>,
) -> Response {
    match async {
        let search = query.get("q").map(String::as_str).unwrap_or("");
        let scope_type = q_opt(&query, "scope_type");
        let scope_id = q_opt(&query, "scope_id");
        let filter = scope_type.map(|scope| (scope, scope_id));
        let items = memory::search_memory(
            &state.pool,
            search,
            None,
            filter,
            q_i64(&query, "limit", 20),
        )
        .await?;
        Ok::<Value, ApiError>(json!({"items": items}))
    }
    .await
    {
        Ok(value) => Json(value).into_response(),
        Err(error) => error.into_response(&request_id),
    }
}

async fn memory_update(
    State(state): State<AppState>,
    Extension(RequestId(request_id)): Extension<RequestId>,
    Path(id): Path<String>,
    Json(body): Json<Value>,
) -> Response {
    let title = body.get("title").and_then(Value::as_str);
    let content = body.get("content").and_then(Value::as_str);
    match memory::update_memory(&state.pool, &id, title, content).await {
        Ok(memory) => Json(json!({"memory": memory})).into_response(),
        Err(error) => error.into_response(&request_id),
    }
}

async fn memory_forget(
    State(state): State<AppState>,
    Extension(RequestId(request_id)): Extension<RequestId>,
    Path(id): Path<String>,
) -> Response {
    match memory::forget_memory(&state.pool, &id, "owner").await {
        Ok(()) => Json(json!({"ok": true})).into_response(),
        Err(error) => error.into_response(&request_id),
    }
}

async fn memory_verify(
    State(state): State<AppState>,
    Extension(RequestId(request_id)): Extension<RequestId>,
    Path(id): Path<String>,
) -> Response {
    match memory::verify_memory(&state.pool, &id).await {
        Ok(memory) => Json(json!({"memory": memory})).into_response(),
        Err(error) => error.into_response(&request_id),
    }
}

// ---------------------------------------------------------------------------
// Projects
// ---------------------------------------------------------------------------

async fn projects_list(
    State(state): State<AppState>,
    Extension(RequestId(request_id)): Extension<RequestId>,
) -> Response {
    match projects::list_projects(&state.pool).await {
        Ok(items) => Json(json!({"items": items})).into_response(),
        Err(error) => error.into_response(&request_id),
    }
}

async fn projects_create(
    State(state): State<AppState>,
    Extension(RequestId(request_id)): Extension<RequestId>,
    Json(input): Json<ProjectInput>,
) -> Response {
    match projects::create_project(&state.pool, &input, "owner").await {
        Ok(project) => (StatusCode::CREATED, Json(json!({"project": project}))).into_response(),
        Err(error) => error.into_response(&request_id),
    }
}

async fn projects_get(
    State(state): State<AppState>,
    Extension(RequestId(request_id)): Extension<RequestId>,
    Path(id): Path<String>,
) -> Response {
    match projects::get_project(&state.pool, &id).await {
        Ok(Some(project)) => Json(project).into_response(),
        Ok(None) => ApiError::not_found("Project not found.").into_response(&request_id),
        Err(error) => error.into_response(&request_id),
    }
}

async fn projects_update(
    State(state): State<AppState>,
    Extension(RequestId(request_id)): Extension<RequestId>,
    Path(id): Path<String>,
    Json(input): Json<ProjectUpdate>,
) -> Response {
    match projects::update_project(&state.pool, &id, &input, "owner").await {
        Ok(project) => Json(json!({"project": project})).into_response(),
        Err(error) => error.into_response(&request_id),
    }
}

async fn projects_link_agent(
    State(state): State<AppState>,
    Extension(RequestId(request_id)): Extension<RequestId>,
    Path(id): Path<String>,
    Json(body): Json<Value>,
) -> Response {
    let agent_id = body.get("agent_id").and_then(Value::as_str).unwrap_or("");
    match projects::link_agent(&state.pool, &id, agent_id).await {
        Ok(project) => Json(json!({"project": project})).into_response(),
        Err(error) => error.into_response(&request_id),
    }
}

async fn projects_unlink_agent(
    State(state): State<AppState>,
    Extension(RequestId(request_id)): Extension<RequestId>,
    Path((id, agent_id)): Path<(String, String)>,
) -> Response {
    match projects::unlink_agent(&state.pool, &id, &agent_id).await {
        Ok(project) => Json(json!({"project": project})).into_response(),
        Err(error) => error.into_response(&request_id),
    }
}

// ---------------------------------------------------------------------------
// Skills
// ---------------------------------------------------------------------------

async fn skills_list(
    State(state): State<AppState>,
    Extension(RequestId(request_id)): Extension<RequestId>,
) -> Response {
    match skills::list_skills(&state.pool).await {
        Ok(items) => Json(json!({"items": items})).into_response(),
        Err(error) => error.into_response(&request_id),
    }
}

async fn skills_create(
    State(state): State<AppState>,
    Extension(RequestId(request_id)): Extension<RequestId>,
    Json(input): Json<SkillCreate>,
) -> Response {
    match skills::create_skill(&state.pool, &input, "owner").await {
        Ok(skill) => (StatusCode::CREATED, Json(json!({"skill": skill}))).into_response(),
        Err(error) => error.into_response(&request_id),
    }
}

async fn skills_get(
    State(state): State<AppState>,
    Extension(RequestId(request_id)): Extension<RequestId>,
    Path(id): Path<String>,
) -> Response {
    match skills::get_skill(&state.pool, &id).await {
        Ok(Some(skill)) => Json(skill).into_response(),
        Ok(None) => ApiError::not_found("Skill not found.").into_response(&request_id),
        Err(error) => error.into_response(&request_id),
    }
}

async fn skills_add_version(
    State(state): State<AppState>,
    Extension(RequestId(request_id)): Extension<RequestId>,
    Path(id): Path<String>,
    Json(input): Json<SkillVersionInput>,
) -> Response {
    match skills::add_version(&state.pool, &id, &input, "owner").await {
        Ok(skill) => (StatusCode::CREATED, Json(json!({"skill": skill}))).into_response(),
        Err(error) => error.into_response(&request_id),
    }
}

async fn skills_validate(
    State(state): State<AppState>,
    Extension(RequestId(request_id)): Extension<RequestId>,
    Path(id): Path<String>,
    Json(body): Json<Value>,
) -> Response {
    let version_id = body.get("version_id").and_then(Value::as_str);
    match skills::validate_skill(&state.pool, &id, version_id, "owner").await {
        Ok(value) => Json(value).into_response(),
        Err(error) => error.into_response(&request_id),
    }
}

async fn skills_revoke(
    State(state): State<AppState>,
    Extension(RequestId(request_id)): Extension<RequestId>,
    Path(id): Path<String>,
) -> Response {
    match skills::revoke_skill(&state.pool, &id, "owner").await {
        Ok(skill) => Json(json!({"skill": skill})).into_response(),
        Err(error) => error.into_response(&request_id),
    }
}

// ---------------------------------------------------------------------------
// Artifacts
// ---------------------------------------------------------------------------

async fn artifacts_list(
    State(state): State<AppState>,
    Extension(RequestId(request_id)): Extension<RequestId>,
    Query(query): Query<HashMap<String, String>>,
) -> Response {
    match artifacts::list_artifacts(
        &state.pool,
        q_opt(&query, "project_id"),
        q_i64(&query, "limit", 100),
    )
    .await
    {
        Ok(items) => Json(json!({"items": items})).into_response(),
        Err(error) => error.into_response(&request_id),
    }
}

async fn artifacts_create(
    State(state): State<AppState>,
    Extension(RequestId(request_id)): Extension<RequestId>,
    Json(body): Json<Value>,
) -> Response {
    match async {
        let name = body.get("name").and_then(Value::as_str).unwrap_or("");
        let content = body.get("content").and_then(Value::as_str).unwrap_or("");
        if content.is_empty() {
            return Err(ApiError::bad_request(
                "invalid_artifact",
                "Artifact content is required.",
            ));
        }
        let mime = body
            .get("mime_type")
            .and_then(Value::as_str)
            .unwrap_or("text/plain");
        let project_id = body
            .get("project_id")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|v| !v.is_empty());
        artifacts::store_text(&state, name, content, mime, project_id, None, "owner").await
    }
    .await
    {
        Ok(artifact) => (StatusCode::CREATED, Json(json!({"artifact": artifact}))).into_response(),
        Err(error) => error.into_response(&request_id),
    }
}

async fn artifacts_download(
    State(state): State<AppState>,
    Extension(RequestId(request_id)): Extension<RequestId>,
    Path(id): Path<String>,
) -> Response {
    match artifacts::read_bytes(&state, &id).await {
        Ok((artifact, bytes)) => binary_download(&artifact.name, &artifact.mime_type, bytes),
        Err(error) => error.into_response(&request_id),
    }
}

// ---------------------------------------------------------------------------
// Tools
// ---------------------------------------------------------------------------

async fn tools_list(
    State(state): State<AppState>,
    Extension(RequestId(request_id)): Extension<RequestId>,
) -> Response {
    match tools::list_tools(&state.pool).await {
        Ok(items) => Json(json!({"items": items})).into_response(),
        Err(error) => error.into_response(&request_id),
    }
}

async fn tools_execute(
    State(state): State<AppState>,
    Extension(RequestId(request_id)): Extension<RequestId>,
    Json(body): Json<Value>,
) -> Response {
    let tool_id = body
        .get("tool_id")
        .and_then(Value::as_str)
        .map(str::trim)
        .unwrap_or("");
    if tool_id.is_empty() {
        return ApiError::bad_request("invalid_tool_id", "Body must include `tool_id`.")
            .into_response(&request_id);
    }
    let args = body.get("arguments").cloned().unwrap_or_else(|| json!({}));
    if !args.is_object() {
        return ApiError::bad_request(
            "invalid_tool_arguments",
            "`arguments` must be a JSON object.",
        )
        .into_response(&request_id);
    }
    let field = |key: &str| {
        body.get(key)
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|value| !value.is_empty())
            .map(str::to_owned)
    };
    let resume = match (field("run_id"), field("task_id"), field("call_id")) {
        (Some(run_id), Some(task_id), Some(call_id)) => Some((run_id, task_id, call_id)),
        _ => None,
    };
    match tools::execute_owner_tool(&state, tool_id, &args, resume).await {
        Ok(result) => Json(result).into_response(),
        Err(error) => error.into_response(&request_id),
    }
}

async fn tools_update(
    State(state): State<AppState>,
    Extension(RequestId(request_id)): Extension<RequestId>,
    Path(id): Path<String>,
    Json(body): Json<Value>,
) -> Response {
    let Some(enabled) = body.get("enabled").and_then(Value::as_bool) else {
        return ApiError::bad_request(
            "invalid_tool_update",
            "Body must include `enabled` as a boolean.",
        )
        .into_response(&request_id);
    };
    match tools::set_tool_enabled(&state.pool, &id, enabled, "owner").await {
        Ok(tool) => Json(json!({"tool": tool})).into_response(),
        Err(error) => error.into_response(&request_id),
    }
}

// ---------------------------------------------------------------------------
// MCP servers
// ---------------------------------------------------------------------------

async fn mcp_servers_list(
    State(state): State<AppState>,
    Extension(RequestId(request_id)): Extension<RequestId>,
) -> Response {
    match mcp::list_servers(&state.pool).await {
        Ok(items) => Json(json!({"items": items})).into_response(),
        Err(error) => error.into_response(&request_id),
    }
}

async fn mcp_servers_create(
    State(state): State<AppState>,
    Extension(RequestId(request_id)): Extension<RequestId>,
    Json(input): Json<McpServerInput>,
) -> Response {
    match mcp::create_server(&state, input, "owner").await {
        Ok(server) => (StatusCode::CREATED, Json(json!({"server": server}))).into_response(),
        Err(error) => error.into_response(&request_id),
    }
}

async fn mcp_servers_refresh(
    State(state): State<AppState>,
    Extension(RequestId(request_id)): Extension<RequestId>,
    Path(id): Path<String>,
) -> Response {
    match mcp::refresh_server(&state, &id, "owner").await {
        Ok(server) => Json(json!({"server": server})).into_response(),
        Err(error) => error.into_response(&request_id),
    }
}

async fn mcp_servers_delete(
    State(state): State<AppState>,
    Extension(RequestId(request_id)): Extension<RequestId>,
    Path(id): Path<String>,
) -> Response {
    match mcp::delete_server(&state.pool, &id, "owner").await {
        Ok(()) => Json(json!({"ok": true})).into_response(),
        Err(error) => error.into_response(&request_id),
    }
}

// ---------------------------------------------------------------------------
// Notifications and push
// ---------------------------------------------------------------------------

async fn notifications_list(
    State(state): State<AppState>,
    Extension(RequestId(request_id)): Extension<RequestId>,
    Query(query): Query<HashMap<String, String>>,
) -> Response {
    let unread_only = query
        .get("unread")
        .is_some_and(|value| value == "1" || value == "true");
    match notifications::list_notifications(&state.pool, unread_only, q_i64(&query, "limit", 100))
        .await
    {
        Ok(value) => Json(value).into_response(),
        Err(error) => error.into_response(&request_id),
    }
}

async fn notifications_read(
    State(state): State<AppState>,
    Extension(RequestId(request_id)): Extension<RequestId>,
    Path(id): Path<String>,
) -> Response {
    match notifications::mark_read(&state.pool, &id).await {
        Ok(value) => Json(value).into_response(),
        Err(error) => error.into_response(&request_id),
    }
}

async fn notifications_read_all(
    State(state): State<AppState>,
    Extension(RequestId(request_id)): Extension<RequestId>,
) -> Response {
    match notifications::mark_all_read(&state.pool).await {
        Ok(value) => Json(value).into_response(),
        Err(error) => error.into_response(&request_id),
    }
}

async fn notifications_test(
    State(state): State<AppState>,
    Extension(RequestId(request_id)): Extension<RequestId>,
) -> Response {
    match notifications::create_notification(
        &state,
        "test",
        "critical",
        "Agent OS test notification",
        "Web Push and the inbox are configured for this owner.",
        Some("/notifications"),
        Some(&format!("test:{}", now_iso())),
    )
    .await
    {
        Ok(id) => Json(json!({"ok": true, "notification_id": id})).into_response(),
        Err(error) => error.into_response(&request_id),
    }
}

async fn push_key(
    State(state): State<AppState>,
    Extension(RequestId(request_id)): Extension<RequestId>,
) -> Response {
    finish(push::vapid_public_key(&state).await, &request_id)
}

async fn push_subscribe(
    State(state): State<AppState>,
    Extension(RequestId(request_id)): Extension<RequestId>,
    Json(input): Json<push::SubscriptionInput>,
) -> Response {
    finish(push::subscribe(&state, input).await, &request_id)
}

async fn push_unsubscribe(
    State(state): State<AppState>,
    Extension(RequestId(request_id)): Extension<RequestId>,
    Json(body): Json<Value>,
) -> Response {
    let endpoint = body.get("endpoint").and_then(Value::as_str).unwrap_or("");
    finish(push::unsubscribe(&state, endpoint).await, &request_id)
}

async fn push_subscriptions(
    State(state): State<AppState>,
    Extension(RequestId(request_id)): Extension<RequestId>,
) -> Response {
    match push::list_subscriptions(&state.pool).await {
        Ok(items) => Json(json!({"items": items})).into_response(),
        Err(error) => error.into_response(&request_id),
    }
}

// ---------------------------------------------------------------------------
// Runners
// ---------------------------------------------------------------------------

async fn runners_pair(
    State(state): State<AppState>,
    Extension(RequestId(request_id)): Extension<RequestId>,
) -> Response {
    finish(
        runners::create_pairing(&state.pool, "owner").await,
        &request_id,
    )
}

async fn runners_list(
    State(state): State<AppState>,
    Extension(RequestId(request_id)): Extension<RequestId>,
) -> Response {
    match runners::list_runners(&state.pool).await {
        Ok(items) => Json(json!({"items": items})).into_response(),
        Err(error) => error.into_response(&request_id),
    }
}

async fn runners_revoke(
    State(state): State<AppState>,
    Extension(RequestId(request_id)): Extension<RequestId>,
    Path(id): Path<String>,
) -> Response {
    match runners::revoke_runner(&state.pool, &id, "owner").await {
        Ok(runner) => Json(json!({"runner": runner})).into_response(),
        Err(error) => error.into_response(&request_id),
    }
}

async fn runner_enroll(
    State(state): State<AppState>,
    Extension(RequestId(request_id)): Extension<RequestId>,
    Json(input): Json<runners::EnrollInput>,
) -> Response {
    match runners::enroll(&state, input).await {
        Ok(value) => (StatusCode::CREATED, Json(value)).into_response(),
        Err(error) => error.into_response(&request_id),
    }
}

// ---------------------------------------------------------------------------
// Settings, audit, activity, search, suggestions, backups
// ---------------------------------------------------------------------------

async fn settings_get(
    State(state): State<AppState>,
    Extension(RequestId(request_id)): Extension<RequestId>,
) -> Response {
    match settings::load_settings_value(&state.pool).await {
        Ok(value) => Json(json!({"settings": value})).into_response(),
        Err(error) => error.into_response(&request_id),
    }
}

async fn system_reset(
    State(state): State<AppState>,
    Extension(RequestId(request_id)): Extension<RequestId>,
) -> Response {
    match crate::reset::reset_everything(&state, "owner").await {
        Ok(value) => Json(value).into_response(),
        Err(error) => error.into_response(&request_id),
    }
}

async fn settings_update(
    State(state): State<AppState>,
    Extension(RequestId(request_id)): Extension<RequestId>,
    Json(patch): Json<Value>,
) -> Response {
    match async {
        let updated = settings::update_settings(&state.pool, patch.clone()).await?;
        let keys: Vec<String> = patch
            .as_object()
            .map(|object| object.keys().cloned().collect())
            .unwrap_or_default();
        let _ = audit::record(
            &state.pool,
            AuditEntry {
                actor: "owner",
                action: "settings.updated",
                target: Some("owner_settings"),
                policy_decision: Some("ALLOW"),
                details: json!({"keys": keys}),
                correlation_id: None,
            },
        )
        .await;
        let _ = audit::activity(
            &state.pool,
            "owner",
            Some("owner"),
            "Owner",
            "settings.updated",
            "settings",
            Some("owner_settings"),
            "Updated owner settings",
        )
        .await;
        serde_json::to_value(updated).map_err(|e| ApiError::internal(e, "serialize settings"))
    }
    .await
    {
        Ok(value) => Json(json!({"settings": value})).into_response(),
        Err(error) => error.into_response(&request_id),
    }
}

async fn audit_list(
    State(state): State<AppState>,
    Extension(RequestId(request_id)): Extension<RequestId>,
    Query(query): Query<HashMap<String, String>>,
) -> Response {
    match async {
        let limit = q_i64(&query, "limit", 100).clamp(1, 200);
        let offset = q_i64(&query, "offset", 0).max(0);
        let rows = sqlx::query(
            "SELECT seq, id, actor, action, target, policy_decision, details_json, correlation_id, prev_hash, hash, created_at FROM audit_event ORDER BY seq DESC LIMIT ?1 OFFSET ?2",
        )
        .bind(limit)
        .bind(offset)
        .fetch_all(&state.pool)
        .await
        .map_err(|e| ApiError::internal(e, "list audit"))?;
        let total: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM audit_event")
            .fetch_one(&state.pool)
            .await
            .map_err(|e| ApiError::internal(e, "count audit"))?;
        let (chain_ok, checked) = audit::verify_audit_chain(&state.pool)
            .await
            .map_err(|e| ApiError::internal(e, "verify audit chain"))?;
        let items: Vec<Value> = rows
            .iter()
            .map(|row| {
                let value: String = row.get("details_json");
                json!({
                    "seq": row.get::<i64, _>("seq"),
                    "id": row.get::<String, _>("id"),
                    "actor": row.get::<String, _>("actor"),
                    "action": row.get::<String, _>("action"),
                    "target": row.get::<Option<String>, _>("target"),
                    "policy_decision": row.get::<Option<String>, _>("policy_decision"),
                    "details": parse_json(&value),
                    "correlation_id": row.get::<Option<String>, _>("correlation_id"),
                    "hash": row.get::<String, _>("hash"),
                    "created_at": row.get::<String, _>("created_at"),
                })
            })
            .collect();
        Ok::<Value, ApiError>(json!({
            "items": items, "total": total, "limit": limit, "offset": offset,
            "chain_ok": chain_ok, "chain_checked": checked,
        }))
    }
    .await
    {
        Ok(value) => Json(value).into_response(),
        Err(error) => error.into_response(&request_id),
    }
}

async fn activity_list(
    State(state): State<AppState>,
    Extension(RequestId(request_id)): Extension<RequestId>,
    Query(query): Query<HashMap<String, String>>,
) -> Response {
    finish(
        ops::list_activity(
            &state.pool,
            q_i64(&query, "limit", 50),
            q_i64(&query, "offset", 0),
        )
        .await,
        &request_id,
    )
}

async fn search(
    State(state): State<AppState>,
    Extension(RequestId(request_id)): Extension<RequestId>,
    Query(query): Query<HashMap<String, String>>,
) -> Response {
    let text = query.get("q").map(String::as_str).unwrap_or("");
    finish(
        ops::search_all(&state.pool, text, q_i64(&query, "limit", 5)).await,
        &request_id,
    )
}

async fn suggestions_list(
    State(state): State<AppState>,
    Extension(RequestId(request_id)): Extension<RequestId>,
    Query(query): Query<HashMap<String, String>>,
) -> Response {
    match ops::list_suggestions(
        &state.pool,
        q_opt(&query, "status"),
        q_i64(&query, "limit", 50),
    )
    .await
    {
        Ok(items) => Json(json!({"items": items})).into_response(),
        Err(error) => error.into_response(&request_id),
    }
}

async fn suggestions_scan(
    State(state): State<AppState>,
    Extension(RequestId(request_id)): Extension<RequestId>,
) -> Response {
    match ops::scan_suggestions(&state).await {
        Ok(created) => Json(json!({"created": created})).into_response(),
        Err(error) => error.into_response(&request_id),
    }
}

async fn suggestions_update(
    State(state): State<AppState>,
    Extension(RequestId(request_id)): Extension<RequestId>,
    Path(id): Path<String>,
    Json(body): Json<Value>,
) -> Response {
    let status = body.get("status").and_then(Value::as_str).unwrap_or("");
    match ops::update_suggestion(&state.pool, &id, status).await {
        Ok(value) => Json(json!({"suggestion": value})).into_response(),
        Err(error) => error.into_response(&request_id),
    }
}

async fn backups_list(
    State(state): State<AppState>,
    Extension(RequestId(request_id)): Extension<RequestId>,
) -> Response {
    match backup::list_backups(&state).await {
        Ok(items) => Json(json!({"items": items})).into_response(),
        Err(error) => error.into_response(&request_id),
    }
}

async fn backups_create(
    State(state): State<AppState>,
    Extension(RequestId(request_id)): Extension<RequestId>,
) -> Response {
    match backup::create_backup(&state, "owner").await {
        Ok(value) => (StatusCode::CREATED, Json(value)).into_response(),
        Err(error) => error.into_response(&request_id),
    }
}

async fn backups_verify(
    State(state): State<AppState>,
    Extension(RequestId(request_id)): Extension<RequestId>,
    Json(body): Json<Value>,
) -> Response {
    let filename = body.get("filename").and_then(Value::as_str).unwrap_or("");
    finish(
        backup::verify_backup_file(&state, filename).await,
        &request_id,
    )
}

async fn backups_download(
    State(state): State<AppState>,
    Extension(RequestId(request_id)): Extension<RequestId>,
    Path(filename): Path<String>,
) -> Response {
    if !backup::safe_backup_filename(&filename) {
        return ApiError::bad_request("invalid_backup", "Backup filename is not valid.")
            .into_response(&request_id);
    }
    match tokio::fs::read(backup::backups_dir(&state).join(&filename)).await {
        Ok(bytes) => binary_download(&filename, "application/gzip", bytes),
        Err(_) => ApiError::not_found("Backup file not found.").into_response(&request_id),
    }
}
