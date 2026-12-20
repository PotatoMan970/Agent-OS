//! Backup and offline restore.
//!
//! Backup uses SQLite `VACUUM INTO` for a consistent snapshot and packs it with
//! artifacts, workspaces, and a manifest into a gzip tar archive. Restore is
//! deliberately offline: it validates the archive, extracts it with path
//! traversal and link entries rejected, checks the database, then swaps data
//! into place while keeping a pre-restore copy.

use std::fs::File;
use std::io::Read;
use std::path::{Component, Path, PathBuf};

use anyhow::{Context, Result, anyhow, bail};
use flate2::Compression;
use flate2::read::GzDecoder;
use flate2::write::GzEncoder;
use serde_json::{Value, json};
use sha2::{Digest, Sha256};

use crate::audit::{self, AuditEntry};
use crate::error::ApiError;
use crate::state::AppState;
use crate::util::{now, now_iso, truncate};

pub fn backups_dir(state: &AppState) -> PathBuf {
    state.config.data_dir.join("backups")
}

fn sha256_hex(bytes: &[u8]) -> String {
    hex::encode(Sha256::digest(bytes))
}

fn add_dir_to_tar(
    tar: &mut tar::Builder<GzEncoder<File>>,
    root: &Path,
    prefix: &str,
) -> Result<()> {
    if !root.is_dir() {
        return Ok(());
    }
    let mut stack = vec![root.to_path_buf()];
    while let Some(dir) = stack.pop() {
        for entry in std::fs::read_dir(&dir)? {
            let entry = entry?;
            let path = entry.path();
            let Ok(meta) = std::fs::symlink_metadata(&path) else {
                continue;
            };
            let rel = path
                .strip_prefix(root)
                .unwrap_or(&path)
                .to_string_lossy()
                .to_string();
            let archive_path = format!("{prefix}/{rel}");
            if meta.file_type().is_symlink() {
                continue;
            }
            if meta.is_dir() {
                tar.append_dir(&archive_path, &path)?;
                stack.push(path);
            } else if meta.is_file() {
                tar.append_path_with_name(&path, &archive_path)?;
            }
        }
    }
    Ok(())
}

pub async fn create_backup(state: &AppState, actor: &str) -> Result<Value, ApiError> {
    let dir = backups_dir(state);
    tokio::fs::create_dir_all(&dir)
        .await
        .map_err(|e| ApiError::internal(e, "create backup dir"))?;
    let stamp = now().format("%Y%m%dT%H%M%SZ").to_string();
    let filename = format!("agent-os-backup-{stamp}.tar.gz");
    let archive_path = dir.join(&filename);
    let snapshot_name = format!("snapshot-{stamp}.db");
    let snapshot_path = dir.join(&snapshot_name);
    let snapshot_text = snapshot_path
        .to_str()
        .ok_or_else(|| ApiError::internal("non-UTF8 backup path", "create_backup"))?
        .to_owned();

    // Consistent SQLite snapshot while WAL writers continue.
    sqlx::query("VACUUM INTO ?1")
        .bind(&snapshot_text)
        .execute(&state.pool)
        .await
        .map_err(|e| ApiError::internal(e, "vacuum into snapshot"))?;

    let data_dir = state.config.data_dir.clone();
    let manifest_base = data_dir.join(format!("backup-manifest-{stamp}.json"));
    let created_at = now_iso();
    let manifest = json!({
        "format": 1,
        "created_at": created_at,
        "app_version": env!("CARGO_PKG_VERSION"),
        "contains": ["agent-os.db", "artifacts/", "workspaces/", ".env.example"],
        "notes": "Secrets are not included: keep AGENT_OS_MASTER_KEY separately. Restore offline with `agent-os-server restore <archive>`.",
    });
    std::fs::write(
        &manifest_base,
        serde_json::to_vec_pretty(&manifest).unwrap_or_default(),
    )
    .map_err(|e| ApiError::internal(e, "write backup manifest"))?;

    let archive_for_write = archive_path.clone();
    let snapshot_for_task = snapshot_path.clone();
    let manifest_for_task = manifest_base.clone();
    let root_for_task = data_dir.clone();
    let write_result: Result<()> = tokio::task::spawn_blocking(move || {
        let file = File::create(&archive_for_write)?;
        let encoder = GzEncoder::new(file, Compression::default());
        let mut tar = tar::Builder::new(encoder);
        tar.append_path_with_name(&snapshot_for_task, "agent-os.db")?;
        tar.append_path_with_name(&manifest_for_task, "manifest.json")?;
        add_dir_to_tar(&mut tar, &root_for_task.join("artifacts"), "artifacts")?;
        add_dir_to_tar(&mut tar, &root_for_task.join("workspaces"), "workspaces")?;
        let env_example = root_for_task.join(".env.example");
        if env_example.is_file() {
            tar.append_path_with_name(&env_example, ".env.example")?;
        }
        let encoder = tar.into_inner()?;
        encoder.finish()?;
        Ok(())
    })
    .await
    .map_err(|e| ApiError::internal(e, "backup task join"))?;
    let _ = tokio::fs::remove_file(&snapshot_path).await;
    let _ = tokio::fs::remove_file(&manifest_base).await;
    write_result.map_err(|e| ApiError::internal(e, "write backup archive"))?;

    let bytes = tokio::fs::read(&archive_path)
        .await
        .map_err(|e| ApiError::internal(e, "read backup archive"))?;
    let sha256 = sha256_hex(&bytes);
    let size = bytes.len() as i64;
    let _ = std::fs::write(
        dir.join(format!("{filename}.sha256")),
        format!("{sha256}  {filename}\n"),
    );

    let _ = audit::record(
        &state.pool,
        AuditEntry {
            actor,
            action: "backup.created",
            target: Some(&filename),
            policy_decision: Some("ALLOW"),
            details: json!({"size_bytes": size, "sha256": sha256}),
            correlation_id: None,
        },
    )
    .await;
    let _ = audit::activity(
        &state.pool,
        "owner",
        Some(actor),
        "Owner",
        "backup.created",
        "backup",
        Some(&filename),
        &format!("Created backup {filename}"),
    )
    .await;
    Ok(json!({
        "filename": filename,
        "size_bytes": size,
        "sha256": sha256,
        "created_at": created_at,
        "download_url": format!("/api/v1/backups/{filename}/download"),
    }))
}

