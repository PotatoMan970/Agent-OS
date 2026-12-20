//! Web Push delivery using VAPID (ES256) and RFC 8291 aes128gcm encryption.
//!
//! `web-push` builds and encrypts the message; the server sends it with the
//! shared hardened HTTP client so redirects are disabled and timeouts apply.
//! This is the only outbound notification channel.

use std::sync::LazyLock;
use std::time::Duration;

use base64::Engine as _;
use serde::Deserialize;
use serde_json::{Value, json};
use sqlx::{Row, SqlitePool};
use tokio::sync::Mutex;
use web_push::{
    ContentEncoding, SubscriptionInfo, Urgency, VapidSignatureBuilder, WebPushMessageBuilder,
};

use crate::audit::{self, AuditEntry};
use crate::error::ApiError;
use crate::state::AppState;
use crate::util::{new_id, now_iso, truncate};
use crate::vault;

const VAPID_PRIVATE: &str = "vapid_private_key";
const VAPID_PUBLIC: &str = "vapid_public_key";
const VAPID_SUBJECT: &str = "vapid_subject";
const DEFAULT_SUBJECT: &str = "mailto:owner@agent-os.local";
const PUSH_TTL_SECONDS: u32 = 300;

static VAPID_LOCK: LazyLock<Mutex<()>> = LazyLock::new(|| Mutex::new(()));

fn b64url(bytes: &[u8]) -> String {
    base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(bytes)
}

async fn read_secret(pool: &SqlitePool, name: &str) -> Result<Option<String>, ApiError> {
    let value: Option<String> =
        sqlx::query_scalar("SELECT ciphertext FROM system_secrets WHERE name = ?1")
            .bind(name)
            .fetch_optional(pool)
            .await
            .map_err(|e| ApiError::internal(e, "read system secret"))?;
    Ok(value)
}

/// Ensure a VAPID key pair exists. Private key is raw 32 bytes encoded as
/// base64url without padding (the format VapidSignatureBuilder expects).
async fn ensure_vapid(state: &AppState) -> Result<(String, String, String), ApiError> {
    let _guard = VAPID_LOCK.lock().await;
    let load = |name: &'static str| {
        let state = state.clone();
        async move {
            let Some(cipher) = read_secret(&state.pool, name).await? else {
                return Ok::<Option<String>, ApiError>(None);
            };
            let plain = vault::decrypt_text(&state.config.master_key, &cipher)
                .map_err(|e| ApiError::internal(e, "decrypt system secret"))?;
            Ok(Some(plain))
        }
    };
    if let (Some(private), Some(public), Some(subject)) = (
        load(VAPID_PRIVATE).await?,
        load(VAPID_PUBLIC).await?,
        load(VAPID_SUBJECT).await?,
    ) {
        return Ok((private, public, subject));
    }

    let mut generated: Option<(String, String)> = None;
    for _ in 0..8 {
        let candidate = b64url(&vault::random_bytes(32));
        let Ok(builder) = VapidSignatureBuilder::from_base64_no_sub(&candidate) else {
            continue;
        };
        let public = b64url(&builder.get_public_key());
        generated = Some((candidate, public));
        break;
    }
    let (private, public) = generated
        .ok_or_else(|| ApiError::internal("could not generate VAPID key material", "vapid"))?;
    let now = now_iso();
    for (name, value) in [
        (VAPID_PRIVATE, private.as_str()),
        (VAPID_PUBLIC, public.as_str()),
        (VAPID_SUBJECT, DEFAULT_SUBJECT),
    ] {
        let cipher = vault::encrypt_text(&state.config.master_key, value)
            .map_err(|e| ApiError::internal(e, "encrypt VAPID secret"))?;
        sqlx::query(
            "INSERT INTO system_secrets (name, ciphertext, updated_at) VALUES (?1, ?2, ?3) ON CONFLICT(name) DO UPDATE SET ciphertext = excluded.ciphertext, updated_at = excluded.updated_at",
        )
        .bind(name)
        .bind(&cipher)
        .bind(&now)
        .execute(&state.pool)
        .await
        .map_err(|e| ApiError::internal(e, "store VAPID secret"))?;
    }
    let _ = audit::record(
        &state.pool,
        AuditEntry {
            actor: "system",
            action: "push.vapid_keys_generated",
            target: Some("push"),
            policy_decision: Some("ALLOW"),
            details: json!({}),
            correlation_id: None,
        },
    )
    .await;
    Ok((private, public, DEFAULT_SUBJECT.to_owned()))
}

