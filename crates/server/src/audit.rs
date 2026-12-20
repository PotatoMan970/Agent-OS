//! Append-only, hash-chained audit records plus the activity timeline.

use std::sync::LazyLock;

use hmac::{Hmac, Mac};
use serde_json::Value;
use sha2::{Digest, Sha256};
use sqlx::{Row, SqlitePool};
use tokio::sync::Mutex;

use crate::util::{iso, new_id, now, now_iso, to_json};

pub type HmacSha256 = Hmac<Sha256>;

static AUDIT_LOCK: LazyLock<Mutex<()>> = LazyLock::new(|| Mutex::new(()));

pub struct AuditEntry<'a> {
    pub actor: &'a str,
    pub action: &'a str,
    pub target: Option<&'a str>,
    pub policy_decision: Option<&'a str>,
    pub details: Value,
    pub correlation_id: Option<&'a str>,
}

/// Insert an audit event. Each row includes the previous row's hash, so a
/// change to an old row breaks the chain. The chain is checked by
/// `verify_audit_chain`.
pub async fn record(pool: &SqlitePool, entry: AuditEntry<'_>) -> Result<String, sqlx::Error> {
    let _guard = AUDIT_LOCK.lock().await;
    let prev_hash: String =
        sqlx::query_scalar("SELECT hash FROM audit_event ORDER BY seq DESC LIMIT 1")
            .fetch_optional(pool)
            .await?
            .unwrap_or_else(|| "GENESIS".to_owned());

    let id = new_id();
    let created_at = now_iso();
    let details_json = to_json(&entry.details);
    let mut hasher = Sha256::new();
    for part in [
        prev_hash.as_str(),
        id.as_str(),
        entry.actor,
        entry.action,
        entry.target.unwrap_or(""),
        entry.policy_decision.unwrap_or(""),
        details_json.as_str(),
        entry.correlation_id.unwrap_or(""),
        created_at.as_str(),
    ] {
        hasher.update(part.as_bytes());
        hasher.update([0u8]);
    }
    let hash = hex::encode(hasher.finalize());

    sqlx::query(
        "INSERT INTO audit_event (id, actor, action, target, policy_decision, details_json, correlation_id, prev_hash, hash, created_at)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10)",
    )
    .bind(&id)
    .bind(entry.actor)
    .bind(entry.action)
    .bind(entry.target)
    .bind(entry.policy_decision)
    .bind(&details_json)
    .bind(entry.correlation_id)
    .bind(&prev_hash)
    .bind(&hash)
    .bind(&created_at)
    .execute(pool)
    .await?;

    Ok(id)
}

/// Verify every audit row is consistent with its predecessor.
pub async fn verify_audit_chain(pool: &SqlitePool) -> Result<(bool, i64), sqlx::Error> {
    let rows = sqlx::query(
        "SELECT id, actor, action, target, policy_decision, details_json, correlation_id, prev_hash, hash, created_at
         FROM audit_event ORDER BY seq ASC",
    )
    .fetch_all(pool)
    .await?;

    let mut previous = "GENESIS".to_owned();
    let mut count = 0i64;
    for row in rows {
        let id: String = row.get("id");
        let actor: String = row.get("actor");
        let action: String = row.get("action");
        let target: String = row.get::<Option<String>, _>("target").unwrap_or_default();
        let policy: String = row
            .get::<Option<String>, _>("policy_decision")
            .unwrap_or_default();
        let details: String = row.get("details_json");
        let correlation: String = row
            .get::<Option<String>, _>("correlation_id")
            .unwrap_or_default();
        let created_at: String = row.get("created_at");
        let prev_hash: String = row.get("prev_hash");
        let hash: String = row.get("hash");

        let mut hasher = Sha256::new();
        for part in [
            prev_hash.as_str(),
            id.as_str(),
            actor.as_str(),
            action.as_str(),
            target.as_str(),
            policy.as_str(),
            details.as_str(),
            correlation.as_str(),
            created_at.as_str(),
        ] {
            hasher.update(part.as_bytes());
            hasher.update([0u8]);
        }
        let expected = hex::encode(hasher.finalize());
        if prev_hash != previous || expected != hash {
            return Ok((false, count));
        }
        previous = hash;
        count += 1;
    }
    Ok((true, count))
}

#[allow(clippy::too_many_arguments)]
pub async fn activity(
    pool: &SqlitePool,
    actor_kind: &str,
    actor_id: Option<&str>,
    actor_name: &str,
    event_type: &str,
    entity_type: &str,
    entity_id: Option<&str>,
    summary: &str,
) -> Result<(), sqlx::Error> {
    sqlx::query(
        "INSERT INTO activity_event (id, actor_kind, actor_id, actor_name, event_type, entity_type, entity_id, summary, created_at)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9)",
    )
    .bind(new_id())
    .bind(actor_kind)
    .bind(actor_id)
    .bind(actor_name)
    .bind(event_type)
    .bind(entity_type)
    .bind(entity_id)
    .bind(summary)
    .bind(now_iso())
    .execute(pool)
    .await?;
    Ok(())
}

/// HMAC-SHA256 signature used for webhooks.
pub fn sign_hex(secret: &str, body: &[u8]) -> String {
    let mut mac = HmacSha256::new_from_slice(secret.as_bytes()).expect("HMAC accepts any key");
    mac.update(body);
    hex::encode(mac.finalize().into_bytes())
}

pub fn constant_time_eq(a: &str, b: &str) -> bool {
    if a.len() != b.len() {
        return false;
    }
    a.bytes()
        .zip(b.bytes())
        .fold(0u8, |acc, (x, y)| acc | (x ^ y))
        == 0
}

pub fn day_bounds_utc(days: i64) -> Vec<String> {
    (0..=days)
        .rev()
        .map(|days_ago| {
            (now() - chrono::Duration::days(days_ago))
                .format("%Y-%m-%d")
                .to_string()
        })
        .collect()
}

#[allow(dead_code)]
pub fn timestamp_for_log() -> String {
    iso(now())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn signature_is_stable_and_checked_in_constant_time() {
        let first = sign_hex("secret", b"payload");
        let second = sign_hex("secret", b"payload");
        assert_eq!(first, second);
        assert!(constant_time_eq(&first, &second));
        assert!(!constant_time_eq(&first, "00"));
    }
}