pub async fn list_backups(state: &AppState) -> Result<Vec<Value>, ApiError> {
    let dir = backups_dir(state);
    let mut out = Vec::new();
    let Ok(entries) = tokio::fs::read_dir(&dir).await else {
        return Ok(out);
    };
    let mut reader = entries;
    while let Some(entry) = reader
        .next_entry()
        .await
        .map_err(|e| ApiError::internal(e, "list backups"))?
    {
        let name = entry.file_name().to_string_lossy().to_string();
        if !name.starts_with("agent-os-backup-") || !name.ends_with(".tar.gz") {
            continue;
        }
        let meta = entry
            .metadata()
            .await
            .map_err(|e| ApiError::internal(e, "backup metadata"))?;
        let created_at = meta
            .modified()
            .ok()
            .map(|time| {
                let dt: chrono::DateTime<chrono::Utc> = time.into();
                crate::util::iso(dt)
            })
            .unwrap_or_default();
        out.push(json!({
            "filename": name,
            "size_bytes": meta.len(),
            "created_at": created_at,
            "download_url": format!("/api/v1/backups/{name}/download"),
        }));
    }
    out.sort_by(|a, b| b["filename"].as_str().cmp(&a["filename"].as_str()));
    Ok(out)
}

pub fn safe_backup_filename(name: &str) -> bool {
    name.starts_with("agent-os-backup-")
        && name.ends_with(".tar.gz")
        && name.len() < 120
        && name
            .chars()
            .all(|ch| ch.is_ascii_alphanumeric() || matches!(ch, '-' | '_' | '.'))
        && !name.contains("..")
}

pub async fn verify_backup_file(state: &AppState, filename: &str) -> Result<Value, ApiError> {
    if !safe_backup_filename(filename) {
        return Err(ApiError::bad_request(
            "invalid_backup",
            "Backup filename is not valid.",
        ));
    }
    let path = backups_dir(state).join(filename);
    let bytes = tokio::fs::read(&path)
        .await
        .map_err(|_| ApiError::not_found("Backup file not found."))?;
    let digest = sha256_hex(&bytes);
    let checksum_note =
        std::fs::read_to_string(path.with_file_name(format!("{filename}.sha256"))).ok();
    let checksum_ok = checksum_note
        .as_deref()
        .map(|line| line.split_whitespace().next() == Some(digest.as_str()));
    let path_clone = path.clone();
    let verify: Result<Value> = tokio::task::spawn_blocking(move || {
        let file = File::open(&path_clone)?;
        let decoder = GzDecoder::new(file);
        let mut archive = tar::Archive::new(decoder);
        let mut has_db = false;
        let mut manifest: Option<Value> = None;
        for entry in archive.entries()? {
            let mut entry = entry?;
            let path = entry.path()?.to_string_lossy().to_string();
            if path == "agent-os.db" {
                has_db = true;
            } else if path == "manifest.json" {
                let mut text = String::new();
                entry.read_to_string(&mut text)?;
                manifest = serde_json::from_str(&text).ok();
            }
        }
        Ok(json!({
            "valid": has_db && manifest.is_some(),
            "has_database": has_db,
            "has_manifest": manifest.is_some(),
            "manifest": manifest,
        }))
    })
    .await
    .map_err(|e| ApiError::internal(e, "verify backup join"))?;
    let mut report = verify.map_err(|e| ApiError::internal(e, "verify backup archive"))?;
    report["sha256"] = json!(digest);
    report["checksum_file_present"] = json!(checksum_note.is_some());
    report["checksum_matches"] = json!(checksum_ok);
    Ok(report)
}