pub async fn vapid_public_key(state: &AppState) -> Result<Value, ApiError> {
    let (_private, public, _subject) = ensure_vapid(state).await?;
    Ok(json!({"public_key": public, "configured": true}))
}

#[derive(Debug, Deserialize)]
pub struct PushKeys {
    pub p256dh: String,
    pub auth: String,
}

#[derive(Debug, Deserialize)]
pub struct SubscriptionInput {
    pub endpoint: String,
    pub keys: PushKeys,
}

fn validate_endpoint(endpoint: &str) -> Result<String, ApiError> {
    let trimmed = endpoint.trim();
    let parsed = crate::policy::check_url(trimmed, false).map_err(|_| {
        ApiError::bad_request(
            "invalid_push_endpoint",
            "Push endpoint is not an allowed public HTTPS URL.",
        )
    })?;
    if parsed.scheme() != "https" {
        return Err(ApiError::bad_request(
            "invalid_push_endpoint",
            "Push endpoints must use HTTPS.",
        ));
    }
    if trimmed.len() > 2000 {
        return Err(ApiError::bad_request(
            "invalid_push_endpoint",
            "Push endpoint is too long.",
        ));
    }
    Ok(trimmed.to_owned())
}

fn validate_b64url(value: &str, label: &str, min: usize, max: usize) -> Result<(), ApiError> {
    if value.len() < min
        || value.len() > max
        || !value
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'='))
    {
        return Err(ApiError::bad_request(
            "invalid_push_keys",
            format!("Push key `{label}` is not a valid base64url value."),
        ));
    }
    Ok(())
}

pub async fn subscribe(state: &AppState, input: SubscriptionInput) -> Result<Value, ApiError> {
    let endpoint = validate_endpoint(&input.endpoint)?;
    let p256dh = input.keys.p256dh.trim().to_owned();
    let auth_key = input.keys.auth.trim().to_owned();
    validate_b64url(&p256dh, "p256dh", 40, 200)?;
    validate_b64url(&auth_key, "auth", 8, 100)?;
    let _ = ensure_vapid(state).await?;
    let keys_json = json!({"p256dh": p256dh, "auth": auth_key}).to_string();
    let cipher = vault::encrypt_text(&state.config.master_key, &keys_json)
        .map_err(|e| ApiError::internal(e, "encrypt push keys"))?;
    let now = now_iso();
    sqlx::query(
        "INSERT INTO push_subscription (id, endpoint, keys_ciphertext, enabled, created_at) VALUES (?1, ?2, ?3, 1, ?4)
         ON CONFLICT(endpoint) DO UPDATE SET keys_ciphertext = excluded.keys_ciphertext, enabled = 1",
    )
    .bind(new_id())
    .bind(&endpoint)
    .bind(&cipher)
    .bind(&now)
    .execute(&state.pool)
    .await
    .map_err(|e| ApiError::internal(e, "save push subscription"))?;
    let _ = audit::record(
        &state.pool,
        AuditEntry {
            actor: "owner",
            action: "push.subscribed",
            target: Some("push"),
            policy_decision: Some("ALLOW"),
            details: json!({"endpoint_host": url::Url::parse(&endpoint).ok().and_then(|u| u.host_str().map(str::to_owned))}),
            correlation_id: None,
        },
    )
    .await;
    Ok(json!({"ok": true}))
}

pub async fn unsubscribe(state: &AppState, endpoint: &str) -> Result<Value, ApiError> {
    let result = sqlx::query("DELETE FROM push_subscription WHERE endpoint = ?1")
        .bind(endpoint.trim())
        .execute(&state.pool)
        .await
        .map_err(|e| ApiError::internal(e, "remove push subscription"))?;
    Ok(json!({"ok": true, "removed": result.rows_affected()}))
}

pub async fn list_subscriptions(pool: &SqlitePool) -> Result<Vec<Value>, ApiError> {
    let rows = sqlx::query("SELECT id, endpoint, enabled, created_at, last_success_at, last_failure_at FROM push_subscription ORDER BY created_at DESC")
        .fetch_all(pool)
        .await
        .map_err(|e| ApiError::internal(e, "list push subscriptions"))?;
    Ok(rows
        .iter()
        .map(|row| {
            let endpoint: String = row.get("endpoint");
            let host = url::Url::parse(&endpoint)
                .ok()
                .and_then(|url| url.host_str().map(str::to_owned))
                .unwrap_or_else(|| "unknown".to_owned());
            json!({
                "id": row.get::<String, _>("id"),
                "endpoint_host": host,
                "enabled": row.get::<i64, _>("enabled") != 0,
                "created_at": row.get::<String, _>("created_at"),
                "last_success_at": row.get::<Option<String>, _>("last_success_at"),
                "last_failure_at": row.get::<Option<String>, _>("last_failure_at"),
            })
        })
        .collect())
}

