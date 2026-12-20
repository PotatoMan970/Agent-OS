//! Agent OS local runner.
//!
//! The runner is paired to the owner's Agent OS server with a one-time code.
//! It connects outbound over WebSocket using its runner token, advertises
//! capabilities, and executes policy-approved, allowlisted commands with argv
//! only inside its own workspace. It never opens an inbound port.

use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::time::Duration;

use anyhow::{Context, Result, anyhow, bail};
use futures_util::{SinkExt, StreamExt};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use tokio::process::Command;
use tokio::sync::mpsc;
use tokio_tungstenite::tungstenite::Message;
use tokio_tungstenite::tungstenite::client::IntoClientRequest;
use tokio_tungstenite::tungstenite::http::HeaderValue;

const VERSION: &str = env!("CARGO_PKG_VERSION");
const MAX_OUTPUT_BYTES: usize = 128 * 1024;
const ALLOWED_COMMANDS: &[&str] = &[
    "ls", "cat", "head", "tail", "wc", "grep", "find", "python3", "node", "cargo", "rustc", "git",
    "make",
];

const HELP: &str = "\
Agent OS local runner

Usage:
  agent-os-local-runner enroll <server_url> --code <pairing_code> [--name <device>]
  agent-os-local-runner run [--server <server_url>]
  agent-os-local-runner status
  agent-os-local-runner --help
  agent-os-local-runner --version

The pairing code is created in the Agent OS PWA (Settings -> Local runners).
Configured state is stored in AGENT_OS_RUNNER_DIR or ~/.agent-os-runner.
";

#[derive(Debug, Clone, Serialize, Deserialize)]
struct Config {
    server_url: String,
    runner_id: String,
    device_name: String,
    token: String,
    workspace: String,
}

fn runner_dir() -> PathBuf {
    std::env::var_os("AGENT_OS_RUNNER_DIR")
        .filter(|value| !value.is_empty())
        .map(PathBuf::from)
        .unwrap_or_else(|| {
            std::env::var_os("HOME")
                .map(PathBuf::from)
                .unwrap_or_else(|| PathBuf::from("."))
                .join(".agent-os-runner")
        })
}

fn config_path() -> PathBuf {
    runner_dir().join("config.json")
}

fn load_config() -> Result<Config> {
    let path = config_path();
    let raw = std::fs::read_to_string(&path)
        .with_context(|| format!("runner is not paired; missing {}", path.display()))?;
    serde_json::from_str(&raw).context("runner config is invalid")
}

fn save_config(config: &Config) -> Result<()> {
    let dir = runner_dir();
    std::fs::create_dir_all(&dir).with_context(|| format!("could not create {}", dir.display()))?;
    let path = config_path();
    let text = serde_json::to_string_pretty(config)?;
    std::fs::write(&path, text).with_context(|| format!("could not write {}", path.display()))?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let _ = std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o600));
    }
    Ok(())
}

fn normalize_server_url(raw: &str) -> Result<String> {
    let trimmed = raw.trim().trim_end_matches('/');
    let parsed = url::Url::parse(trimmed).map_err(|_| anyhow!("server URL is not valid"))?;
    if !matches!(parsed.scheme(), "http" | "https") {
        bail!("server URL must start with http:// or https://");
    }
    if parsed.host_str().is_none() {
        bail!("server URL must include a host");
    }
    Ok(trimmed.to_owned())
}

fn ws_url(server_url: &str) -> Result<String> {
    let mut parsed = url::Url::parse(server_url).map_err(|_| anyhow!("server URL is not valid"))?;
    let scheme = match parsed.scheme() {
        "https" => "wss",
        "http" => "ws",
        other => bail!("unsupported server scheme {other}"),
    };
    parsed
        .set_scheme(scheme)
        .map_err(|_| anyhow!("could not build WebSocket URL"))?;
    let base_path = parsed.path().trim_end_matches('/').to_owned();
    parsed.set_path(&format!("{base_path}/api/v1/runner/ws"));
    parsed.set_query(None);
    parsed.set_fragment(None);
    Ok(parsed.to_string())
}

fn default_device_name() -> String {
    std::env::var("HOSTNAME")
        .ok()
        .filter(|value| !value.trim().is_empty())
        .or_else(|| {
            std::fs::read_to_string("/etc/hostname")
                .ok()
                .map(|value| value.trim().to_owned())
                .filter(|value| !value.is_empty())
        })
        .unwrap_or_else(|| "local-runner".to_owned())
}

fn build_http_client() -> Result<reqwest::Client> {
    reqwest::Client::builder()
        .timeout(Duration::from_secs(30))
        .user_agent(format!("agent-os-local-runner/{VERSION}"))
        .build()
        .context("could not build HTTP client")
}

