//! Versioned artifact storage. Metadata lives in SQLite; bytes live under
//! `<data_dir>/artifacts/<id>` with a content digest and bounded reads.

use std::path::PathBuf;

use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use sqlx::{Row, SqlitePool};

use crate::audit;
use crate::error::ApiError;
use crate::state::AppState;
use crate::util::{new_id, now_iso, truncate};

pub const MAX_ARTIFACT_BYTES: usize = 8 * 1024 * 1024;

#[derive(Debug, Clone)]
pub struct ArtifactRow {
    pub id: String,
    pub name: String,
    pub version: i64,
    pub project_id: Option<String>,
    pub origin_run_id: Option<String>,
    pub storage_key: String,
    pub mime_type: String,
    pub size_bytes: i64,
    pub sha256: String,
    pub created_by: String,
    pub created_at: String,
}

impl ArtifactRow {
    pub fn from_row(row: &sqlx::sqlite::SqliteRow) -> Self {
        Self {
            id: row.get("id"),
            name: row.get("name"),
            version: row.get("version"),
            project_id: row.get("project_id"),
            origin_run_id: row.get("origin_run_id"),
            storage_key: row.get("storage_key"),
            mime_type: row.get("mime_type"),
            size_bytes: row.get("size_bytes"),
            sha256: row.get("sha256"),
            created_by: row.get("created_by"),
            created_at: row.get("created_at"),
        }
    }

    pub fn view(&self) -> Value {
        json!({
            "id": self.id,
            "name": self.name,
            "version": self.version,
            "project_id": self.project_id,
            "origin_run_id": self.origin_run_id,
            "mime_type": self.mime_type,
            "size_bytes": self.size_bytes,
            "sha256": self.sha256,
            "created_by": self.created_by,
            "created_at": self.created_at,
            "download_url": format!("/api/v1/artifacts/{}/download", self.id),
        })
    }
}

fn safe_file_name(name: &str) -> String {
    let cleaned: String = name
        .chars()
        .map(|ch| {
            if ch.is_ascii_alphanumeric() || matches!(ch, '.' | '_' | '-' | ' ') {
                ch
            } else {
                '_'
            }
        })
        .collect();
    let trimmed = cleaned.trim().trim_matches('.').to_owned();
    if trimmed.is_empty() {
        "artifact".to_owned()
    } else {
        trimmed
    }
}

pub fn artifacts_dir(state: &AppState) -> PathBuf {
    state.config.data_dir.join("artifacts")
}

