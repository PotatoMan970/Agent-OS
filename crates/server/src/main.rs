//! Agent OS control plane binary.
//!
//! Commands:
//!   migrate  apply embedded database migrations
//!   seed     insert idempotent baseline rows
//!   serve    start the HTTP server; the database must already be prepared
//!   dev      migrate, seed, then serve; development environment only

use std::net::SocketAddr;
use std::path::Path;

use agent_os_server::config::{Config, Environment};
use agent_os_server::{AppState, app, backup, context_compression, db, logging, tools, worker};
use anyhow::{Context, Result, bail};
use tokio::net::TcpListener;

const HELP: &str = "\
Agent OS control plane (Phase 8)

Usage:
  agent-os-server <command>

Commands:
  dev              Migrate, seed, and serve with development checks. Development only.
  serve            Serve the API and built PWA. The database must be ready.
  migrate          Apply database migrations.
  seed             Insert idempotent baseline rows.
  restore <file>   Offline restore of a backup archive. Stop the server first.
  help             Show this message.
  version          Show the binary version.

Environment:
  AGENT_OS_ENV, AGENT_OS_BIND, AGENT_OS_DATA_DIR, AGENT_OS_WEB_DIR,
  AGENT_OS_ALLOWED_HOSTS, AGENT_OS_LOG, AGENT_OS_MASTER_KEY,
  AGENT_OS_CHROMIUM_PATH, AGENT_OS_SETUP_TOKEN (production first-run only)
";

#[tokio::main]
async fn main() {
    if let Err(error) = run().await {
        eprintln!("agent-os-server: {error:#}");
        std::process::exit(1);
    }
}

async fn run() -> Result<()> {
    let command = std::env::args()
        .nth(1)
        .unwrap_or_else(|| "serve".to_owned());

    if matches!(command.as_str(), "help" | "--help" | "-h") {
        print!("{HELP}");
        return Ok(());
    }
    if matches!(command.as_str(), "version" | "--version" | "-V") {
        println!("agent-os-server {}", env!("CARGO_PKG_VERSION"));
        return Ok(());
    }

    // A local .env file is optional. Real environment variables win when set.
    let _ = dotenvy::dotenv();

    let config = Config::from_env().context("configuration is invalid")?;
    logging::init(&config.log_filter).context("could not start logging")?;

    match command.as_str() {
        "migrate" => {
            let pool = db::connect(&config.database_path).await?;
            db::migrate(&pool).await.context("migration failed")?;
            let version = db::schema_version(&pool).await?;
            tracing::info!(
                schema_version = version,
                "database migrations are up to date"
            );
        }
        "seed" => {
            let pool = db::connect(&config.database_path).await?;
            db::require_initialized(&pool).await?;
            let outcome = db::seed(&pool).await?;
            tracing::info!(
                instance_id = %outcome.instance_id,
                inserted_rows = outcome.inserted_rows,
                "seed completed"
            );
        }
        "dev" => {
            if config.environment != Environment::Development {
                bail!("the `dev` command is allowed only when AGENT_OS_ENV=development");
            }
            let pool = db::connect(&config.database_path).await?;
            db::migrate(&pool).await.context("migration failed")?;
            let outcome = db::seed(&pool).await?;
            tracing::info!(
                instance_id = %outcome.instance_id,
                inserted_rows = outcome.inserted_rows,
                "development database is ready"
            );
            serve(config, pool).await?;
        }
        "serve" => {
            let pool = db::connect(&config.database_path).await?;
            db::require_initialized(&pool).await?;
            serve(config, pool).await?;
        }
        "restore" => {
            let archive = std::env::args()
                .nth(2)
                .context("restore needs an archive path: agent-os-server restore <file>")?;
            let report = backup::restore_offline(&config.data_dir, Path::new(&archive))?;
            println!("{}", serde_json::to_string_pretty(&report)?);
        }
        other => {
            eprintln!("unknown command: {other}\n");
            eprint!("{HELP}");
            std::process::exit(2);
        }
    }

    Ok(())
}

async fn serve(config: Config, pool: sqlx::SqlitePool) -> Result<()> {
    ensure_web_assets(&config.web_dir)?;
    tools::register_builtin_tools(&pool)
        .await
        .context("could not register the built-in tool catalog; run `make migrate`")?;

    let listener = TcpListener::bind(config.bind)
        .await
        .with_context(|| format!("could not bind to {}", config.bind))?;
    let address: SocketAddr = listener.local_addr()?;
    let compression = context_compression::start(&config, &pool).await;
    let proxy_url = compression.as_ref().map(|proxy| proxy.base_url.clone());
    let state = AppState::new(config, pool).with_context_proxy(proxy_url);
    let worker_handle = worker::spawn(state.clone());

    tracing::info!(
        address = %address,
        environment = state.config.environment.as_str(),
        version = env!("CARGO_PKG_VERSION"),
        "agent-os control plane is listening"
    );

    let served = axum::serve(listener, app(state))
        .with_graceful_shutdown(shutdown_signal())
        .await
        .context("HTTP server failed");
    worker_handle.abort();
    if let Some(proxy) = compression {
        proxy.shutdown().await;
    }
    served?;

    tracing::info!("agent-os control plane stopped");
    Ok(())
}

fn ensure_web_assets(web_dir: &Path) -> Result<()> {
    let index = web_dir.join("index.html");
    if !index.is_file() {
        bail!(
            "web assets are missing at {}. Run `make build-web` first.",
            index.display()
        );
    }
    Ok(())
}

async fn shutdown_signal() {
    let ctrl_c = async {
        if let Err(error) = tokio::signal::ctrl_c().await {
            tracing::error!(%error, "could not install Ctrl+C handler");
        }
    };

    #[cfg(unix)]
    let terminate = async {
        match tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate()) {
            Ok(mut signal) => {
                signal.recv().await;
            }
            Err(error) => {
                tracing::error!(%error, "could not install SIGTERM handler");
                std::future::pending::<()>().await;
            }
        }
    };

    #[cfg(not(unix))]
    let terminate = std::future::pending::<()>();

    tokio::select! {
        _ = ctrl_c => {},
        _ = terminate => {},
    }

    tracing::info!("shutdown signal received");
}
