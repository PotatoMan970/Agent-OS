//! Model provider registry, encrypted credentials, model catalogs, and
//! deterministic model routing.

use std::time::{Duration, Instant};

use serde::Deserialize;
use serde_json::{Value, json};
use sqlx::{Row, SqlitePool};
use url::Url;

use crate::audit::{self, AuditEntry};
use crate::error::ApiError;
use crate::state::AppState;
use crate::util::{new_id, now_iso, truncate};
use crate::vault;

pub const KINDS: &[&str] = &[
    "openai",
    "anthropic",
    "openrouter",
    "ollama",
    "llama_cpp",
    "openai_compatible",
];

#[derive(Debug, Clone)]
pub struct ProviderRow {
    pub id: String,
    pub name: String,
    pub kind: String,
    pub locality: String,
    pub base_url: String,
    pub builtin_key: Option<String>,
    pub credential_ciphertext: Option<String>,
    pub enabled: bool,
    pub status: String,
    pub last_test_at: Option<String>,
    pub last_latency_ms: Option<i64>,
    pub last_error: Option<String>,
    pub updated_at: String,
}

impl ProviderRow {
    pub fn from_row(row: &sqlx::sqlite::SqliteRow) -> Self {
        Self {
            id: row.get("id"),
            name: row.get("name"),
            kind: row.get("kind"),
            locality: row.get("locality"),
            base_url: row.get("base_url"),
            builtin_key: row.get("builtin_key"),
            credential_ciphertext: row.get("credential_ciphertext"),
            enabled: row.get::<i64, _>("enabled") != 0,
            status: row.get("status"),
            last_test_at: row.get("last_test_at"),
            last_latency_ms: row.get("last_latency_ms"),
            last_error: row.get("last_error"),
            updated_at: row.get("updated_at"),
        }
    }

    pub fn requires_key(&self) -> bool {
        self.locality != "local"
    }
}

#[derive(Debug, Clone)]
pub struct ModelRow {
    pub id: String,
    pub provider_id: String,
    pub model_name: String,
    pub display_name: Option<String>,
    pub context_window: Option<i64>,
    pub capabilities: Value,
    pub source: String,
}

impl ModelRow {
    pub fn from_row(row: &sqlx::sqlite::SqliteRow) -> Self {
        Self {
            id: row.get("id"),
            provider_id: row.get("provider_id"),
            model_name: row.get("model_name"),
            display_name: row.get("display_name"),
            context_window: row.get("context_window"),
            capabilities: crate::util::parse_json(&row.get::<String, _>("capabilities_json")),
            source: row.get("source"),
        }
    }

    pub fn view(&self) -> Value {
        json!({
            "id": self.id,
            "provider_id": self.provider_id,
            "model_name": self.model_name,
            "display_name": self.display_name,
            "context_window": self.context_window,
            "capabilities": self.capabilities,
            "source": self.source,
        })
    }
}

fn provider_view(row: &ProviderRow, models: &[ModelRow]) -> Value {
    json!({
        "id": row.id,
        "name": row.name,
        "kind": row.kind,
        "locality": row.locality,
        "base_url": row.base_url,
        "builtin_key": row.builtin_key,
        "enabled": row.enabled,
        "status": row.status,
        "has_credential": row.credential_ciphertext.as_deref().is_some_and(|v| !v.is_empty()),
        "last_test_at": row.last_test_at,
        "last_latency_ms": row.last_latency_ms,
        "last_error": row.last_error,
        "updated_at": row.updated_at,
        "models": models.iter().map(ModelRow::view).collect::<Vec<_>>(),
    })
}

pub async fn get_provider_row(
    pool: &SqlitePool,
    id: &str,
) -> Result<Option<ProviderRow>, ApiError> {
    let row = sqlx::query("SELECT * FROM provider WHERE id = ?1")
        .bind(id)
        .fetch_optional(pool)
        .await
        .map_err(|e| ApiError::internal(e, "get provider"))?;
    Ok(row.as_ref().map(ProviderRow::from_row))
}