async fn enroll(args: &[String]) -> Result<()> {
    let server = args
        .first()
        .filter(|value| !value.starts_with("--"))
        .ok_or_else(|| anyhow!("usage: agent-os-local-runner enroll <server_url> --code <pairing_code> [--name <device>]"))?;
    let server_url = normalize_server_url(server)?;
    let mut code: Option<String> = None;
    let mut name = default_device_name();
    let mut index = 1;
    while index < args.len() {
        match args[index].as_str() {
            "--code" => {
                code = args.get(index + 1).cloned();
                index += 2;
            }
            "--name" => {
                if let Some(value) = args.get(index + 1).filter(|value| !value.trim().is_empty()) {
                    name = value.trim().chars().take(80).collect();
                }
                index += 2;
            }
            other => bail!("unknown enroll argument: {other}"),
        }
    }
    let code = code.ok_or_else(|| anyhow!("--code <pairing_code> is required"))?;
    let client = build_http_client()?;
    let response = client
        .post(format!("{server_url}/api/v1/runners/enroll"))
        .json(&json!({
            "code": code.trim(),
            "device_name": name,
            "capabilities": ["runner.exec"],
            "version": VERSION,
        }))
        .send()
        .await
        .context("could not reach the Agent OS server")?;
    let status = response.status();
    let body: Value = response.json().await.unwrap_or_else(|_| json!({}));
    if !status.is_success() {
        let message = body
            .pointer("/error/message")
            .and_then(Value::as_str)
            .unwrap_or("enrollment failed");
        bail!("{message} (HTTP {status})");
    }
    let runner_id = body
        .get("runner_id")
        .and_then(Value::as_str)
        .ok_or_else(|| anyhow!("server response did not include a runner id"))?
        .to_owned();
    let token = body
        .get("token")
        .and_then(Value::as_str)
        .ok_or_else(|| anyhow!("server response did not include a runner token"))?
        .to_owned();
    let workspace = runner_dir().join("workspace");
    std::fs::create_dir_all(&workspace)
        .with_context(|| format!("could not create workspace {}", workspace.display()))?;
    let config = Config {
        server_url,
        runner_id: runner_id.clone(),
        device_name: name.clone(),
        token,
        workspace: workspace.to_string_lossy().to_string(),
    };
    save_config(&config)?;
    println!(
        "{}",
        serde_json::to_string_pretty(&json!({
            "paired": true,
            "runner_id": runner_id,
            "device_name": name,
            "server_url": config.server_url,
            "workspace": config.workspace,
            "next": "agent-os-local-runner run",
        }))?
    );
    Ok(())
}

fn truncate_output(bytes: &[u8]) -> (String, bool) {
    if bytes.len() <= MAX_OUTPUT_BYTES {
        return (String::from_utf8_lossy(bytes).to_string(), false);
    }
    let mut end = MAX_OUTPUT_BYTES;
    while end > 0 && !std::str::from_utf8(&bytes[..end]).is_ok() {
        end -= 1;
    }
    (
        format!("{}…[truncated]", String::from_utf8_lossy(&bytes[..end])),
        true,
    )
}

fn validate_command(command: &str, args: &[String]) -> Result<(), String> {
    if !ALLOWED_COMMANDS.contains(&command) {
        return Err(format!(
            "command `{command}` is not in the runner allowlist"
        ));
    }
    for arg in args {
        if arg.len() > 2000
            || arg.contains('\0')
            || arg.contains('\n')
            || arg.contains('\r')
            || arg.starts_with('/')
            || arg.starts_with('\\')
            || arg.starts_with('~')
            || arg.split(['/', '\\']).any(|part| part == "..")
        {
            return Err("command arguments must be relative, single-line values".to_owned());
        }
    }
    Ok(())
}