pub async fn store_bytes(
    state: &AppState,
    name: &str,
    bytes: &[u8],
    mime_type: &str,
    project_id: Option<&str>,
    origin_run_id: Option<&str>,
    created_by: &str,
) -> Result<Value, ApiError> {
    let name = name.trim();
    if name.is_empty() || name.chars().count() > 160 {
        return Err(ApiError::bad_request(
            "invalid_artifact",
            "Artifact name is required and must be 160 characters or fewer.",
        ));
    }
    if bytes.len() > MAX_ARTIFACT_BYTES {
        return Err(ApiError::bad_request(
            "artifact_too_large",
            "Artifact exceeds the 8 MiB limit.",
        ));
    }
    if project_id.is_some() {
        let exists: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM project WHERE id = ?1")
            .bind(project_id)
            .fetch_one(&state.pool)
            .await
            .map_err(|e| ApiError::internal(e, "validate artifact project"))?;
        if exists == 0 {
            return Err(ApiError::not_found("Project not found."));
        }
    }
    let id = new_id();
    let storage_key = id.clone();
    let dir = artifacts_dir(state);
    tokio::fs::create_dir_all(&dir)
        .await
        .map_err(|e| ApiError::internal(e, "create artifacts dir"))?;
    let path = dir.join(&storage_key);
    tokio::fs::write(&path, bytes)
        .await
        .map_err(|e| ApiError::internal(e, "write artifact bytes"))?;

    let sha256 = hex::encode(Sha256::digest(bytes));
    let mime = if mime_type.trim().is_empty() {
        "application/octet-stream"
    } else {
        mime_type.trim()
    };
    let version: i64 = sqlx::query_scalar(
        "SELECT COALESCE(MAX(version), 0) + 1 FROM artifact WHERE name = ?1 AND COALESCE(project_id, '') = COALESCE(?2, '')",
    )
    .bind(safe_file_name(name))
    .bind(project_id)
    .fetch_one(&state.pool)
    .await
    .map_err(|e| ApiError::internal(e, "artifact version"))?;
    let created_at = now_iso();

    let insert = sqlx::query(
        "INSERT INTO artifact (id, name, version, project_id, origin_run_id, storage_key, mime_type, size_bytes, sha256, created_by, created_at)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11)",
    )
    .bind(&id)
    .bind(safe_file_name(name))
    .bind(version)
    .bind(project_id)
    .bind(origin_run_id)
    .bind(&storage_key)
    .bind(mime)
    .bind(bytes.len() as i64)
    .bind(&sha256)
    .bind(created_by)
    .bind(&created_at)
    .execute(&state.pool)
    .await;
    if let Err(error) = insert {
        let _ = tokio::fs::remove_file(&path).await;
        return Err(ApiError::internal(error, "insert artifact"));
    }

    let _ = audit::activity(
        &state.pool,
        "system",
        None,
        created_by,
        "artifact.created",
        "artifact",
        Some(&id),
        &format!("Saved artifact {} v{version}", truncate(name, 80)),
    )
    .await;

    Ok(json!({
        "id": id,
        "name": safe_file_name(name),
        "version": version,
        "mime_type": mime,
        "size_bytes": bytes.len(),
        "sha256": sha256,
        "download_url": format!("/api/v1/artifacts/{id}/download"),
    }))
}

pub async fn store_text(
    state: &AppState,
    name: &str,
    text: &str,
    mime_type: &str,
    project_id: Option<&str>,
    origin_run_id: Option<&str>,
    created_by: &str,
) -> Result<Value, ApiError> {
    store_bytes(
        state,
        name,
        text.as_bytes(),
        mime_type,
        project_id,
        origin_run_id,
        created_by,
    )
    .await
}

pub async fn get_artifact(pool: &SqlitePool, id: &str) -> Result<Option<ArtifactRow>, ApiError> {
    let row = sqlx::query("SELECT * FROM artifact WHERE id = ?1")
        .bind(id)
        .fetch_optional(pool)
        .await
        .map_err(|e| ApiError::internal(e, "get artifact"))?;
    Ok(row.as_ref().map(ArtifactRow::from_row))
}

pub async fn list_artifacts(
    pool: &SqlitePool,
    project_id: Option<&str>,
    limit: i64,
) -> Result<Vec<Value>, ApiError> {
    let rows = if let Some(project_id) = project_id {
        sqlx::query(
            "SELECT * FROM artifact WHERE project_id = ?1 ORDER BY created_at DESC LIMIT ?2",
        )
        .bind(project_id)
        .bind(limit.clamp(1, 200))
        .fetch_all(pool)
        .await
    } else {
        sqlx::query("SELECT * FROM artifact ORDER BY created_at DESC LIMIT ?1")
            .bind(limit.clamp(1, 200))
            .fetch_all(pool)
            .await
    }
    .map_err(|e| ApiError::internal(e, "list artifacts"))?;
    Ok(rows
        .iter()
        .map(|row| ArtifactRow::from_row(row).view())
        .collect())
}

pub async fn read_bytes(state: &AppState, id: &str) -> Result<(ArtifactRow, Vec<u8>), ApiError> {
    let artifact = get_artifact(&state.pool, id)
        .await?
        .ok_or_else(|| ApiError::not_found("Artifact not found."))?;
    let path = artifacts_dir(state).join(&artifact.storage_key);
    let bytes = tokio::fs::read(&path)
        .await
        .map_err(|e| ApiError::not_found(format!("Artifact bytes are unavailable: {e}")))?;
    Ok((artifact, bytes))
}