pub async fn list_model_rows(
    pool: &SqlitePool,
    provider_id: &str,
) -> Result<Vec<ModelRow>, ApiError> {
    let rows = sqlx::query("SELECT * FROM model WHERE provider_id = ?1 ORDER BY model_name ASC")
        .bind(provider_id)
        .fetch_all(pool)
        .await
        .map_err(|e| ApiError::internal(e, "list models"))?;
    Ok(rows.iter().map(ModelRow::from_row).collect())
}

pub async fn load_provider_view(
    pool: &SqlitePool,
    provider: &ProviderRow,
) -> Result<Value, ApiError> {
    let models = list_model_rows(pool, &provider.id).await?;
    Ok(provider_view(provider, &models))
}

pub async fn list_providers(pool: &SqlitePool) -> Result<Vec<Value>, ApiError> {
    let rows = sqlx::query(
        "SELECT * FROM provider ORDER BY CASE locality WHEN 'local' THEN 0 ELSE 1 END, name ASC",
    )
    .fetch_all(pool)
    .await
    .map_err(|e| ApiError::internal(e, "list providers"))?;
    let providers: Vec<ProviderRow> = rows.iter().map(ProviderRow::from_row).collect();
    let mut views = Vec::with_capacity(providers.len());
    for provider in &providers {
        let models = list_model_rows(pool, &provider.id).await?;
        views.push(provider_view(provider, &models));
    }
    Ok(views)
}

pub fn normalize_base_url(raw: &str) -> Result<String, String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Err("Base URL is required.".to_owned());
    }
    let parsed = Url::parse(trimmed).map_err(|_| "Base URL is not a valid URL.".to_owned())?;
    if !matches!(parsed.scheme(), "http" | "https") {
        return Err("Base URL must start with http:// or https://.".to_owned());
    }
    if !parsed.username().is_empty() || parsed.password().is_some() {
        return Err("Base URL must not contain credentials.".to_owned());
    }
    if parsed.query().is_some() || parsed.fragment().is_some() {
        return Err("Base URL must not contain a query string or fragment.".to_owned());
    }
    if parsed.host_str().is_none() {
        return Err("Base URL must include a host.".to_owned());
    }
    Ok(parsed.as_str().trim_end_matches('/').to_owned())
}

pub fn default_locality(kind: &str) -> &'static str {
    match kind {
        "ollama" | "llama_cpp" => "local",
        _ => "cloud",
    }
}

#[derive(Debug, Deserialize)]
pub struct ProviderInput {
    pub name: String,
    pub kind: String,
    #[serde(default)]
    pub locality: Option<String>,
    pub base_url: String,
    #[serde(default)]
    pub api_key: Option<String>,
    #[serde(default)]
    pub enabled: Option<bool>,
}