async fn execute_command(
    command: &str,
    args: &[String],
    timeout_seconds: u64,
    workspace: &Path,
) -> Value {
    let started = std::time::Instant::now();
    if let Err(message) = validate_command(command, args) {
        return json!({"ok": false, "error": message});
    }
    if let Err(error) = std::fs::create_dir_all(workspace) {
        return json!({"ok": false, "error": format!("workspace is unavailable: {error}")});
    }
    let tmp = workspace.join(".tmp");
    let _ = std::fs::create_dir_all(&tmp);
    let path_env =
        std::env::var("PATH").unwrap_or_else(|_| "/usr/local/bin:/usr/bin:/bin".to_owned());
    let mut process = Command::new(command);
    process
        .args(args)
        .current_dir(workspace)
        .env_clear()
        .env("PATH", path_env)
        .env("HOME", workspace)
        .env("TMPDIR", &tmp)
        .env("AGENT_OS_RUNNER", VERSION)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true);
    let child = match process.spawn() {
        Ok(child) => child,
        Err(error) => {
            return json!({"ok": false, "error": format!("could not start command: {error}")});
        }
    };
    let timeout = Duration::from_secs(timeout_seconds.clamp(1, 120));
    match tokio::time::timeout(timeout, child.wait_with_output()).await {
        Ok(Ok(output)) => {
            let (stdout, out_truncated) = truncate_output(&output.stdout);
            let (stderr, err_truncated) = truncate_output(&output.stderr);
            json!({
                "ok": true,
                "result": {
                    "command": command,
                    "args": args,
                    "exit_code": output.status.code(),
                    "success": output.status.success(),
                    "stdout": stdout,
                    "stderr": stderr,
                    "truncated": out_truncated || err_truncated,
                    "duration_ms": started.elapsed().as_millis() as u64,
                    "workspace": workspace.to_string_lossy(),
                }
            })
        }
        Ok(Err(error)) => json!({"ok": false, "error": format!("command failed: {error}")}),
        Err(_) => json!({
            "ok": false,
            "error": format!("command timed out after {} seconds", timeout.as_secs())
        }),
    }
}

async fn handle_command_message(
    message: &Value,
    workspace: &Path,
    replies: &mpsc::UnboundedSender<Message>,
) {
    let Some(command) = message.get("command") else {
        return;
    };
    let Some(command_id) = command.get("id").and_then(Value::as_str) else {
        return;
    };
    let tool_id = command.get("tool_id").and_then(Value::as_str).unwrap_or("");
    let arguments = command
        .get("arguments")
        .cloned()
        .unwrap_or_else(|| json!({}));
    if tool_id != "runner.exec" {
        let _ = replies.send(Message::Text(
            json!({"type": "result", "command_id": command_id, "ok": false, "error": format!("unsupported tool `{tool_id}`")}).to_string().into(),
        ));
        return;
    }
    if let Some(expires_at) = command.get("expires_at").and_then(Value::as_str)
        && let Ok(parsed) = chrono::DateTime::parse_from_rfc3339(expires_at)
        && parsed.with_timezone(&chrono::Utc) <= chrono::Utc::now()
    {
        let _ = replies.send(Message::Text(
            json!({"type": "result", "command_id": command_id, "ok": false, "error": "command expired before execution"}).to_string().into(),
        ));
        return;
    }
    let Some(name) = arguments.get("command").and_then(Value::as_str) else {
        let _ = replies.send(Message::Text(
            json!({"type": "result", "command_id": command_id, "ok": false, "error": "missing command"}).to_string().into(),
        ));
        return;
    };
    let args: Vec<String> = arguments
        .get("args")
        .and_then(Value::as_array)
        .map(|items| {
            items
                .iter()
                .filter_map(|item| item.as_str().map(str::to_owned))
                .collect()
        })
        .unwrap_or_default();
    let timeout = arguments
        .get("timeout_seconds")
        .and_then(Value::as_u64)
        .unwrap_or(15);
    let outcome = execute_command(name, &args, timeout, workspace).await;
    let reply = if outcome.get("ok").and_then(Value::as_bool) == Some(true) {
        json!({"type": "result", "command_id": command_id, "ok": true, "result": outcome.get("result")})
    } else {
        json!({
            "type": "result",
            "command_id": command_id,
            "ok": false,
            "error": outcome.get("error").and_then(Value::as_str).unwrap_or("runner command failed"),
        })
    };
    let _ = replies.send(Message::Text(reply.to_string().into()));
}

