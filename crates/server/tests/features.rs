//! End-to-end feature tests against the real router, real SQLite worker, and a
//! local mock OpenAI-compatible provider. No external network is used.

use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use futures_util::{SinkExt, StreamExt};

use agent_os_server::config::{Config, Environment};
use agent_os_server::{AppState, app, db, tools, worker};
use axum::Json;
use axum::Router;
use axum::body::Body;
use axum::extract::State;
use axum::http::{Method, Request, StatusCode, header};
use axum::response::IntoResponse;
use axum::routing::{get, post};
use hmac::{Hmac, Mac};
use serde_json::{Value, json};
use sha2::Sha256;
use tempfile::TempDir;
use tokio_tungstenite::tungstenite::Message;
use tokio_tungstenite::tungstenite::client::IntoClientRequest;
use tower::ServiceExt;

#[derive(Clone)]
struct MockState {
    calls: Arc<AtomicUsize>,
    /// When true, odd calls request a shell.exec tool; even calls answer.
    tool_mode: Arc<AtomicBool>,
    /// When true, odd calls request a runner.exec tool; even calls answer.
    runner_mode: Arc<AtomicBool>,
    /// When true, odd calls request an fs.write tool; even calls answer.
    write_mode: Arc<AtomicBool>,
    /// When true, return a slow SSE stream with thinking and answer chunks.
    stream_mode: Arc<AtomicBool>,
    /// Every model request body received by the mock, in order.
    requests: Arc<Mutex<Vec<Value>>>,
}

async fn mock_chat(
    State(state): State<MockState>,
    Json(body): Json<Value>,
) -> axum::response::Response {
    let call = state.calls.fetch_add(1, Ordering::SeqCst) + 1;
    state
        .requests
        .lock()
        .expect("requests lock")
        .push(body.clone());
    if state.stream_mode.load(Ordering::SeqCst) {
        let chunks = vec![
            "data: {\"choices\":[{\"delta\":{\"reasoning_content\":\"Thinking hard... \"},\"finish_reason\":null}]}\n\n".to_owned(),
            "data: {\"choices\":[{\"delta\":{\"content\":\"# Title\\n\\nHello **world**\"},\"finish_reason\":null}]}\n\n".to_owned(),
            "data: {\"choices\":[{\"delta\":{\"content\":\"!\"},\"finish_reason\":\"stop\"}]}\n\n".to_owned(),
            "data: [DONE]\n\n".to_owned(),
        ];
        let stream = futures_util::stream::iter(chunks).then(|chunk| async move {
            tokio::time::sleep(Duration::from_millis(140)).await;
            Ok::<String, std::io::Error>(chunk)
        });
        return axum::response::Response::builder()
            .status(StatusCode::OK)
            .header(header::CONTENT_TYPE, "text/event-stream")
            .body(Body::from_stream(stream))
            .expect("stream response");
    }
    if state.runner_mode.load(Ordering::SeqCst) && call % 2 == 1 {
        return Json(json!({
            "choices": [{
                "message": {
                    "role": "assistant",
                    "content": null,
                    "tool_calls": [{
                        "id": "call_runner_1",
                        "type": "function",
                        "function": {
                            "name": "runner__exec",
                            "arguments": "{\"command\":\"ls\",\"args\":[\".\"],\"timeout_seconds\":5}"
                        }
                    }]
                },
                "finish_reason": "tool_calls"
            }],
            "usage": {"prompt_tokens": 11, "completion_tokens": 4}
        }))
        .into_response();
    }
    if state.write_mode.load(Ordering::SeqCst) && call % 2 == 1 {
        return Json(json!({
            "choices": [{
                "message": {
                    "role": "assistant",
                    "content": null,
                    "tool_calls": [{
                        "id": "call_write_1",
                        "type": "function",
                        "function": {
                            "name": "fs__write",
                            "arguments": "{\"path\":\"notes/improvement.txt\",\"content\":\"self-edit works\"}"
                        }
                    }]
                },
                "finish_reason": "tool_calls"
            }],
            "usage": {"prompt_tokens": 11, "completion_tokens": 4}
        }))
        .into_response();
    }
    if state.tool_mode.load(Ordering::SeqCst) && call % 2 == 1 {
        return Json(json!({
            "choices": [{
                "message": {
                    "role": "assistant",
                    "content": null,
                    "tool_calls": [{
                        "id": "call_shell_1",
                        "type": "function",
                        "function": {
                            "name": "shell__exec",
                            "arguments": "{\"command\":\"ls\",\"args\":[\".\"],\"timeout_seconds\":5}"
                        }
                    }]
                },
                "finish_reason": "tool_calls"
            }],
            "usage": {"prompt_tokens": 11, "completion_tokens": 4}
        }))
        .into_response();
    }
    Json(json!({
        "choices": [{
            "message": {"role": "assistant", "content": "Mock final answer."},
            "finish_reason": "stop"
        }],
        "usage": {"prompt_tokens": 7, "completion_tokens": 3}
    }))
    .into_response()
}

async fn mock_models() -> impl IntoResponse {
    Json(json!({"data": [{"id": "mock-model", "context_window": 8192}]}))
}

struct Fixture {
    _dir: TempDir,
    router: Router,
    _pool: sqlx::SqlitePool,
    mock: MockState,
    mock_base: String,
    ws_base: String,
    worker: tokio::task::JoinHandle<()>,
    server: tokio::task::JoinHandle<()>,
}

impl Drop for Fixture {
    fn drop(&mut self) {
        self.worker.abort();
        self.server.abort();
    }
}