pub async fn create_provider(
    state: &AppState,
    input: ProviderInput,
    actor: &str,
) -> Result<Value, ApiError> {
    let name = input.name.trim();
    if name.is_empty() || name.chars().count() > 80 {
        return Err(ApiError::bad_request(
            "invalid_provider",
            "Provider name is required and must be 80 characters or fewer.",
        ));
    }
    if !KINDS.contains(&input.kind.as_str()) {
        return Err(ApiError::bad_request(
            "invalid_provider",
            "Unsupported provider kind.",
        ));
    }
    let base_url = normalize_base_url(&input.base_url)
        .map_err(|message| ApiError::bad_request("invalid_provider", message))?;
    let locality = match input
        .locality
        .as_deref()
        .unwrap_or(default_locality(&input.kind))
    {
        "local" => "local",
        "cloud" => "cloud",
        _ => {
            return Err(ApiError::bad_request(
                "invalid_provider",
                "Locality must be local or cloud.",
            ));
        }
    };
    let credential = match input
        .api_key
        .as_deref()
        .map(str::trim)
        .filter(|v| !v.is_empty())
    {
        Some(key) => Some(
            vault::encrypt_text(&state.config.master_key, key)
                .map_err(|e| ApiError::internal(e, "encrypt provider key"))?,
        ),
        None => None,
    };
    let id = new_id();
    let now = now_iso();
    sqlx::query(
        "INSERT INTO provider (id, name, kind, locality, base_url, credential_ciphertext, enabled, status, created_at, updated_at)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, 'unconfigured', ?8, ?8)",
    )
    .bind(&id)
    .bind(name)
    .bind(&input.kind)
    .bind(locality)
    .bind(&base_url)
    .bind(&credential)
    .bind(if input.enabled.unwrap_or(true) { 1 } else { 0 })
    .bind(&now)
    .execute(&state.pool)
    .await
    .map_err(|e| ApiError::internal(e, "insert provider"))?;

    let _ = audit::record(
        &state.pool,
        AuditEntry {
            actor,
            action: "provider.created",
            target: Some(&id),
            policy_decision: Some("ALLOW"),
            details: json!({"name": name, "kind": input.kind, "locality": locality, "has_key": credential.is_some()}),
            correlation_id: None,
        },
    )
    .await;
    let _ = audit::activity(
        &state.pool,
        "owner",
        Some(actor),
        "Owner",
        "provider.created",
        "provider",
        Some(&id),
        &format!("Added model provider {name}"),
    )
    .await;

    let row = get_provider_row(&state.pool, &id)
        .await?
        .ok_or_else(|| ApiError::internal("provider missing after create", "create_provider"))?;
    load_provider_view(&state.pool, &row).await
}

#[derive(Debug, Deserialize)]
pub struct ProviderUpdate {
    #[serde(default)]
    pub name: Option<String>,
    #[serde(default)]
    pub base_url: Option<String>,
    #[serde(default)]
    pub api_key: Option<String>,
    #[serde(default)]
    pub clear_credential: Option<bool>,
    #[serde(default)]
    pub enabled: Option<bool>,
    #[serde(default)]
    pub locality: Option<String>,
}

pub async fn update_provider(
    state: &AppState,
    id: &str,
    input: ProviderUpdate,
    actor: &str,
) -> Result<Value, ApiError> {
    let current = get_provider_row(&state.pool, id)
        .await?
        .ok_or_else(|| ApiError::not_found("Provider not found."))?;

    let name = match input.name {
        Some(name) => {
            let trimmed = name.trim().to_owned();
            if trimmed.is_empty() || trimmed.chars().count() > 80 {
                return Err(ApiError::bad_request(
                    "invalid_provider",
                    "Provider name is required and must be 80 characters or fewer.",
                ));
            }
            trimmed
        }
        None => current.name.clone(),
    };
    let base_url = match input.base_url {
        Some(url) => normalize_base_url(&url)
            .map_err(|message| ApiError::bad_request("invalid_provider", message))?,
        None => current.base_url.clone(),
    };
    let locality = match input.locality.as_deref() {
        Some("local") => "local".to_owned(),
        Some("cloud") => "cloud".to_owned(),
        Some(_) => {
            return Err(ApiError::bad_request(
                "invalid_provider",
                "Locality must be local or cloud.",
            ));
        }
        None => current.locality.clone(),
    };
    let mut credential = current.credential_ciphertext.clone();
    if input.clear_credential.unwrap_or(false) {
        credential = None;
    }
    if let Some(key) = input
        .api_key
        .as_deref()
        .map(str::trim)
        .filter(|v| !v.is_empty())
    {
        credential = Some(
            vault::encrypt_text(&state.config.master_key, key)
                .map_err(|e| ApiError::internal(e, "encrypt provider key"))?,
        );
    }
    let enabled = input.enabled.unwrap_or(current.enabled);
    let credentials_changed = credential != current.credential_ciphertext;

    sqlx::query(
        "UPDATE provider SET name = ?1, base_url = ?2, locality = ?3, credential_ciphertext = ?4, enabled = ?5, status = CASE WHEN ?6 THEN 'unconfigured' ELSE status END, updated_at = ?7 WHERE id = ?8",
    )
    .bind(&name)
    .bind(&base_url)
    .bind(&locality)
    .bind(&credential)
    .bind(if enabled { 1 } else { 0 })
    .bind(credentials_changed)
    .bind(now_iso())
    .bind(id)
    .execute(&state.pool)
    .await
    .map_err(|e| ApiError::internal(e, "update provider"))?;

    let _ = audit::record(
        &state.pool,
        AuditEntry {
            actor,
            action: "provider.updated",
            target: Some(id),
            policy_decision: Some("ALLOW"),
            details: json!({"enabled": enabled, "credential_changed": credentials_changed}),
            correlation_id: None,
        },
    )
    .await;

    let row = get_provider_row(&state.pool, id)
        .await?
        .ok_or_else(|| ApiError::internal("provider missing after update", "update_provider"))?;
    load_provider_view(&state.pool, &row).await
}