async fn run_once(config: &Config) -> Result<RunOutcome> {
    let url = ws_url(&config.server_url)?;
    let mut request = url
        .as_str()
        .into_client_request()
        .map_err(|error| anyhow!("could not prepare WebSocket request: {error}"))?;
    request.headers_mut().insert(
        "Authorization",
        HeaderValue::from_str(&format!("Bearer {}", config.token))
            .map_err(|_| anyhow!("runner token is not valid in an HTTP header"))?,
    );
    request.headers_mut().insert(
        "User-Agent",
        HeaderValue::from_static("agent-os-local-runner"),
    );
    let (socket, _response) = tokio_tungstenite::connect_async(request)
        .await
        .context("could not connect to the Agent OS server")?;
    let (mut sink, mut stream) = socket.split();
    let (reply_tx, mut reply_rx) = mpsc::unbounded_channel::<Message>();
    sink.send(Message::Text(
        json!({
            "type": "hello",
            "version": VERSION,
            "capabilities": ["runner.exec"],
            "device_name": config.device_name,
        })
        .to_string()
        .into(),
    ))
    .await
    .context("could not send hello")?;
    eprintln!(
        "agent-os-local-runner: connected as {} ({})",
        config.device_name, config.runner_id
    );
    let workspace = PathBuf::from(&config.workspace);
    let mut ping = tokio::time::interval(Duration::from_secs(20));
    ping.tick().await;
    loop {
        tokio::select! {
            incoming = stream.next() => {
                match incoming {
                    Some(Ok(Message::Text(text))) => {
                        let Ok(message) = serde_json::from_str::<Value>(text.as_str()) else { continue };
                        match message.get("type").and_then(Value::as_str) {
                            Some("command") => {
                                let workspace = workspace.clone();
                                let replies = reply_tx.clone();
                                let owned = message.clone();
                                tokio::spawn(async move {
                                    handle_command_message(&owned, &workspace, &replies).await;
                                });
                            }
                            Some("revoked") => return Ok(RunOutcome::Revoked),
                            Some("ping") => {
                                let _ = reply_tx.send(Message::Text(json!({"type": "pong"}).to_string().into()));
                            }
                            _ => {}
                        }
                    }
                    Some(Ok(Message::Ping(payload))) => {
                        let _ = reply_tx.send(Message::Pong(payload));
                    }
                    Some(Ok(Message::Close(_))) | None => return Ok(RunOutcome::Disconnected),
                    Some(Ok(_)) => {}
                    Some(Err(error)) => return Err(anyhow!("runner socket error: {error}")),
                }
            }
            outgoing = reply_rx.recv() => {
                match outgoing {
                    Some(message) => {
                        if sink.send(message).await.is_err() {
                            return Ok(RunOutcome::Disconnected);
                        }
                    }
                    None => return Ok(RunOutcome::Disconnected),
                }
            }
            _ = ping.tick() => {
                if sink.send(Message::Ping(Vec::new().into())).await.is_err() {
                    return Ok(RunOutcome::Disconnected);
                }
            }
            _ = tokio::signal::ctrl_c() => {
                let _ = sink.send(Message::Close(None)).await;
                return Ok(RunOutcome::Interrupted);
            }
        }
    }
}

enum RunOutcome {
    Disconnected,
    Revoked,
    Interrupted,
}

async fn run(config: Config) -> Result<()> {
    let mut backoff = 2u64;
    loop {
        match run_once(&config).await {
            Ok(RunOutcome::Interrupted) => {
                eprintln!("agent-os-local-runner: stopped");
                return Ok(());
            }
            Ok(RunOutcome::Revoked) => {
                bail!("this runner was revoked by the owner; pair it again to reconnect");
            }
            Ok(RunOutcome::Disconnected) => {
                eprintln!("agent-os-local-runner: disconnected; reconnecting in {backoff}s");
            }
            Err(error) => {
                eprintln!("agent-os-local-runner: {error:#}; reconnecting in {backoff}s");
            }
        }
        tokio::time::sleep(Duration::from_secs(backoff)).await;
        backoff = (backoff * 2).min(30);
    }
}

fn status() -> Result<()> {
    let config = load_config()?;
    let masked = if config.token.len() > 8 {
        format!(
            "{}…{}",
            &config.token[..4],
            &config.token[config.token.len() - 4..]
        )
    } else {
        "****".to_owned()
    };
    println!(
        "{}",
        serde_json::to_string_pretty(&json!({
            "paired": true,
            "server_url": config.server_url,
            "runner_id": config.runner_id,
            "device_name": config.device_name,
            "workspace": config.workspace,
            "token": masked,
            "config_path": config_path(),
        }))?
    );
    Ok(())
}

#[tokio::main]
async fn main() {
    let _ = dotenvy::dotenv();
    let args: Vec<String> = std::env::args().skip(1).collect();
    let command = args.first().map(String::as_str).unwrap_or("help");
    let result = match command {
        "enroll" => enroll(&args[1..]).await,
        "run" => {
            async {
                let mut config = load_config()?;
                let mut index = 1;
                while index < args.len() {
                    if args[index] == "--server" {
                        let Some(server) = args.get(index + 1) else {
                            bail!("--server needs a URL");
                        };
                        config.server_url = normalize_server_url(server)?;
                        save_config(&config)?;
                        index += 2;
                    } else {
                        bail!("unknown run argument: {}", args[index]);
                    }
                }
                run(config).await
            }
            .await
        }
        "status" => status(),
        "help" | "--help" | "-h" => {
            print!("{HELP}");
            Ok(())
        }
        "version" | "--version" | "-V" => {
            println!("agent-os-local-runner {VERSION}");
            Ok(())
        }
        other => Err(anyhow!("unknown command: {other}\n\n{HELP}")),
    };
    if let Err(error) = result {
        eprintln!("agent-os-local-runner: {error:#}");
        std::process::exit(1);
    }
}
