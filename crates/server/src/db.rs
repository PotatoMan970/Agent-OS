//! Embedded SQLite storage, migrations, and seed operations.
//!
//! The storage API is kept behind this module. Phase 0 uses SQLite so the
//! single-owner system runs without a container or separate database service.
//! A PostgreSQL adapter can replace this layer when the cloud deployment is
//! introduced; callers do not open connections themselves.

use std::path::Path;
use std::time::Duration;

use anyhow::{Context, Result, bail};
use chrono::{SecondsFormat, Utc};
use sqlx::sqlite::{SqliteConnectOptions, SqliteJournalMode, SqlitePoolOptions, SqliteSynchronous};
use sqlx::{SqlitePool, migrate::MigrateError};
use uuid::Uuid;

const INSTANCE_ID_KEY: &str = "instance_id";
const INSTALLED_AT_KEY: &str = "installed_at";

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DbMetadata {
    pub instance_id: String,
    pub schema_version: i64,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SeedOutcome {
    pub instance_id: String,
    pub inserted_rows: u64,
}

/// Open or create the embedded database with safe single-file defaults.
pub async fn connect(path: &Path) -> Result<SqlitePool> {
    if let Some(parent) = path.parent()
        && !parent.as_os_str().is_empty()
    {
        std::fs::create_dir_all(parent)
            .with_context(|| format!("could not create the data directory {}", parent.display()))?;
    }

    let options = SqliteConnectOptions::new()
        .filename(path)
        .create_if_missing(true)
        .journal_mode(SqliteJournalMode::Wal)
        .synchronous(SqliteSynchronous::Normal)
        .foreign_keys(true)
        .busy_timeout(Duration::from_secs(5));

    SqlitePoolOptions::new()
        .max_connections(5)
        .acquire_timeout(Duration::from_secs(5))
        .connect_with(options)
        .await
        .with_context(|| format!("could not open the database at {}", path.display()))
}

/// Apply every embedded migration that has not run yet.
pub async fn migrate(pool: &SqlitePool) -> Result<(), MigrateError> {
    sqlx::migrate!("./migrations").run(pool).await
}

/// Insert the baseline rows. Running this more than once does not change data.
pub async fn seed(pool: &SqlitePool) -> Result<SeedOutcome> {
    let instance_id = Uuid::new_v4().to_string();
    let installed_at = Utc::now().to_rfc3339_opts(SecondsFormat::Secs, true);

    let mut inserted_rows = 0u64;

    inserted_rows += sqlx::query(
        "INSERT INTO system_metadata (key, value) VALUES (?1, ?2) ON CONFLICT(key) DO NOTHING",
    )
    .bind(INSTANCE_ID_KEY)
    .bind(&instance_id)
    .execute(pool)
    .await
    .context("could not seed the instance identifier")?
    .rows_affected();

    inserted_rows += sqlx::query(
        "INSERT INTO system_metadata (key, value) VALUES (?1, ?2) ON CONFLICT(key) DO NOTHING",
    )
    .bind(INSTALLED_AT_KEY)
    .bind(&installed_at)
    .execute(pool)
    .await
    .context("could not seed the install timestamp")?
    .rows_affected();

    inserted_rows += sqlx::query(
        "INSERT INTO system_metadata (key, value) VALUES ('schema_baseline', 'phase0') ON CONFLICT(key) DO NOTHING",
    )
    .execute(pool)
    .await
    .context("could not seed the schema baseline")?
    .rows_affected();

    let stored_id: String = sqlx::query_scalar("SELECT value FROM system_metadata WHERE key = ?1")
        .bind(INSTANCE_ID_KEY)
        .fetch_one(pool)
        .await
        .context("could not read the seeded instance identifier")?;

    Ok(SeedOutcome {
        instance_id: stored_id,
        inserted_rows,
    })
}

/// Return the highest applied migration version, or zero if none is applied.
pub async fn schema_version(pool: &SqlitePool) -> Result<i64> {
    let version = sqlx::query_scalar::<_, i64>(
        "SELECT COALESCE(MAX(version), 0) FROM _sqlx_migrations WHERE success = 1",
    )
    .fetch_one(pool)
    .await
    .context("could not read the schema version")?;
    Ok(version)
}

/// Return public metadata for the API. This includes the instance identifier,
/// which is a random opaque value and never a secret.
pub async fn metadata(pool: &SqlitePool) -> Result<DbMetadata> {
    let instance_id =
        sqlx::query_scalar::<_, String>("SELECT value FROM system_metadata WHERE key = ?1")
            .bind(INSTANCE_ID_KEY)
            .fetch_optional(pool)
            .await
            .context("could not read the instance identifier")?
            .ok_or_else(|| anyhow::anyhow!("instance_id is missing; run the seed command"))?;

    let schema_version = schema_version(pool).await?;

    Ok(DbMetadata {
        instance_id,
        schema_version,
    })
}

/// Check that the server may start. The database must be migrated and seeded.
pub async fn require_initialized(pool: &SqlitePool) -> Result<()> {
    let version = schema_version(pool).await.map_err(|_| {
        anyhow::anyhow!("the database is not migrated; run `agent-os-server migrate`")
    })?;
    if version < 1 {
        bail!("the database has no applied migrations; run `agent-os-server migrate`");
    }

    let instance =
        sqlx::query_scalar::<_, String>("SELECT value FROM system_metadata WHERE key = ?1")
            .bind(INSTANCE_ID_KEY)
            .fetch_optional(pool)
            .await
            .context("could not read the instance identifier")?;

    if instance.is_none() {
        bail!("the database is not seeded; run `agent-os-server seed`");
    }
    Ok(())
}

/// Minimal database ping used by the readiness probe.
pub async fn probe(pool: &SqlitePool) -> Result<(), sqlx::Error> {
    sqlx::query_scalar::<_, i64>("SELECT 1")
        .fetch_one(pool)
        .await
        .map(|_| ())
}

#[cfg(test)]
mod tests {
    use super::*;

    async fn test_pool() -> (tempfile::TempDir, SqlitePool) {
        let dir = tempfile::tempdir().unwrap();
        let pool = connect(&dir.path().join("agent-os.db")).await.unwrap();
        migrate(&pool).await.unwrap();
        (dir, pool)
    }

    #[tokio::test]
    async fn migrations_apply_from_an_empty_database() {
        let (_dir, pool) = test_pool().await;
        assert_eq!(schema_version(&pool).await.unwrap(), 9);
        probe(&pool).await.unwrap();
    }

    #[tokio::test]
    async fn migrations_can_run_twice_without_changes() {
        let (dir, pool) = test_pool().await;
        drop(pool);

        let reopened = connect(&dir.path().join("agent-os.db")).await.unwrap();
        migrate(&reopened).await.unwrap();
        assert_eq!(schema_version(&reopened).await.unwrap(), 9);
    }

    #[tokio::test]
    async fn seed_is_idempotent_and_keeps_the_instance_id() {
        let (_dir, pool) = test_pool().await;

        let first = seed(&pool).await.unwrap();
        assert_eq!(first.inserted_rows, 3);
        assert!(!first.instance_id.is_empty());

        let second = seed(&pool).await.unwrap();
        assert_eq!(second.inserted_rows, 0);
        assert_eq!(second.instance_id, first.instance_id);

        let metadata = metadata(&pool).await.unwrap();
        assert_eq!(metadata.instance_id, first.instance_id);
        assert_eq!(metadata.schema_version, 9);
    }

    #[tokio::test]
    async fn require_initialized_rejects_an_unmigrated_database() {
        let dir = tempfile::tempdir().unwrap();
        let pool = connect(&dir.path().join("fresh.db")).await.unwrap();
        let error = require_initialized(&pool).await.unwrap_err();
        assert!(error.to_string().contains("not migrated"));
    }

    #[tokio::test]
    async fn require_initialized_rejects_an_unseeded_database() {
        let (_dir, pool) = test_pool().await;
        let error = require_initialized(&pool).await.unwrap_err();
        assert!(error.to_string().contains("not seeded"));
    }

    #[tokio::test]
    async fn require_initialized_accepts_a_migrated_and_seeded_database() {
        let (_dir, pool) = test_pool().await;
        seed(&pool).await.unwrap();
        require_initialized(&pool).await.unwrap();
    }
}