fn safe_archive_path(path: &Path) -> bool {
    if path.is_absolute() {
        return false;
    }
    let mut has_normal = false;
    for component in path.components() {
        match component {
            Component::Normal(_) => has_normal = true,
            Component::CurDir => {}
            _ => return false,
        }
    }
    has_normal
}

/// Offline restore used by `agent-os-server restore <archive>`. The server
/// must be stopped. Returns a summary and keeps a pre-restore copy of the
/// replaced database, artifacts, and workspaces.
pub fn restore_offline(data_dir: &Path, archive_path: &Path) -> Result<Value> {
    if !archive_path.is_file() {
        bail!("backup archive not found: {}", archive_path.display());
    }
    std::fs::create_dir_all(data_dir)
        .with_context(|| format!("could not create data directory {}", data_dir.display()))?;
    let stamp = now().format("%Y%m%dT%H%M%SZ").to_string();
    let staging = data_dir.join(format!(".restore-staging-{stamp}"));
    if staging.exists() {
        std::fs::remove_dir_all(&staging).ok();
    }
    std::fs::create_dir_all(&staging)?;

    let file = File::open(archive_path).context("could not open backup archive")?;
    let decoder = GzDecoder::new(file);
    let mut archive = tar::Archive::new(decoder);
    let mut manifest: Option<Value> = None;
    let mut entry_count = 0usize;
    for entry in archive
        .entries()
        .context("backup archive is not a valid tar.gz")?
    {
        let mut entry = entry.context("backup entry is unreadable")?;
        let entry_type = entry.header().entry_type();
        if entry_type.is_symlink()
            || entry_type.is_hard_link()
            || entry_type.is_block_special()
            || entry_type.is_character_special()
            || entry_type.is_fifo()
        {
            bail!("backup contains a link or special file, which is not allowed");
        }
        let relative = entry
            .path()
            .context("backup entry has an invalid path")?
            .into_owned();
        if !safe_archive_path(&relative) {
            bail!("backup contains an unsafe path: {}", relative.display());
        }
        let dest = staging.join(&relative);
        if entry_type.is_dir() {
            std::fs::create_dir_all(&dest)?;
            continue;
        }
        if let Some(parent) = dest.parent() {
            std::fs::create_dir_all(parent)?;
        }
        entry
            .unpack(&dest)
            .context("could not extract backup entry")?;
        if relative == Path::new("manifest.json") {
            manifest = std::fs::read_to_string(&dest)
                .ok()
                .and_then(|text| serde_json::from_str::<Value>(&text).ok());
        }
        entry_count += 1;
    }
    let manifest = manifest.ok_or_else(|| anyhow!("backup manifest.json is missing"))?;
    if manifest.get("format").and_then(Value::as_u64) != Some(1) {
        bail!("unsupported backup format");
    }
    let restored_db = staging.join("agent-os.db");
    if !restored_db.is_file() {
        bail!("backup does not contain agent-os.db");
    }
    // Validate the snapshot before touching live data.
    let probe_path = staging.join("probe.db");
    std::fs::copy(&restored_db, &probe_path)?;
    let rt = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .context("could not start validation runtime")?;
    let schema_version: i64 = rt.block_on(async {
        let pool = crate::db::connect(&probe_path).await?;
        let version = crate::db::schema_version(&pool).await?;
        pool.close().await;
        Ok::<i64, anyhow::Error>(version)
    })?;
    if schema_version < 2 {
        bail!("backup database schema version {schema_version} is older than supported");
    }
    std::fs::remove_file(&probe_path).ok();

    let pre_restore = data_dir.join(format!("pre-restore-{stamp}"));
    std::fs::create_dir_all(&pre_restore)?;
    let live_db = data_dir.join("agent-os.db");
    if live_db.exists() {
        std::fs::rename(&live_db, pre_restore.join("agent-os.db"))
            .context("could not preserve current database")?;
    }
    for suffix in ["-wal", "-shm"] {
        let sidecar = PathBuf::from(format!("{}{suffix}", live_db.display()));
        let _ = std::fs::remove_file(sidecar);
    }
    std::fs::rename(&restored_db, &live_db).context("could not install restored database")?;

    for folder in ["artifacts", "workspaces"] {
        let live = data_dir.join(folder);
        if live.exists() {
            std::fs::rename(&live, pre_restore.join(folder))
                .with_context(|| format!("could not preserve current {folder}"))?;
        }
        let restored = staging.join(folder);
        if restored.exists() {
            std::fs::rename(&restored, &live)
                .with_context(|| format!("could not install restored {folder}"))?;
        } else {
            std::fs::create_dir_all(&live)?;
        }
    }
    std::fs::remove_dir_all(&staging).ok();
    Ok(json!({
        "restored": true,
        "entries": entry_count,
        "schema_version": schema_version,
        "manifest": manifest,
        "pre_restore_dir": pre_restore.to_string_lossy(),
        "note": "Restore is offline. Keep AGENT_OS_MASTER_KEY from before the backup; provider credentials decrypt with the same key.",
    }))
}

#[allow(dead_code)]
pub fn backup_note(text: &str) -> String {
    truncate(text, 200)
}
