use agent_os_contracts::{ApiErrorResponse, HealthResponse, MetaResponse, ReadyResponse};
use agent_os_server::config::{Config, Environment};
use agent_os_server::{AppState, app, db};
use axum::Router;
use axum::body::Body;
use axum::http::{Method, Request, StatusCode, header};
use serde_json::Value;
use sqlx::SqlitePool;
use tempfile::TempDir;
use tower::ServiceExt;
use uuid::Uuid;

const INDEX_MARKER: &str = "agent-os-test-shell";

struct Fixture {
    _dir: TempDir,
    router: Router,
    pool: SqlitePool,
}

async fn fixture() -> Fixture {
    let dir = tempfile::tempdir().expect("temp dir");
    let web_dir = dir.path().join("web");
    std::fs::create_dir_all(&web_dir).expect("web dir");
    std::fs::write(
        web_dir.join("index.html"),
        format!("<!doctype html><html><body>{INDEX_MARKER}</body></html>"),
    )
    .expect("index");

    let data_dir = dir.path().join("data");
    let database_path = data_dir.join("agent-os.db");
    let config = Config {
        environment: Environment::Test,
        bind: "127.0.0.1:0".parse().expect("bind"),
        data_dir,
        database_path,
        web_dir,
        allowed_hosts: vec!["localhost".to_owned(), "[::1]".to_owned()],
        log_filter: "error".to_owned(),
        master_key: [7u8; 32],
        chromium_path: None,
        self_edit_root: dir.path().join("source"),
    };

    let pool = db::connect(&config.database_path).await.expect("connect");
    db::migrate(&pool).await.expect("migrate");
    db::seed(&pool).await.expect("seed");

    let router = app(AppState::new(config, pool.clone()));
    Fixture {
        _dir: dir,
        router,
        pool,
    }
}

fn request(method: Method, uri: &str, host: &str) -> Request<Body> {
    Request::builder()
        .method(method)
        .uri(uri)
        .header(header::HOST, host)
        .body(Body::empty())
        .expect("request")
}

async fn send(router: &Router, request: Request<Body>) -> axum::response::Response {
    router.clone().oneshot(request).await.expect("response")
}

async fn json_body<T: serde::de::DeserializeOwned>(response: axum::response::Response) -> T {
    let bytes = axum::body::to_bytes(response.into_body(), 1024 * 1024)
        .await
        .expect("body");
    serde_json::from_slice(&bytes).expect("json body")
}

fn header(response: &axum::response::Response, name: &str) -> String {
    response
        .headers()
        .get(name)
        .unwrap_or_else(|| panic!("missing header {name}"))
        .to_str()
        .expect("ascii header")
        .to_owned()
}

fn assert_common_security_headers(response: &axum::response::Response) {
    assert_eq!(header(response, "x-content-type-options"), "nosniff");
    assert_eq!(header(response, "x-frame-options"), "DENY");
    assert_eq!(header(response, "referrer-policy"), "no-referrer");
    let csp = header(response, "content-security-policy");
    assert!(csp.contains("default-src 'self'"));
    assert!(csp.contains("wasm-unsafe-eval"));
    assert!(csp.contains("frame-ancestors 'none'"));
    assert_eq!(
        header(response, "cross-origin-opener-policy"),
        "same-origin"
    );
}

#[tokio::test]
async fn liveness_reports_the_service_without_touching_storage() {
    let fixture = fixture().await;
    let response = send(
        &fixture.router,
        request(Method::GET, "/health/live", "localhost"),
    )
    .await;

    assert_eq!(response.status(), StatusCode::OK);
    assert_eq!(header(&response, "cache-control"), "no-store");
    assert_common_security_headers(&response);
    assert!(Uuid::parse_str(&header(&response, "x-request-id")).is_ok());

    let body: HealthResponse = json_body(response).await;
    assert_eq!(body.status, "ok");
    assert_eq!(body.service, "agent-os");
    assert_eq!(body.version, env!("CARGO_PKG_VERSION"));
}

#[tokio::test]
async fn readiness_reports_the_database_and_schema() {
    let fixture = fixture().await;
    let response = send(
        &fixture.router,
        request(Method::GET, "/health/ready", "localhost"),
    )
    .await;

    assert_eq!(response.status(), StatusCode::OK);
    let body: ReadyResponse = json_body(response).await;
    assert_eq!(body.status, "ready");
    assert_eq!(body.checks.database.status, "ok");
    assert_eq!(body.checks.database.schema_version, Some(9));
}

#[tokio::test]
async fn readiness_fails_closed_when_the_database_is_closed() {
    let fixture = fixture().await;
    fixture.pool.close().await;

    let response = send(
        &fixture.router,
        request(Method::GET, "/health/ready", "localhost"),
    )
    .await;
    assert_eq!(response.status(), StatusCode::SERVICE_UNAVAILABLE);

    let body: ReadyResponse = json_body(response).await;
    assert_eq!(body.status, "not_ready");
    assert_eq!(body.checks.database.status, "unavailable");
    assert_eq!(body.checks.database.schema_version, None);
}