pub async fn delete_provider(pool: &SqlitePool, id: &str, actor: &str) -> Result<(), ApiError> {
    let current = get_provider_row(pool, id)
        .await?
        .ok_or_else(|| ApiError::not_found("Provider not found."))?;
    sqlx::query("DELETE FROM provider WHERE id = ?1")
        .bind(id)
        .execute(pool)
        .await
        .map_err(|e| ApiError::internal(e, "delete provider"))?;
    let _ = audit::record(
        pool,
        AuditEntry {
            actor,
            action: "provider.deleted",
            target: Some(id),
            policy_decision: Some("ALLOW"),
            details: json!({"name": current.name, "kind": current.kind}),
            correlation_id: None,
        },
    )
    .await;
    Ok(())
}

pub fn decrypt_credential(
    state: &AppState,
    provider: &ProviderRow,
) -> Result<Option<String>, ApiError> {
    match provider.credential_ciphertext.as_deref() {
        Some(ciphertext) if !ciphertext.is_empty() => {
            let value = vault::decrypt_text(&state.config.master_key, ciphertext)
                .map_err(|e| ApiError::internal(e, "decrypt provider credential"))?;
            Ok(Some(value))
        }
        _ => Ok(None),
    }
}

fn discovery_error_body(body: &str) -> String {
    truncate(body.trim(), 240)
}

async fn fetch_model_catalog(
    client: &reqwest::Client,
    kind: &str,
    base_url: &str,
    api_key: Option<&str>,
) -> Result<Vec<(String, Option<String>, Option<i64>)>, String> {
    let (url, request) = if kind == "anthropic" {
        let url = format!("{base_url}/models?limit=1000");
        let mut request = client.get(&url).header("anthropic-version", "2023-06-01");
        if let Some(key) = api_key {
            request = request.header("x-api-key", key);
        }
        (url, request)
    } else {
        let url = format!("{base_url}/models");
        let mut request = client.get(&url);
        if let Some(key) = api_key {
            request = request.bearer_auth(key);
        }
        (url, request)
    };
    let _ = url;

    let response = request
        .timeout(Duration::from_secs(30))
        .send()
        .await
        .map_err(|error| format!("Could not connect to the provider: {}", error.without_url()))?;
    let status = response.status();
    let text = response.text().await.map_err(|error| {
        format!(
            "Could not read the provider response: {}",
            error.without_url()
        )
    })?;
    if !status.is_success() {
        return Err(format!(
            "Provider returned HTTP {}. {}",
            status.as_u16(),
            discovery_error_body(&text)
        ));
    }
    let body: Value = serde_json::from_str(&text)
        .map_err(|_| "Provider model catalog is not valid JSON.".to_owned())?;

    let mut models = Vec::new();
    if let Some(array) = body.get("data").and_then(Value::as_array) {
        for item in array {
            let Some(id) = item.get("id").and_then(Value::as_str) else {
                continue;
            };
            let display = item
                .get("display_name")
                .and_then(Value::as_str)
                .map(str::to_owned);
            let context = [
                "context_window",
                "context_length",
                "max_context_length",
                "max_input_tokens",
            ]
            .iter()
            .find_map(|key| item.get(*key).and_then(Value::as_i64));
            models.push((id.to_owned(), display, context));
        }
    }
    // Some OpenAI-compatible servers return a bare list or a `models` array.
    if models.is_empty()
        && let Some(array) = body.get("models").and_then(Value::as_array)
    {
        for item in array {
            let id = item
                .get("id")
                .or_else(|| item.get("name"))
                .or_else(|| item.get("model"))
                .and_then(Value::as_str);
            if let Some(id) = id {
                models.push((id.to_owned(), None, None));
            }
        }
    }
    if models.is_empty() {
        return Err("The provider returned an empty model catalog.".to_owned());
    }
    models.sort_by(|a, b| a.0.cmp(&b.0));
    models.dedup_by(|a, b| a.0 == b.0);
    Ok(models)
}