async fn fixture() -> Fixture {
    let mock_state = MockState {
        calls: Arc::new(AtomicUsize::new(0)),
        tool_mode: Arc::new(AtomicBool::new(false)),
        runner_mode: Arc::new(AtomicBool::new(false)),
        write_mode: Arc::new(AtomicBool::new(false)),
        stream_mode: Arc::new(AtomicBool::new(false)),
        requests: Arc::new(Mutex::new(Vec::new())),
    };
    let mock_app = Router::new()
        .route("/v1/chat/completions", post(mock_chat))
        .route("/v1/models", get(mock_models))
        .with_state(mock_state.clone());
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
        .await
        .expect("mock bind");
    let mock_addr = listener.local_addr().expect("mock addr");
    tokio::spawn(async move {
        let _ = axum::serve(listener, mock_app).await;
    });
    let mock_base = format!("http://{mock_addr}/v1");

    let dir = tempfile::tempdir().expect("temp dir");
    let web_dir = dir.path().join("web");
    std::fs::create_dir_all(&web_dir).expect("web dir");
    std::fs::write(
        web_dir.join("index.html"),
        "<!doctype html><html><body>test</body></html>",
    )
    .expect("index");
    let data_dir = dir.path().join("data");
    let source_dir = dir.path().join("source");
    std::fs::create_dir_all(&source_dir).expect("source dir");
    std::fs::write(source_dir.join("Cargo.toml"), "[workspace]\nmembers = []\n")
        .expect("source Cargo.toml");
    let config = Config {
        environment: Environment::Test,
        bind: "127.0.0.1:0".parse().expect("bind"),
        data_dir,
        database_path: dir.path().join("data").join("agent-os.db"),
        web_dir,
        allowed_hosts: vec!["localhost".to_owned(), "[::1]".to_owned()],
        log_filter: "error".to_owned(),
        master_key: [9u8; 32],
        chromium_path: None,
        self_edit_root: source_dir,
    };
    let pool = db::connect(&config.database_path).await.expect("connect");
    db::migrate(&pool).await.expect("migrate");
    db::seed(&pool).await.expect("seed");
    tools::register_builtin_tools(&pool).await.expect("tools");
    let state = AppState::new(config, pool.clone());
    let worker = worker::spawn(state.clone());
    let router = app(state);
    let ws_listener = tokio::net::TcpListener::bind("127.0.0.1:0")
        .await
        .expect("ws bind");
    let ws_addr = ws_listener.local_addr().expect("ws addr");
    let ws_router = router.clone();
    let server = tokio::spawn(async move {
        let _ = axum::serve(ws_listener, ws_router).await;
    });
    Fixture {
        _dir: dir,
        router,
        _pool: pool,
        mock: mock_state,
        mock_base,
        ws_base: format!("ws://{ws_addr}"),
        worker,
        server,
    }
}

fn build_request(
    method: Method,
    uri: &str,
    headers: &[(&str, String)],
    body: Option<&Value>,
) -> Request<Body> {
    let mut builder = Request::builder()
        .method(method)
        .uri(uri)
        .header(header::HOST, "localhost");
    for (name, value) in headers {
        builder = builder.header(*name, value);
    }
    match body {
        Some(value) => builder
            .header(header::CONTENT_TYPE, "application/json")
            .body(Body::from(value.to_string()))
            .expect("request"),
        None => builder.body(Body::empty()).expect("request"),
    }
}

async fn send(router: &Router, request: Request<Body>) -> axum::response::Response {
    router.clone().oneshot(request).await.expect("response")
}

async fn json_body(response: axum::response::Response) -> Value {
    let bytes = axum::body::to_bytes(response.into_body(), 4 * 1024 * 1024)
        .await
        .expect("body");
    serde_json::from_slice(&bytes).unwrap_or(Value::Null)
}

struct Owner {
    cookie: String,
    csrf: String,
}

async fn setup_owner(router: &Router) -> Owner {
    let response = send(
        router,
        build_request(
            Method::POST,
            "/api/v1/auth/setup",
            &[],
            Some(&json!({"password": "correct horse battery staple"})),
        ),
    )
    .await;
    assert_eq!(response.status(), StatusCode::OK, "setup status");
    let cookie = response
        .headers()
        .get(header::SET_COOKIE)
        .expect("set-cookie")
        .to_str()
        .expect("ascii")
        .split(';')
        .next()
        .expect("cookie pair")
        .to_owned();
    let body = json_body(response).await;
    let csrf = body["csrf_token"].as_str().expect("csrf token").to_owned();
    Owner { cookie, csrf }
}

async fn owner_api(
    router: &Router,
    owner: &Owner,
    method: Method,
    uri: &str,
    body: Option<&Value>,
) -> (StatusCode, Value) {
    let headers = vec![
        ("cookie", owner.cookie.clone()),
        ("x-csrf-token", owner.csrf.clone()),
    ];
    let response = send(router, build_request(method, uri, &headers, body)).await;
    let status = response.status();
    (status, json_body(response).await)
}