#[tokio::test]
async fn meta_returns_real_runtime_fields_and_no_secret_material() {
    let fixture = fixture().await;
    let response = send(
        &fixture.router,
        request(Method::GET, "/api/v1/meta", "localhost"),
    )
    .await;

    assert_eq!(response.status(), StatusCode::OK);
    assert_eq!(header(&response, "cache-control"), "no-store");
    assert_common_security_headers(&response);

    let bytes = axum::body::to_bytes(response.into_body(), 1024 * 1024)
        .await
        .expect("body");
    let raw = String::from_utf8(bytes.to_vec()).expect("utf8");
    assert!(!raw.contains("master_key"));
    assert!(!raw.contains("AGENT_OS_"));

    let body: MetaResponse = serde_json::from_str(&raw).expect("meta json");
    assert_eq!(body.name, "Agent OS");
    assert_eq!(body.api_version, "v1");
    assert_eq!(body.phase, 8);
    assert_eq!(body.environment, "test");
    assert_eq!(body.database.engine, "SQLite");
    assert!(body.database.connected);
    assert_eq!(body.database.schema_version, 9);
    assert!(Uuid::parse_str(&body.instance_id).is_ok());
    assert!(body.started_at.ends_with('Z'));
}

#[tokio::test]
async fn a_valid_request_id_is_echoed_into_headers_and_errors() {
    let fixture = fixture().await;
    let mut req = request(Method::GET, "/api/v1/does-not-exist", "localhost");
    req.headers_mut()
        .insert("x-request-id", "edge-42".parse().unwrap());

    let response = send(&fixture.router, req).await;
    assert_eq!(response.status(), StatusCode::NOT_FOUND);
    assert_eq!(header(&response, "x-request-id"), "edge-42");

    let body: ApiErrorResponse = json_body(response).await;
    assert_eq!(body.error.code, "not_found");
    assert_eq!(body.error.request_id, "edge-42");
}

#[tokio::test]
async fn an_unsafe_request_id_is_replaced() {
    let fixture = fixture().await;
    let mut req = request(Method::GET, "/api/v1/meta", "localhost");
    req.headers_mut()
        .insert("x-request-id", "bad id".parse().unwrap());

    let response = send(&fixture.router, req).await;
    assert_eq!(response.status(), StatusCode::OK);
    let echoed = header(&response, "x-request-id");
    assert_ne!(echoed, "bad id");
    assert!(Uuid::parse_str(&echoed).is_ok());
}

#[tokio::test]
async fn unknown_api_and_health_routes_use_the_error_envelope() {
    let fixture = fixture().await;

    for (uri, code) in [
        ("/api/v1/missing", "not_found"),
        ("/health/missing", "not_found"),
    ] {
        let response = send(&fixture.router, request(Method::GET, uri, "localhost")).await;
        assert_eq!(response.status(), StatusCode::NOT_FOUND);
        assert_common_security_headers(&response);
        let request_id = header(&response, "x-request-id");
        let body: ApiErrorResponse = json_body(response).await;
        assert_eq!(body.error.code, code);
        assert_eq!(body.error.request_id, request_id);
    }
}

#[tokio::test]
async fn wrong_methods_on_api_and_health_use_the_error_envelope() {
    let fixture = fixture().await;

    for uri in ["/api/v1/meta", "/health/live"] {
        let response = send(&fixture.router, request(Method::POST, uri, "localhost")).await;
        assert_eq!(response.status(), StatusCode::METHOD_NOT_ALLOWED);
        let request_id = header(&response, "x-request-id");
        let body: ApiErrorResponse = json_body(response).await;
        assert_eq!(body.error.code, "method_not_allowed");
        assert_eq!(body.error.request_id, request_id);
    }
}

#[tokio::test]
async fn a_disallowed_host_is_rejected_before_routing() {
    let fixture = fixture().await;
    let response = send(
        &fixture.router,
        request(Method::GET, "/api/v1/meta", "evil.example"),
    )
    .await;

    assert_eq!(response.status(), StatusCode::BAD_REQUEST);
    assert_common_security_headers(&response);
    let request_id = header(&response, "x-request-id");
    let body: ApiErrorResponse = json_body(response).await;
    assert_eq!(body.error.code, "invalid_host");
    assert_eq!(body.error.request_id, request_id);
    assert!(!body.error.message.contains("localhost"));
}

#[tokio::test]
async fn the_pwa_shell_and_spa_fallback_are_served() {
    let fixture = fixture().await;

    for uri in ["/", "/agents", "/system"] {
        let response = send(&fixture.router, request(Method::GET, uri, "localhost")).await;
        assert_eq!(response.status(), StatusCode::OK, "route {uri}");
        assert_eq!(header(&response, "cache-control"), "no-cache");
        assert_common_security_headers(&response);
        let bytes = axum::body::to_bytes(response.into_body(), 1024 * 1024)
            .await
            .expect("body");
        let body = String::from_utf8(bytes.to_vec()).expect("utf8");
        assert!(body.contains(INDEX_MARKER));
    }
}

#[tokio::test]
async fn unknown_non_api_route_falls_back_to_the_spa_shell_not_json() {
    let fixture = fixture().await;
    let response = send(
        &fixture.router,
        request(Method::GET, "/unknown", "localhost"),
    )
    .await;
    assert_eq!(response.status(), StatusCode::OK);
    let body: Value = {
        let bytes = axum::body::to_bytes(response.into_body(), 1024 * 1024)
            .await
            .expect("body");
        serde_json::from_slice(&bytes).unwrap_or(Value::Null)
    };
    assert!(body.is_null());
}