/// Refresh the catalog for one provider and record health information.
/// Returns Ok(payload) even when the provider is unreachable so the caller can
/// display the diagnostic; the provider row records `status = error`.
pub async fn refresh_provider(state: &AppState, id: &str) -> Result<Value, ApiError> {
    let provider = get_provider_row(&state.pool, id)
        .await?
        .ok_or_else(|| ApiError::not_found("Provider not found."))?;
    let api_key = decrypt_credential(state, &provider)?;

    let started = Instant::now();
    let result = if provider.requires_key() && api_key.is_none() {
        Err("This provider needs an API key before its model catalog can be loaded.".to_owned())
    } else {
        fetch_model_catalog(
            &state.http,
            &provider.kind,
            &provider.base_url,
            api_key.as_deref(),
        )
        .await
    };
    let latency_ms = started.elapsed().as_millis() as i64;
    let tested_at = now_iso();

    match result {
        Ok(catalog) => {
            for (model_name, display_name, context_window) in &catalog {
                let capabilities = json!({"chat": true, "tools": true, "text": true});
                sqlx::query(
                    "INSERT INTO model (id, provider_id, model_name, display_name, context_window, capabilities_json, source, created_at)
                     VALUES (?1, ?2, ?3, ?4, ?5, ?6, 'discovered', ?7)
                     ON CONFLICT(provider_id, model_name) DO UPDATE SET
                        display_name = COALESCE(excluded.display_name, model.display_name),
                        context_window = COALESCE(excluded.context_window, model.context_window),
                        source = 'discovered'",
                )
                .bind(new_id())
                .bind(id)
                .bind(model_name)
                .bind(display_name)
                .bind(context_window)
                .bind(crate::util::to_json(&capabilities))
                .bind(&tested_at)
                .execute(&state.pool)
                .await
                .map_err(|e| ApiError::internal(e, "upsert model"))?;
            }
            let keep: Vec<&str> = catalog.iter().map(|(name, _, _)| name.as_str()).collect();
            let discovered = sqlx::query(
                "SELECT id, model_name FROM model WHERE provider_id = ?1 AND source = 'discovered'",
            )
            .bind(id)
            .fetch_all(&state.pool)
            .await
            .map_err(|e| ApiError::internal(e, "list discovered models"))?;
            for row in discovered {
                let name: String = row.get("model_name");
                if !keep.contains(&name.as_str()) {
                    let model_id: String = row.get("id");
                    sqlx::query("DELETE FROM model WHERE id = ?1")
                        .bind(model_id)
                        .execute(&state.pool)
                        .await
                        .map_err(|e| ApiError::internal(e, "prune model"))?;
                }
            }
            sqlx::query(
                "UPDATE provider SET status = 'ready', last_test_at = ?1, last_latency_ms = ?2, last_error = NULL, updated_at = ?3 WHERE id = ?4",
            )
            .bind(&tested_at)
            .bind(latency_ms)
            .bind(&tested_at)
            .bind(id)
            .execute(&state.pool)
            .await
            .map_err(|e| ApiError::internal(e, "update provider health"))?;
            let _ = audit::record(
                &state.pool,
                AuditEntry {
                    actor: "owner",
                    action: "provider.tested",
                    target: Some(id),
                    policy_decision: Some("ALLOW"),
                    details: json!({"ok": true, "latency_ms": latency_ms, "models": catalog.len()}),
                    correlation_id: None,
                },
            )
            .await;
            let row = get_provider_row(&state.pool, id)
                .await?
                .ok_or_else(|| ApiError::internal("provider missing after refresh", "refresh"))?;
            Ok(json!({
                "ok": true,
                "error": null,
                "latency_ms": latency_ms,
                "model_count": catalog.len(),
                "provider": provider_view(&row, &list_model_rows(&state.pool, id).await?),
            }))
        }
        Err(message) => {
            sqlx::query(
                "UPDATE provider SET status = 'error', last_test_at = ?1, last_latency_ms = ?2, last_error = ?3, updated_at = ?4 WHERE id = ?5",
            )
            .bind(&tested_at)
            .bind(latency_ms)
            .bind(&message)
            .bind(&tested_at)
            .bind(id)
            .execute(&state.pool)
            .await
            .map_err(|e| ApiError::internal(e, "update provider error"))?;
            let _ = audit::record(
                &state.pool,
                AuditEntry {
                    actor: "owner",
                    action: "provider.tested",
                    target: Some(id),
                    policy_decision: Some("DENY"),
                    details: json!({"ok": false, "error": message}),
                    correlation_id: None,
                },
            )
            .await;
            let row = get_provider_row(&state.pool, id)
                .await?
                .ok_or_else(|| ApiError::internal("provider missing after refresh", "refresh"))?;
            Ok(json!({
                "ok": false,
                "error": message,
                "latency_ms": latency_ms,
                "model_count": 0,
                "provider": provider_view(&row, &list_model_rows(&state.pool, id).await?),
            }))
        }
    }
}