async fn poll_task(router: &Router, owner: &Owner, task_id: &str, want: &[&str]) -> Value {
    for _ in 0..160 {
        let (status, task) = owner_api(
            router,
            owner,
            Method::GET,
            &format!("/api/v1/tasks/{task_id}"),
            None,
        )
        .await;
        assert_eq!(status, StatusCode::OK, "task fetch: {task}");
        if let Some(state) = task["status"].as_str()
            && want.contains(&state)
        {
            return task;
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    panic!("task {task_id} did not reach {want:?}");
}

fn hmac_hex(secret: &str, body: &[u8]) -> String {
    let mut mac = Hmac::<Sha256>::new_from_slice(secret.as_bytes()).expect("hmac key");
    mac.update(body);
    hex::encode(mac.finalize().into_bytes())
}

#[tokio::test]
async fn owner_setup_gate_csrf_memory_and_provider_task() {
    let fx = fixture().await;

    // Private routes are closed before setup.
    let response = send(
        &fx.router,
        build_request(Method::GET, "/api/v1/dashboard", &[], None),
    )
    .await;
    assert_eq!(response.status(), StatusCode::UNAUTHORIZED);
    let body = json_body(response).await;
    assert_eq!(body["error"]["code"], "unauthenticated");

    // Public status reports an unconfigured instance.
    let response = send(
        &fx.router,
        build_request(Method::GET, "/api/v1/auth/status", &[], None),
    )
    .await;
    assert_eq!(response.status(), StatusCode::OK);
    let body = json_body(response).await;
    assert_eq!(body["configured"], false);

    let owner = setup_owner(&fx.router).await;

    // A second setup is a conflict.
    let response = send(
        &fx.router,
        build_request(
            Method::POST,
            "/api/v1/auth/setup",
            &[],
            Some(&json!({"password": "another long password"})),
        ),
    )
    .await;
    assert_eq!(response.status(), StatusCode::CONFLICT);

    // Auth status now reports an authenticated session and CSRF token.
    let response = send(
        &fx.router,
        build_request(
            Method::GET,
            "/api/v1/auth/status",
            &[("cookie", owner.cookie.clone())],
            None,
        ),
    )
    .await;
    let body = json_body(response).await;
    assert_eq!(body["configured"], true);
    assert_eq!(body["authenticated"], true);
    assert_eq!(body["csrf_token"], owner.csrf);

    // State-changing calls without CSRF fail closed.
    let response = send(
        &fx.router,
        build_request(
            Method::POST,
            "/api/v1/memory",
            &[("cookie", owner.cookie.clone())],
            Some(&json!({"title": "No token", "content": "should not save"})),
        ),
    )
    .await;
    assert_eq!(response.status(), StatusCode::FORBIDDEN);
    let body = json_body(response).await;
    assert_eq!(body["error"]["code"], "csrf_failed");

    // Memory save, FTS search, update and forget.
    let (status, memory) = owner_api(
        &fx.router,
        &owner,
        Method::POST,
        "/api/v1/memory",
        Some(&json!({"scope_type": "shared", "title": "Fruit note", "content": "The owner likes pineapple on pizza."})),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED, "memory create: {memory}");
    let memory_id = memory["memory"]["id"]
        .as_str()
        .expect("memory id")
        .to_owned();
    let (status, found) = owner_api(
        &fx.router,
        &owner,
        Method::GET,
        "/api/v1/memory/search?q=pineapple",
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(
        found["items"].as_array().map(Vec::len),
        Some(1),
        "FTS search: {found}"
    );
    let (status, _) = owner_api(
        &fx.router,
        &owner,
        Method::PATCH,
        &format!("/api/v1/memory/{memory_id}"),
        Some(&json!({"content": "The owner likes pineapple and mushrooms on pizza."})),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    let (status, _) = owner_api(
        &fx.router,
        &owner,
        Method::DELETE,
        &format!("/api/v1/memory/{memory_id}"),
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK);

    // Add a local OpenAI-compatible provider and refresh its catalog.
    let (status, provider) = owner_api(
        &fx.router,
        &owner,
        Method::POST,
        "/api/v1/providers",
        Some(&json!({
            "name": "Mock Local",
            "kind": "openai_compatible",
            "locality": "local",
            "base_url": fx.mock_base,
        })),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED, "provider create: {provider}");
    let provider_id = provider["provider"]["id"]
        .as_str()
        .expect("provider id")
        .to_owned();
    assert_eq!(provider["provider"]["has_credential"], false);
    let (status, refreshed) = owner_api(
        &fx.router,
        &owner,
        Method::POST,
        &format!("/api/v1/providers/{provider_id}/refresh"),
        Some(&json!({})),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "provider refresh: {refreshed}");
    assert_eq!(refreshed["ok"], true);
    assert_eq!(refreshed["model_count"], 1);

    // Create a task through the API. The worker runs it against the mock model.
    fx.mock.calls.store(0, Ordering::SeqCst);
    let (status, created) = owner_api(
        &fx.router,
        &owner,
        Method::POST,
        "/api/v1/tasks",
        Some(&json!({"title": "Say hello", "description": "Answer with the mock final answer."})),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED, "task create: {created}");
    let task_id = created["task_id"].as_str().expect("task id").to_owned();
    let run_id = created["run_id"].as_str().expect("run id").to_owned();
    let task = poll_task(&fx.router, &owner, &task_id, &["completed", "failed"]).await;
    assert_eq!(task["status"], "completed", "task should complete: {task}");
    assert!(
        task["result"]
            .as_str()
            .unwrap_or_default()
            .contains("Mock final answer."),
        "task result: {task}"
    );

    // Run inspector exposes the transcript, usage, and tool calls.
    let (status, inspector) = owner_api(
        &fx.router,
        &owner,
        Method::GET,
        &format!("/api/v1/runs/{run_id}"),
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(inspector["run"]["status"], "completed");
    assert!(
        inspector["model_usage"]
            .as_array()
            .is_some_and(|items| !items.is_empty())
    );

    // Dashboard and audit chain are live.
    let (status, dashboard) =
        owner_api(&fx.router, &owner, Method::GET, "/api/v1/dashboard", None).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(dashboard["tasks"]["completed"], 1);
    assert_eq!(dashboard["audit"]["chain_ok"], true);
    let (_, audit) = owner_api(
        &fx.router,
        &owner,
        Method::GET,
        "/api/v1/audit?limit=20",
        None,
    )
    .await;
    assert_eq!(audit["chain_ok"], true);
    assert!(audit["total"].as_i64().unwrap_or(0) > 0);

    // Logout revokes the session.
    let (status, _) = owner_api(
        &fx.router,
        &owner,
        Method::POST,
        "/api/v1/auth/logout",
        Some(&json!({})),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    let response = send(
        &fx.router,
        build_request(
            Method::GET,
            "/api/v1/dashboard",
            &[("cookie", owner.cookie.clone())],
            None,
        ),
    )
    .await;
    assert_eq!(response.status(), StatusCode::UNAUTHORIZED);
}

#[tokio::test]
async fn approval_flow_webhook_hmac_and_backup_roundtrip() {
    let fx = fixture().await;
    let owner = setup_owner(&fx.router).await;

    let (status, provider) = owner_api(
        &fx.router,
        &owner,
        Method::POST,
        "/api/v1/providers",
        Some(&json!({
            "name": "Mock Local",
            "kind": "openai_compatible",
            "locality": "local",
            "base_url": fx.mock_base,
        })),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED, "provider create: {provider}");
    let provider_id = provider["provider"]["id"]
        .as_str()
        .expect("provider id")
        .to_owned();
    let (_, refreshed) = owner_api(
        &fx.router,
        &owner,
        Method::POST,
        &format!("/api/v1/providers/{provider_id}/refresh"),
        Some(&json!({})),
    )
    .await;
    assert_eq!(refreshed["ok"], true, "refresh: {refreshed}");

    // First model response asks for a critical shell.exec tool call.
    fx.mock.calls.store(0, Ordering::SeqCst);
    fx.mock.tool_mode.store(true, Ordering::SeqCst);
    let (status, created) = owner_api(
        &fx.router,
        &owner,
        Method::POST,
        "/api/v1/tasks",
        Some(&json!({"title": "Run approved command", "description": "List the workspace after approval."})),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED, "task create: {created}");
    let task_id = created["task_id"].as_str().expect("task id").to_owned();
    let run_id = created["run_id"].as_str().expect("run id").to_owned();

    // The run must park in approval, not execute the tool.
    let task = poll_task(
        &fx.router,
        &owner,
        &task_id,
        &["waiting_approval", "completed", "failed"],
    )
    .await;
    assert_eq!(
        task["status"], "waiting_approval",
        "task should wait for approval: {task}"
    );

    let (status, approvals) = owner_api(
        &fx.router,
        &owner,
        Method::GET,
        "/api/v1/approvals?status=pending",
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    let pending = approvals["items"].as_array().expect("approval items");
    assert_eq!(pending.len(), 1, "one pending approval: {approvals}");
    let approval = &pending[0];
    assert_eq!(approval["action"]["tool_id"], "shell.exec");
    assert!(
        approval["risk_score"].as_i64().unwrap_or(0) > 84,
        "critical risk score: {approval}"
    );
    let approval_id = approval["id"].as_str().expect("approval id").to_owned();

    // Approve the exact action. The worker resumes the run and finishes.
    let (status, decided) = owner_api(
        &fx.router,
        &owner,
        Method::POST,
        &format!("/api/v1/approvals/{approval_id}/approve"),
        Some(&json!({"note": "approved in test"})),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "approve: {decided}");
    assert_eq!(decided["approval"]["status"], "approved");

    let task = poll_task(&fx.router, &owner, &task_id, &["completed", "failed"]).await;
    assert_eq!(task["status"], "completed", "task after approval: {task}");
    assert!(
        task["result"]
            .as_str()
            .unwrap_or_default()
            .contains("Mock final answer."),
        "task result after approval: {task}"
    );
    let (_, inspector) = owner_api(
        &fx.router,
        &owner,
        Method::GET,
        &format!("/api/v1/runs/{run_id}"),
        None,
    )
    .await;
    let calls = inspector["tool_calls"].as_array().expect("tool calls");
    assert_eq!(calls.len(), 1, "one tool call: {inspector}");
    assert_eq!(calls[0]["status"], "executed", "tool call: {calls:?}");
    assert!(
        calls[0]["result"].to_string().contains("exit_code"),
        "tool result: {calls:?}"
    );

    // Approvals are single use: deciding again is a conflict.
    let (status, _) = owner_api(
        &fx.router,
        &owner,
        Method::POST,
        &format!("/api/v1/approvals/{approval_id}/approve"),
        Some(&json!({})),
    )
    .await;
    assert_eq!(status, StatusCode::CONFLICT);

    // Webhook job: create, verify signature, trigger, complete.
    let (status, job) = owner_api(
        &fx.router,
        &owner,
        Method::POST,
        "/api/v1/jobs",
        Some(&json!({
            "name": "Webhook test job",
            "kind": "agent",
            "definition": {"prompt": "Summarize the webhook payload."},
            "trigger_type": "webhook",
            "enabled": true
        })),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED, "job create: {job}");
    let job_id = job["job"]["id"].as_str().expect("job id").to_owned();
    let secret = job["webhook_secret"]
        .as_str()
        .expect("webhook secret")
        .to_owned();
    assert!(secret.starts_with("whsec_"));

    let payload = br#"{"event":"ping","value":42}"#;
    let bad = send(
        &fx.router,
        Request::builder()
            .method(Method::POST)
            .uri(format!("/api/v1/hooks/{job_id}"))
            .header(header::HOST, "localhost")
            .header(header::CONTENT_TYPE, "application/json")
            .header("x-agent-os-signature", "sha256=deadbeef")
            .body(Body::from(payload.as_slice()))
            .expect("request"),
    )
    .await;
    assert_eq!(bad.status(), StatusCode::FORBIDDEN);
    assert_eq!(json_body(bad).await["error"]["code"], "invalid_signature");

    fx.mock.tool_mode.store(false, Ordering::SeqCst);
    fx.mock.calls.store(0, Ordering::SeqCst);
    let signature = format!("sha256={}", hmac_hex(&secret, payload));
    let good = send(
        &fx.router,
        Request::builder()
            .method(Method::POST)
            .uri(format!("/api/v1/hooks/{job_id}"))
            .header(header::HOST, "localhost")
            .header(header::CONTENT_TYPE, "application/json")
            .header("x-agent-os-signature", signature)
            .header("x-agent-os-event-id", "evt_test_1")
            .body(Body::from(payload.as_slice()))
            .expect("request"),
    )
    .await;
    assert_eq!(
        good.status(),
        StatusCode::OK,
        "webhook accept: {:?}",
        good.status()
    );
    let accepted = json_body(good).await;
    assert_eq!(accepted["accepted"], true, "webhook response: {accepted}");

    let mut completed = false;
    for _ in 0..160 {
        let (_, runs) = owner_api(
            &fx.router,
            &owner,
            Method::GET,
            &format!("/api/v1/jobs/{job_id}/runs"),
            None,
        )
        .await;
        if runs["items"]
            .as_array()
            .is_some_and(|items| items.iter().any(|run| run["status"] == "completed"))
        {
            completed = true;
            break;
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    assert!(completed, "webhook job run should complete");

    // Backup create, verify, and download without exposing secrets in chat.
    let (status, backup) = owner_api(
        &fx.router,
        &owner,
        Method::POST,
        "/api/v1/backups",
        Some(&json!({})),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED, "backup create: {backup}");
    let filename = backup["filename"]
        .as_str()
        .expect("backup filename")
        .to_owned();
    let (status, verified) = owner_api(
        &fx.router,
        &owner,
        Method::POST,
        "/api/v1/backups/verify",
        Some(&json!({"filename": filename})),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(verified["valid"], true, "backup verify: {verified}");
    assert_eq!(
        verified["checksum_matches"], true,
        "backup checksum: {verified}"
    );
    let (status, list) = owner_api(&fx.router, &owner, Method::GET, "/api/v1/backups", None).await;
    assert_eq!(status, StatusCode::OK);
    assert!(
        list["items"]
            .as_array()
            .is_some_and(|items| items.iter().any(|item| item["filename"] == filename))
    );
}

#[tokio::test]
async fn runner_exec_is_policy_approved_dispatched_over_websocket_and_returns_result() {
    let fx = fixture().await;
    let owner = setup_owner(&fx.router).await;

    let (status, provider) = owner_api(
        &fx.router,
        &owner,
        Method::POST,
        "/api/v1/providers",
        Some(&json!({
            "name": "Mock Local",
            "kind": "openai_compatible",
            "locality": "local",
            "base_url": fx.mock_base,
        })),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED, "provider: {provider}");
    let provider_id = provider["provider"]["id"]
        .as_str()
        .expect("provider id")
        .to_owned();
    let (_, refreshed) = owner_api(
        &fx.router,
        &owner,
        Method::POST,
        &format!("/api/v1/providers/{provider_id}/refresh"),
        Some(&json!({})),
    )
    .await;
    assert_eq!(refreshed["ok"], true, "refresh: {refreshed}");

    // Owner creates a one-time pairing code; the runner enrolls with it.
    let (status, pairing) = owner_api(
        &fx.router,
        &owner,
        Method::POST,
        "/api/v1/runners/pairing",
        Some(&json!({})),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "pairing: {pairing}");
    let code = pairing["code"].as_str().expect("pairing code").to_owned();
    let response = send(
        &fx.router,
        build_request(
            Method::POST,
            "/api/v1/runners/enroll",
            &[],
            Some(&json!({"code": code, "device_name": "test-runner", "capabilities": ["runner.exec"], "version": "test"})),
        ),
    )
    .await;
    assert_eq!(response.status(), StatusCode::CREATED, "enroll status");
    let enrolled = json_body(response).await;
    let token = enrolled["token"].as_str().expect("runner token").to_owned();

    let mut request = format!("{}/api/v1/runner/ws", fx.ws_base)
        .into_client_request()
        .expect("ws request");
    request
        .headers_mut()
        .insert("Host", "localhost".parse().expect("host header"));
    request.headers_mut().insert(
        "Authorization",
        format!("Bearer {token}").parse().expect("auth header"),
    );
    let (mut socket, _) = tokio_tungstenite::connect_async(request)
        .await
        .expect("runner websocket connect");
    socket
        .send(Message::Text(
            json!({"type": "hello", "capabilities": ["runner.exec"], "version": "test"})
                .to_string()
                .into(),
        ))
        .await
        .expect("hello send");

    fx.mock.calls.store(0, Ordering::SeqCst);
    fx.mock.runner_mode.store(true, Ordering::SeqCst);
    let (status, created) = owner_api(
        &fx.router,
        &owner,
        Method::POST,
        "/api/v1/tasks",
        Some(&json!({"title": "Run on local runner", "description": "Use the paired runner after approval."})),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED, "task create: {created}");
    let task_id = created["task_id"].as_str().expect("task id").to_owned();
    let run_id = created["run_id"].as_str().expect("run id").to_owned();

    let task = poll_task(
        &fx.router,
        &owner,
        &task_id,
        &["waiting_approval", "completed", "failed"],
    )
    .await;
    assert_eq!(
        task["status"], "waiting_approval",
        "runner command must await approval: {task}"
    );
    let (_, approvals) = owner_api(
        &fx.router,
        &owner,
        Method::GET,
        "/api/v1/approvals?status=pending",
        None,
    )
    .await;
    let approval = approvals["items"]
        .as_array()
        .and_then(|items| {
            items
                .iter()
                .find(|item| item["action"]["tool_id"] == "runner.exec")
        })
        .expect("pending runner approval")
        .clone();
    let approval_id = approval["id"].as_str().expect("approval id").to_owned();
    let (status, _) = owner_api(
        &fx.router,
        &owner,
        Method::POST,
        &format!("/api/v1/approvals/{approval_id}/approve"),
        Some(&json!({"note": "runner test"})),
    )
    .await;
    assert_eq!(status, StatusCode::OK);

    // The server pushes the exact command to the outbound runner socket.
    let command = tokio::time::timeout(Duration::from_secs(15), async {
        loop {
            match socket.next().await {
                Some(Ok(Message::Text(text))) => {
                    let message: Value = serde_json::from_str(text.as_str()).unwrap_or(Value::Null);
                    if message["type"] == "command" {
                        return message;
                    }
                }
                Some(Ok(_)) => {}
                other => panic!("runner socket closed or failed: {other:?}"),
            }
        }
    })
    .await
    .expect("runner command delivery timed out");
    assert_eq!(command["command"]["tool_id"], "runner.exec");
    assert_eq!(command["command"]["arguments"]["command"], "ls");
    let command_id = command["command"]["id"]
        .as_str()
        .expect("command id")
        .to_owned();
    socket
        .send(Message::Text(
            json!({
                "type": "result",
                "command_id": command_id,
                "ok": true,
                "result": {"command": "ls", "args": ["."], "exit_code": 0, "success": true, "stdout": "workspace\n", "stderr": "", "truncated": false}
            })
            .to_string()
            .into(),
        ))
        .await
        .expect("runner result send");

    let task = poll_task(&fx.router, &owner, &task_id, &["completed", "failed"]).await;
    assert_eq!(
        task["status"], "completed",
        "task after runner result: {task}"
    );
    let (_, inspector) = owner_api(
        &fx.router,
        &owner,
        Method::GET,
        &format!("/api/v1/runs/{run_id}"),
        None,
    )
    .await;
    let calls = inspector["tool_calls"].as_array().expect("tool calls");
    assert_eq!(calls.len(), 1, "one runner tool call: {inspector}");
    assert!(
        calls[0]["result"].to_string().contains("workspace"),
        "runner result in tool call: {calls:?}"
    );
}

#[tokio::test]
async fn offline_restore_validates_and_swaps_a_real_backup() {
    let fx = fixture().await;
    let owner = setup_owner(&fx.router).await;
    let data_dir = fx._dir.path().join("data");
    let (status, backup) = owner_api(
        &fx.router,
        &owner,
        Method::POST,
        "/api/v1/backups",
        Some(&json!({})),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED, "backup: {backup}");
    let filename = backup["filename"]
        .as_str()
        .expect("backup filename")
        .to_owned();
    let archive = data_dir.join("backups").join(&filename);
    assert!(
        archive.is_file(),
        "archive should exist at {}",
        archive.display()
    );

    // Offline restore: stop the worker, close the pool, then restore from disk.
    fx.worker.abort();
    fx._pool.close().await;
    let restore_dir = data_dir.clone();
    let report = tokio::task::spawn_blocking(move || {
        agent_os_server::backup::restore_offline(&restore_dir, &archive)
    })
    .await
    .expect("restore task")
    .expect("restore should succeed");
    assert_eq!(report["restored"], true, "restore report: {report}");
    assert_eq!(report["schema_version"], 9);
    assert!(std::path::Path::new(report["pre_restore_dir"].as_str().unwrap_or_default()).is_dir());

    // The restored database has the owner and schema.
    let pool = db::connect(&data_dir.join("agent-os.db"))
        .await
        .expect("connect restored");
    let owner_count: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM owner")
        .fetch_one(&pool)
        .await
        .expect("owner count");
    assert_eq!(owner_count, 1);
    pool.close().await;

    // A corrupt archive is rejected before it can touch live data.
    let corrupt = data_dir.join("corrupt.tar.gz");
    std::fs::write(&corrupt, b"not a tar archive").expect("write corrupt archive");
    let restore_dir = data_dir.clone();
    let failed = tokio::task::spawn_blocking(move || {
        agent_os_server::backup::restore_offline(&restore_dir, &corrupt)
    })
    .await
    .expect("restore task");
    assert!(failed.is_err(), "corrupt archive must be rejected");
}

#[tokio::test]
async fn agent_icons_are_generated_editable_and_chat_filters_by_agent() {
    let fx = fixture().await;
    let owner = setup_owner(&fx.router).await;

    let (status, agents) = owner_api(&fx.router, &owner, Method::GET, "/api/v1/agents", None).await;
    assert_eq!(status, StatusCode::OK, "agents: {agents}");
    let main = agents["items"]
        .as_array()
        .and_then(|items| items.iter().find(|agent| agent["is_main"] == true))
        .expect("main agent")
        .clone();
    let main_id = main["id"].as_str().expect("main id").to_owned();
    assert_eq!(main["pinned"], true, "main agent is pinned by default");
    assert!(
        main["icon"]["hue"].is_number(),
        "generated icon sliders: {main}"
    );

    let (status, created) = owner_api(
        &fx.router,
        &owner,
        Method::POST,
        "/api/v1/agents",
        Some(&json!({"name": "Icon Tester", "instructions": "Be playful and helpful.", "status": "active"})),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED, "create agent: {created}");
    let agent = created["agent"].clone();
    let agent_id = agent["id"].as_str().expect("agent id").to_owned();
    assert_eq!(agent["pinned"], false);
    assert!(
        agent["icon"]["hue"].is_number(),
        "new agent has an icon: {agent}"
    );

    // Rename, pin, and edit the icon sliders. Values are clamped by the server.
    let (status, updated) = owner_api(
        &fx.router,
        &owner,
        Method::PATCH,
        &format!("/api/v1/agents/{agent_id}/appearance"),
        Some(&json!({
            "name": "Sparky",
            "pinned": true,
            "icon": {"hue": 999, "accent": 120, "spikes": 9, "hex": 30, "lumpy": 40, "smile": 22}
        })),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "appearance update: {updated}");
    let updated = updated["agent"].clone();
    assert_eq!(updated["name"], "Sparky");
    assert_eq!(updated["pinned"], true);
    assert_eq!(
        updated["icon"]["hue"].as_f64(),
        Some(360.0),
        "hue is clamped"
    );
    assert_eq!(updated["icon"]["spikes"].as_f64(), Some(9.0));

    // Agent chat history is the task list filtered by assigned agent.
    let (status, task) = owner_api(
        &fx.router,
        &owner,
        Method::POST,
        "/api/v1/tasks",
        Some(&json!({"agent_id": agent_id, "title": "Hello Sparky", "description": "Say hello."})),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED, "chat task: {task}");
    let task_id = task["task_id"].as_str().expect("task id").to_owned();
    let (_, agent_tasks) = owner_api(
        &fx.router,
        &owner,
        Method::GET,
        &format!("/api/v1/tasks?agent_id={agent_id}&limit=20"),
        None,
    )
    .await;
    assert!(
        agent_tasks["items"]
            .as_array()
            .is_some_and(|items| items.iter().any(|item| item["id"] == task_id))
    );
    let (_, main_tasks) = owner_api(
        &fx.router,
        &owner,
        Method::GET,
        &format!("/api/v1/tasks?agent_id={main_id}&limit=20"),
        None,
    )
    .await;
    assert!(
        main_tasks["items"]
            .as_array()
            .is_some_and(|items| items.iter().all(|item| item["id"] != task_id))
    );
}

#[tokio::test]
async fn agents_can_be_deleted_but_the_main_agent_is_protected() {
    let fx = fixture().await;
    let owner = setup_owner(&fx.router).await;
    let (_, agents) = owner_api(&fx.router, &owner, Method::GET, "/api/v1/agents", None).await;
    let main_id = agents["items"]
        .as_array()
        .and_then(|items| items.iter().find(|agent| agent["is_main"] == true))
        .and_then(|agent| agent["id"].as_str())
        .expect("main agent")
        .to_owned();
    let (status, created) = owner_api(
        &fx.router,
        &owner,
        Method::POST,
        "/api/v1/agents",
        Some(&json!({"name": "Temporary Bot", "instructions": "Short lived helper.", "status": "active"})),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED, "create agent: {created}");
    let agent_id = created["agent"]["id"]
        .as_str()
        .expect("agent id")
        .to_owned();

    let (status, deleted) = owner_api(
        &fx.router,
        &owner,
        Method::DELETE,
        &format!("/api/v1/agents/{agent_id}"),
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK, "delete agent: {deleted}");
    assert_eq!(deleted["ok"], true);
    let (_, agents_after) =
        owner_api(&fx.router, &owner, Method::GET, "/api/v1/agents", None).await;
    assert!(
        agents_after["items"]
            .as_array()
            .is_some_and(|items| items.iter().all(|item| item["id"] != agent_id))
    );
    let (status, _) = owner_api(
        &fx.router,
        &owner,
        Method::GET,
        &format!("/api/v1/agents/{agent_id}"),
        None,
    )
    .await;
    assert_eq!(status, StatusCode::NOT_FOUND);
    let (status, body) = owner_api(
        &fx.router,
        &owner,
        Method::DELETE,
        &format!("/api/v1/agents/{main_id}"),
        None,
    )
    .await;
    assert_eq!(
        status,
        StatusCode::CONFLICT,
        "main agent is protected: {body}"
    );
}

#[tokio::test]
async fn risky_mode_auto_approves_critical_tool_calls() {
    let fx = fixture().await;
    let owner = setup_owner(&fx.router).await;
    let (status, provider) = owner_api(
        &fx.router,
        &owner,
        Method::POST,
        "/api/v1/providers",
        Some(&json!({
            "name": "Mock Local",
            "kind": "openai_compatible",
            "locality": "local",
            "base_url": fx.mock_base,
        })),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED, "provider: {provider}");
    let provider_id = provider["provider"]["id"]
        .as_str()
        .expect("provider id")
        .to_owned();
    let (_, refreshed) = owner_api(
        &fx.router,
        &owner,
        Method::POST,
        &format!("/api/v1/providers/{provider_id}/refresh"),
        Some(&json!({})),
    )
    .await;
    assert_eq!(refreshed["ok"], true, "refresh: {refreshed}");

    let (status, settings) = owner_api(
        &fx.router,
        &owner,
        Method::PATCH,
        "/api/v1/settings",
        Some(&json!({"risk": {"risky_mode": true}})),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "enable risky mode: {settings}");
    assert_eq!(settings["settings"]["risk"]["risky_mode"], true);

    fx.mock.calls.store(0, Ordering::SeqCst);
    fx.mock.tool_mode.store(true, Ordering::SeqCst);
    let (status, created) = owner_api(
        &fx.router,
        &owner,
        Method::POST,
        "/api/v1/tasks",
        Some(&json!({"title": "Risky shell", "description": "Run the shell tool without asking."})),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED, "task create: {created}");
    let task_id = created["task_id"].as_str().expect("task id").to_owned();
    let run_id = created["run_id"].as_str().expect("run id").to_owned();

    let task = poll_task(
        &fx.router,
        &owner,
        &task_id,
        &["completed", "failed", "waiting_approval"],
    )
    .await;
    assert_eq!(task["status"], "completed", "task should auto-run: {task}");
    let (_, approvals) = owner_api(
        &fx.router,
        &owner,
        Method::GET,
        "/api/v1/approvals?status=pending",
        None,
    )
    .await;
    assert_eq!(
        approvals["items"].as_array().map(Vec::len),
        Some(0),
        "no pending approval: {approvals}"
    );
    let (_, inspector) = owner_api(
        &fx.router,
        &owner,
        Method::GET,
        &format!("/api/v1/runs/{run_id}"),
        None,
    )
    .await;
    let calls = inspector["tool_calls"].as_array().expect("tool calls");
    assert_eq!(calls.len(), 1, "one tool call: {inspector}");
    assert_eq!(calls[0]["status"], "executed");
    assert_eq!(calls[0]["policy"]["decision"], "allow");
    assert!(
        calls[0]["policy"]["reason_codes"]
            .to_string()
            .contains("risky_mode_auto_approved"),
        "policy records risky mode: {calls:?}"
    );
}

#[tokio::test]
async fn self_edit_writes_always_wait_for_owner_even_in_risky_mode() {
    let fx = fixture().await;
    let owner = setup_owner(&fx.router).await;
    let (status, provider) = owner_api(
        &fx.router,
        &owner,
        Method::POST,
        "/api/v1/providers",
        Some(&json!({
            "name": "Mock Local",
            "kind": "openai_compatible",
            "locality": "local",
            "base_url": fx.mock_base,
        })),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED, "provider: {provider}");
    let provider_id = provider["provider"]["id"]
        .as_str()
        .expect("provider id")
        .to_owned();
    let (_, refreshed) = owner_api(
        &fx.router,
        &owner,
        Method::POST,
        &format!("/api/v1/providers/{provider_id}/refresh"),
        Some(&json!({})),
    )
    .await;
    assert_eq!(refreshed["ok"], true, "refresh: {refreshed}");

    // Risk mode must not skip the self-edit approval gate.
    let (status, _) = owner_api(
        &fx.router,
        &owner,
        Method::PATCH,
        "/api/v1/settings",
        Some(&json!({"risk": {"risky_mode": true}})),
    )
    .await;
    assert_eq!(status, StatusCode::OK);

    fx.mock.calls.store(0, Ordering::SeqCst);
    fx.mock.write_mode.store(true, Ordering::SeqCst);
    let (status, created) = owner_api(
        &fx.router,
        &owner,
        Method::POST,
        "/api/v1/tasks",
        Some(&json!({
            "title": "Self improve",
            "description": "Write a note in the Agent OS source tree.",
            "self_edit": true
        })),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED, "task create: {created}");
    let task_id = created["task_id"].as_str().expect("task id").to_owned();
    let run_id = created["run_id"].as_str().expect("run id").to_owned();

    let task = poll_task(
        &fx.router,
        &owner,
        &task_id,
        &["waiting_approval", "completed", "failed"],
    )
    .await;
    assert_eq!(
        task["status"], "waiting_approval",
        "self-edit must wait: {task}"
    );

    let (_, approvals) = owner_api(
        &fx.router,
        &owner,
        Method::GET,
        "/api/v1/approvals?status=pending",
        None,
    )
    .await;
    let pending = approvals["items"].as_array().expect("approvals");
    assert_eq!(pending.len(), 1, "one pending approval: {approvals}");
    let approval = &pending[0];
    assert_eq!(approval["action"]["tool_id"], "fs.write");
    assert!(
        approval["summary"]
            .as_str()
            .unwrap_or("")
            .starts_with("Self-edit:"),
        "summary marks self-edit: {approval}"
    );
    assert!(
        approval["reason_codes"]
            .to_string()
            .contains("self_edit_requires_owner_approval"),
        "reason marks self-edit: {approval}"
    );
    let approval_id = approval["id"].as_str().expect("approval id").to_owned();

    // Wait for the worker tick that sweeps approvals while risky mode is on.
    tokio::time::sleep(Duration::from_millis(900)).await;
    let (_, approvals) = owner_api(
        &fx.router,
        &owner,
        Method::GET,
        "/api/v1/approvals?status=pending",
        None,
    )
    .await;
    assert_eq!(
        approvals["items"].as_array().map(Vec::len),
        Some(1),
        "risky mode must leave self-edit approval pending: {approvals}"
    );
    let target = fx._dir.path().join("source/notes/improvement.txt");
    assert!(
        !target.exists(),
        "file must not exist before owner approval"
    );

    let (status, decided) = owner_api(
        &fx.router,
        &owner,
        Method::POST,
        &format!("/api/v1/approvals/{approval_id}/approve"),
        Some(&json!({"note": "approved self-edit"})),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "approve: {decided}");
    let task = poll_task(&fx.router, &owner, &task_id, &["completed", "failed"]).await;
    assert_eq!(
        task["status"], "completed",
        "task after owner approval: {task}"
    );
    assert_eq!(
        std::fs::read_to_string(&target).expect("self-edit file written"),
        "self-edit works"
    );
    let (_, inspector) = owner_api(
        &fx.router,
        &owner,
        Method::GET,
        &format!("/api/v1/runs/{run_id}"),
        None,
    )
    .await;
    let calls = inspector["tool_calls"].as_array().expect("tool calls");
    assert_eq!(calls[0]["status"], "executed");
    assert_eq!(calls[0]["policy"]["constraints"]["self_edit"], true);
}

async fn setup_mock_provider(fx: &Fixture, owner: &Owner) -> (String, String) {
    let (status, provider) = owner_api(
        &fx.router,
        owner,
        Method::POST,
        "/api/v1/providers",
        Some(&json!({
            "name": "Mock Local",
            "kind": "openai_compatible",
            "locality": "local",
            "base_url": fx.mock_base,
        })),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED, "provider: {provider}");
    let provider_id = provider["provider"]["id"]
        .as_str()
        .expect("provider id")
        .to_owned();
    let (_, refreshed) = owner_api(
        &fx.router,
        owner,
        Method::POST,
        &format!("/api/v1/providers/{provider_id}/refresh"),
        Some(&json!({})),
    )
    .await;
    assert_eq!(refreshed["ok"], true, "refresh: {refreshed}");
    let (_, agents) = owner_api(&fx.router, owner, Method::GET, "/api/v1/agents", None).await;
    let main_id = agents["items"]
        .as_array()
        .and_then(|items| items.iter().find(|agent| agent["is_main"] == true))
        .and_then(|agent| agent["id"].as_str())
        .expect("main agent")
        .to_owned();
    (provider_id, main_id)
}

#[tokio::test]
async fn conversation_keeps_context_and_clear_resets_it() {
    let fx = fixture().await;
    let owner = setup_owner(&fx.router).await;
    let (_provider, main_id) = setup_mock_provider(&fx, &owner).await;
    fx.mock.calls.store(0, Ordering::SeqCst);
    fx.mock.tool_mode.store(false, Ordering::SeqCst);

    // First message.
    let (status, created) = owner_api(
        &fx.router,
        &owner,
        Method::POST,
        "/api/v1/tasks",
        Some(&json!({"agent_id": main_id, "title": "Name", "description": "Remember my name is Ada."})),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED, "task create: {created}");
    let task_id = created["task_id"].as_str().expect("task id").to_owned();
    let task = poll_task(&fx.router, &owner, &task_id, &["completed", "failed"]).await;
    assert_eq!(task["status"], "completed", "first task: {task}");

    // Second message must carry the first exchange into the model request.
    let (_, created) = owner_api(
        &fx.router,
        &owner,
        Method::POST,
        "/api/v1/tasks",
        Some(
            &json!({"agent_id": main_id, "title": "Follow up", "description": "What is my name?"}),
        ),
    )
    .await;
    let second_task = created["task_id"].as_str().expect("task id").to_owned();
    let task = poll_task(&fx.router, &owner, &second_task, &["completed", "failed"]).await;
    assert_eq!(task["status"], "completed", "second task: {task}");

    let requests = fx.mock.requests.lock().expect("requests").clone();
    assert!(
        requests.len() >= 2,
        "two model requests: {}",
        requests.len()
    );
    let messages = requests[1]["messages"].as_array().expect("messages");
    assert!(
        messages.iter().any(|message| message["role"] == "user"
            && message["content"]
                .as_str()
                .unwrap_or("")
                .contains("Remember my name is Ada.")),
        "history user message included: {messages:?}"
    );
    assert!(
        messages.iter().any(|message| message["role"] == "assistant"
            && message["content"]
                .as_str()
                .unwrap_or("")
                .contains("Mock final answer.")),
        "history assistant message included: {messages:?}"
    );
    assert!(
        messages.iter().any(|message| message["role"] == "user"
            && message["content"]
                .as_str()
                .unwrap_or("")
                .contains("What is my name?")),
        "new user message included: {messages:?}"
    );

    // The chat endpoint lists both messages.
    let (_, conversation) = owner_api(
        &fx.router,
        &owner,
        Method::GET,
        &format!("/api/v1/agents/{main_id}/conversation"),
        None,
    )
    .await;
    assert_eq!(
        conversation["items"].as_array().map(Vec::len),
        Some(2),
        "conversation: {conversation}"
    );

    // Clear hides the chat and stops future messages from seeing it.
    let (status, cleared) = owner_api(
        &fx.router,
        &owner,
        Method::DELETE,
        &format!("/api/v1/agents/{main_id}/conversation"),
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK, "clear conversation: {cleared}");
    let (_, conversation) = owner_api(
        &fx.router,
        &owner,
        Method::GET,
        &format!("/api/v1/agents/{main_id}/conversation"),
        None,
    )
    .await;
    assert_eq!(
        conversation["items"].as_array().map(Vec::len),
        Some(0),
        "cleared chat: {conversation}"
    );

    let (_, created) = owner_api(
        &fx.router,
        &owner,
        Method::POST,
        "/api/v1/tasks",
        Some(&json!({"agent_id": main_id, "title": "Fresh", "description": "After clear."})),
    )
    .await;
    let third_task = created["task_id"].as_str().expect("task id").to_owned();
    let task = poll_task(&fx.router, &owner, &third_task, &["completed", "failed"]).await;
    assert_eq!(task["status"], "completed", "third task: {task}");
    let requests = fx.mock.requests.lock().expect("requests").clone();
    let messages = requests
        .last()
        .and_then(|body| body["messages"].as_array())
        .expect("messages");
    assert!(
        !messages.iter().any(|message| message["content"]
            .as_str()
            .unwrap_or("")
            .contains("Remember my name is Ada.")),
        "cleared history is not sent: {messages:?}"
    );
    assert!(
        !messages.iter().any(|message| message["content"]
            .as_str()
            .unwrap_or("")
            .contains("What is my name?")),
        "cleared follow-up is not sent: {messages:?}"
    );
    // Task history stays on the Tasks page.
    let (_, all_tasks) = owner_api(
        &fx.router,
        &owner,
        Method::GET,
        "/api/v1/tasks?limit=20",
        None,
    )
    .await;
    assert_eq!(
        all_tasks["items"].as_array().map(Vec::len),
        Some(3),
        "tasks history kept: {all_tasks}"
    );
}

#[tokio::test]
async fn streaming_updates_live_text_thinking_and_final_markdown() {
    let fx = fixture().await;
    let owner = setup_owner(&fx.router).await;
    let (_provider, main_id) = setup_mock_provider(&fx, &owner).await;
    fx.mock.calls.store(0, Ordering::SeqCst);
    fx.mock.tool_mode.store(false, Ordering::SeqCst);
    fx.mock.stream_mode.store(true, Ordering::SeqCst);

    let (status, created) = owner_api(
        &fx.router,
        &owner,
        Method::POST,
        "/api/v1/tasks",
        Some(&json!({"agent_id": main_id, "title": "Stream", "description": "Stream a markdown reply."})),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED, "task create: {created}");
    let task_id = created["task_id"].as_str().expect("task id").to_owned();

    // While the model is streaming, the chat endpoint exposes partial text.
    let mut saw_live = false;
    let mut seen = String::new();
    for _ in 0..80 {
        let (_, conversation) = owner_api(
            &fx.router,
            &owner,
            Method::GET,
            &format!("/api/v1/agents/{main_id}/conversation"),
            None,
        )
        .await;
        if let Some(item) = conversation["items"]
            .as_array()
            .and_then(|items| items.first())
        {
            seen = item.to_string();
            let status = item["status"].as_str().unwrap_or("");
            let live_content = item["live_content"].as_str().unwrap_or("");
            eprintln!(
                "POLL {status} live={} think={}",
                live_content.len(),
                item["live_thinking"].as_str().unwrap_or("").len()
            );
            let live_thinking = item["live_thinking"].as_str().unwrap_or("");
            if (status == "running" || status == "queued")
                && (live_content.contains("Hello") || live_thinking.contains("Thinking"))
            {
                saw_live = true;
                break;
            }
            if status == "completed" || status == "failed" {
                break;
            }
        }
        tokio::time::sleep(Duration::from_millis(40)).await;
    }
    assert!(
        saw_live,
        "live text or thinking visible before completion; last seen: {seen}"
    );

    let task = poll_task(&fx.router, &owner, &task_id, &["completed", "failed"]).await;
    assert_eq!(task["status"], "completed", "stream task: {task}");
    assert_eq!(task["result"], "# Title\n\nHello **world**!");
    assert_eq!(
        task["thinking"].as_str().map(str::trim),
        Some("Thinking hard...")
    );
    assert_eq!(task["live_content"], "");
    assert_eq!(task["live_thinking"], "");
}