/// Send one notification to every enabled subscription for this owner. Returns
/// an error string only when delivery failed for at least one live endpoint.
pub async fn deliver_best_effort(
    state: &AppState,
    notification_id: &str,
    title: &str,
    body: &str,
    deep_link: Option<&str>,
) -> Result<(), String> {
    let rows = sqlx::query(
        "SELECT id, endpoint, keys_ciphertext FROM push_subscription WHERE enabled = 1",
    )
    .fetch_all(&state.pool)
    .await
    .map_err(|e| format!("{e}"))?;
    if rows.is_empty() {
        return Ok(());
    }
    let (private_key, _public, subject) = ensure_vapid(state)
        .await
        .map_err(|e| e.message().to_owned())?;
    let payload = json!({
        "title": truncate(title, 120),
        "body": truncate(body, 360),
        "deep_link": deep_link,
        "notification_id": notification_id,
    })
    .to_string();
    if payload.len() > 3500 {
        return Err("push payload is too large".to_owned());
    }

    let mut errors: Vec<String> = Vec::new();
    for row in rows {
        let id: String = row.get("id");
        let endpoint: String = row.get("endpoint");
        let cipher: String = row.get("keys_ciphertext");
        let result: Result<(), String> = async {
            let keys_json = vault::decrypt_text(&state.config.master_key, &cipher)
                .map_err(|e| format!("could not decrypt push keys: {e}"))?;
            let keys: Value = serde_json::from_str(&keys_json).map_err(|e| format!("{e}"))?;
            let p256dh = keys.get("p256dh").and_then(Value::as_str).unwrap_or("");
            let auth = keys.get("auth").and_then(Value::as_str).unwrap_or("");
            let subscription = SubscriptionInfo::new(endpoint.as_str(), p256dh, auth);

            let mut sig_builder = VapidSignatureBuilder::from_base64(&private_key, &subscription)
                .map_err(|e| format!("VAPID signature builder failed: {e}"))?;
            sig_builder.add_claim("sub", subject.as_str());
            let signature = sig_builder
                .build()
                .map_err(|e| format!("VAPID signature failed: {e}"))?;

            let mut message_builder = WebPushMessageBuilder::new(&subscription);
            message_builder.set_ttl(PUSH_TTL_SECONDS);
            message_builder.set_urgency(Urgency::High);
            message_builder.set_payload(ContentEncoding::Aes128Gcm, payload.as_bytes());
            message_builder.set_vapid_signature(signature);
            let message = message_builder
                .build()
                .map_err(|e| format!("push message build failed: {e}"))?;
            let payload = message
                .payload
                .ok_or_else(|| "push message has no encrypted payload".to_owned())?;
            let mut request = state
                .http
                .post(message.endpoint.to_string())
                .timeout(Duration::from_secs(20))
                .header("TTL", message.ttl.to_string())
                .header("Content-Type", "application/octet-stream");
            for (name, value) in &payload.crypto_headers {
                request = request.header(*name, value);
            }
            let encoding = match payload.content_encoding {
                ContentEncoding::Aes128Gcm => "aes128gcm",
                _ => "aesgcm",
            };
            request = request.header("Content-Encoding", encoding);
            let response = request
                .body(payload.content.clone())
                .send()
                .await
                .map_err(|e| format!("push endpoint request failed: {}", e.without_url()))?;
            let status = response.status();
            if status.is_success() {
                let _ = sqlx::query(
                    "UPDATE push_subscription SET last_success_at = ?1, last_failure_at = NULL WHERE id = ?2",
                )
                .bind(now_iso())
                .bind(&id)
                .execute(&state.pool)
                .await;
                Ok(())
            } else if status.as_u16() == 404 || status.as_u16() == 410 {
                // The browser dropped this subscription; remove it.
                let _ = sqlx::query("DELETE FROM push_subscription WHERE id = ?1")
                    .bind(&id)
                    .execute(&state.pool)
                    .await;
                Err(format!("push subscription expired (HTTP {})", status.as_u16()))
            } else {
                let _ = sqlx::query("UPDATE push_subscription SET last_failure_at = ?1 WHERE id = ?2")
                    .bind(now_iso())
                    .bind(&id)
                    .execute(&state.pool)
                    .await;
                Err(format!("push service returned HTTP {}", status.as_u16()))
            }
        }
        .await;
        if let Err(error) = result {
            errors.push(error);
        }
    }
    if errors.is_empty() {
        Ok(())
    } else {
        Err(errors.join("; "))
    }
}