#[derive(Debug, Deserialize)]
pub struct ModelInput {
    pub model_name: String,
    #[serde(default)]
    pub display_name: Option<String>,
    #[serde(default)]
    pub context_window: Option<i64>,
}

pub async fn add_manual_model(
    pool: &SqlitePool,
    provider_id: &str,
    input: ModelInput,
    actor: &str,
) -> Result<Value, ApiError> {
    let provider = get_provider_row(pool, provider_id)
        .await?
        .ok_or_else(|| ApiError::not_found("Provider not found."))?;
    let model_name = input.model_name.trim();
    if model_name.is_empty() || model_name.len() > 200 {
        return Err(ApiError::bad_request(
            "invalid_model",
            "Model name is required and must be 200 characters or fewer.",
        ));
    }
    let id = new_id();
    let capabilities = json!({"chat": true, "tools": true, "text": true});
    sqlx::query(
        "INSERT INTO model (id, provider_id, model_name, display_name, context_window, capabilities_json, source, created_at)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, 'manual', ?7)",
    )
    .bind(&id)
    .bind(provider_id)
    .bind(model_name)
    .bind(input.display_name.as_deref().map(str::trim).filter(|v| !v.is_empty()))
    .bind(input.context_window)
    .bind(crate::util::to_json(&capabilities))
    .bind(now_iso())
    .execute(pool)
    .await
    .map_err(|e| {
        if e.to_string().contains("UNIQUE") {
            ApiError::conflict("model_exists", "That model is already in this provider's catalog.")
        } else {
            ApiError::internal(e, "add model")
        }
    })?;
    let _ = audit::record(
        pool,
        AuditEntry {
            actor,
            action: "model.added",
            target: Some(&id),
            policy_decision: Some("ALLOW"),
            details: json!({"provider": provider.name, "model": model_name}),
            correlation_id: None,
        },
    )
    .await;
    let row = sqlx::query("SELECT * FROM model WHERE id = ?1")
        .bind(&id)
        .fetch_one(pool)
        .await
        .map_err(|e| ApiError::internal(e, "read model"))?;
    Ok(ModelRow::from_row(&row).view())
}

pub async fn delete_model(
    pool: &SqlitePool,
    provider_id: &str,
    model_id: &str,
    actor: &str,
) -> Result<(), ApiError> {
    let result = sqlx::query("DELETE FROM model WHERE id = ?1 AND provider_id = ?2")
        .bind(model_id)
        .bind(provider_id)
        .execute(pool)
        .await
        .map_err(|e| ApiError::internal(e, "delete model"))?;
    if result.rows_affected() == 0 {
        return Err(ApiError::not_found("Model not found."));
    }
    let _ = audit::record(
        pool,
        AuditEntry {
            actor,
            action: "model.deleted",
            target: Some(model_id),
            policy_decision: Some("ALLOW"),
            details: json!({"provider_id": provider_id}),
            correlation_id: None,
        },
    )
    .await;
    Ok(())
}

#[derive(Debug, Clone)]
pub struct ResolvedModel {
    pub provider_id: String,
    pub provider_name: String,
    pub kind: String,
    pub locality: String,
    pub base_url: String,
    pub api_key: Option<String>,
    pub model_name: String,
    pub display_name: String,
    pub context_window: Option<i64>,
}

/// Deterministic model routing. Fixed policies must resolve exactly. Automatic
/// policies honor allowed providers, locality, prefer non-failed providers,
/// prefer local providers when locality is `either`, then preferred model
/// names, then the provider's catalog order. Returns every usable candidate
/// in order so the worker can fall back when one provider fails.
pub async fn resolve_models(
    state: &AppState,
    model_policy: &Value,
) -> Result<Vec<ResolvedModel>, String> {
    let providers = sqlx::query("SELECT * FROM provider WHERE enabled = 1")
        .fetch_all(&state.pool)
        .await
        .map_err(|e| format!("Could not read providers: {e}"))?;
    let providers: Vec<ProviderRow> = providers.iter().map(ProviderRow::from_row).collect();

    let mode = model_policy
        .get("mode")
        .and_then(Value::as_str)
        .unwrap_or("auto");
    let fixed_provider = model_policy.get("provider_id").and_then(Value::as_str);
    let fixed_model = model_policy.get("model_name").and_then(Value::as_str);

    let build = |provider: &ProviderRow, model: &ModelRow| -> Result<ResolvedModel, String> {
        let api_key = decrypt_credential(state, provider).map_err(|e| format!("{e:?}"))?;
        if provider.requires_key() && api_key.is_none() {
            return Err(format!("Provider {} has no API key.", provider.name));
        }
        Ok(ResolvedModel {
            provider_id: provider.id.clone(),
            provider_name: provider.name.clone(),
            kind: provider.kind.clone(),
            locality: provider.locality.clone(),
            base_url: provider.base_url.clone(),
            api_key,
            model_name: model.model_name.clone(),
            display_name: model
                .display_name
                .clone()
                .unwrap_or_else(|| model.model_name.clone()),
            context_window: model.context_window,
        })
    };

    if mode == "fixed" || (fixed_provider.is_some() && fixed_model.is_some()) {
        let provider_id =
            fixed_provider.ok_or_else(|| "Fixed model policy has no provider.".to_owned())?;
        let model_name =
            fixed_model.ok_or_else(|| "Fixed model policy has no model.".to_owned())?;
        let provider = providers
            .iter()
            .find(|p| p.id == provider_id)
            .ok_or_else(|| "The fixed provider is disabled or missing.".to_owned())?;
        let models = list_model_rows(&state.pool, provider_id)
            .await
            .map_err(|e| format!("{e:?}"))?;
        let model = models
            .iter()
            .find(|m| m.model_name == model_name)
            .ok_or_else(|| "The fixed model is not in the provider catalog.".to_owned())?;
        return Ok(vec![build(provider, model)?]);
    }

    let allowed_providers: Vec<String> = model_policy
        .get("allowed_providers")
        .and_then(Value::as_array)
        .map(|items| {
            items
                .iter()
                .filter_map(Value::as_str)
                .map(str::to_owned)
                .collect()
        })
        .unwrap_or_default();
    let locality_policy = model_policy
        .get("locality")
        .and_then(Value::as_str)
        .unwrap_or("either");
    let preferred: Vec<String> = model_policy
        .get("preferred")
        .and_then(Value::as_array)
        .map(|items| {
            items
                .iter()
                .filter_map(Value::as_str)
                .map(str::to_owned)
                .collect()
        })
        .unwrap_or_default();

    let mut candidates: Vec<(ProviderRow, ModelRow)> = Vec::new();
    for provider in &providers {
        if provider.status == "error" {
            continue;
        }
        if !allowed_providers.is_empty() && !allowed_providers.contains(&provider.id) {
            continue;
        }
        let locality_ok = match locality_policy {
            "local_only" => provider.locality == "local",
            "cloud_only" => provider.locality == "cloud",
            _ => true,
        };
        if !locality_ok {
            continue;
        }
        if provider.requires_key()
            && provider
                .credential_ciphertext
                .as_deref()
                .map(str::is_empty)
                .unwrap_or(true)
        {
            continue;
        }
        let models = list_model_rows(&state.pool, &provider.id)
            .await
            .map_err(|e| format!("{e:?}"))?;
        for model in models {
            candidates.push((provider.clone(), model));
        }
    }

    if candidates.is_empty() {
        return Err("No model is available. Add a provider credential, refresh a model catalog, and enable the provider.".to_owned());
    }

    candidates.sort_by_key(|(provider, model)| {
        let locality_rank = match (locality_policy, provider.locality.as_str()) {
            ("either", "local") => 0,
            ("either", "cloud") => 1,
            _ => 0,
        };
        let preferred_rank = preferred
            .iter()
            .position(|name| name == &model.model_name)
            .unwrap_or(usize::MAX);
        (
            locality_rank,
            preferred_rank,
            provider.name.clone(),
            model.model_name.clone(),
        )
    });

    let mut resolved = Vec::new();
    for (provider, model) in &candidates {
        if let Ok(candidate) = build(provider, model) {
            resolved.push(candidate);
        }
    }
    if resolved.is_empty() {
        return Err(
            "No usable model is available. Check provider credentials and model catalogs."
                .to_owned(),
        );
    }
    Ok(resolved)
}

/// Return the first routed model for callers that only need one model.
pub async fn resolve_model(
    state: &AppState,
    model_policy: &Value,
) -> Result<ResolvedModel, String> {
    resolve_models(state, model_policy)
        .await?
        .into_iter()
        .next()
        .ok_or_else(|| {
            "No model is available. Add a provider credential, refresh a model catalog, and enable the provider.".to_owned()
        })
}

pub fn chat_usage_summary(usage: &Value) -> (i64, i64) {
    (
        usage
            .get("input_tokens")
            .and_then(Value::as_i64)
            .unwrap_or(0),
        usage
            .get("output_tokens")
            .and_then(Value::as_i64)
            .unwrap_or(0),
    )
}

#[allow(dead_code)]
pub fn make_manual_test_model(name: &str) -> ModelInput {
    ModelInput {
        model_name: name.to_owned(),
        display_name: None,
        context_window: None,
    }
}
