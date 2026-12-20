//! Request correlation, Host validation, cache policy, and security headers.
//!
//! These rules are deterministic and live outside the model runtime. Later
//! phases add authentication in front of the same boundaries.

use std::time::Instant;

use agent_os_contracts::{ApiErrorBody, ApiErrorResponse, REQUEST_ID_HEADER};
use axum::Json;
use axum::extract::{FromRequestParts, Request, State};
use axum::http::header::{
    CACHE_CONTROL, CONTENT_SECURITY_POLICY, HOST, HeaderName, HeaderValue, REFERRER_POLICY,
    STRICT_TRANSPORT_SECURITY, X_CONTENT_TYPE_OPTIONS, X_FRAME_OPTIONS,
};
use axum::http::request::Parts;
use axum::http::{HeaderMap, StatusCode};
use axum::middleware::Next;
use axum::response::{IntoResponse, Response};
use tracing::Instrument;
use uuid::Uuid;

use crate::config::{Environment, normalize_host};
use crate::error::ApiError;
use crate::state::AppState;

const CSP: &str = "default-src 'self'; script-src 'self' 'wasm-unsafe-eval'; style-src 'self'; img-src 'self' data: blob:; connect-src 'self'; worker-src 'self'; manifest-src 'self'; frame-ancestors 'none'; base-uri 'self'; form-action 'self'";
const PERMISSIONS: &str = "camera=(), microphone=(), geolocation=(), payment=(), usb=()";

/// Correlation identifier attached to each request and echoed to the client.
#[derive(Debug, Clone)]
pub struct RequestId(pub String);

impl<S> FromRequestParts<S> for RequestId
where
    S: Send + Sync,
{
    type Rejection = ApiError;

    async fn from_request_parts(parts: &mut Parts, _state: &S) -> Result<Self, Self::Rejection> {
        parts
            .extensions
            .get::<RequestId>()
            .cloned()
            .ok_or_else(|| ApiError::internal("missing request id", "request id extractor"))
    }
}

fn valid_inbound_request_id(value: &str) -> bool {
    !value.is_empty()
        && value.len() <= 128
        && value
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.'))
}

fn request_id_from(headers: &HeaderMap) -> String {
    headers
        .get(REQUEST_ID_HEADER)
        .and_then(|value| value.to_str().ok())
        .filter(|value| valid_inbound_request_id(value))
        .map(str::to_owned)
        .unwrap_or_else(|| Uuid::new_v4().to_string())
}

fn host_is_allowed(headers: &HeaderMap, allowed_hosts: &[String]) -> bool {
    let Some(value) = headers.get(HOST).and_then(|value| value.to_str().ok()) else {
        return false;
    };
    let host = normalize_host(value);
    !host.is_empty()
        && allowed_hosts
            .iter()
            .any(|allowed| allowed == "*" || allowed == &host)
}

fn is_data_route(path: &str) -> bool {
    path == "/health" || path.starts_with("/health/") || path == "/api" || path.starts_with("/api/")
}

fn apply_response_headers(
    response: &mut Response,
    request_id: &str,
    environment: Environment,
    data_route: bool,
) {
    let headers = response.headers_mut();

    if let Ok(value) = HeaderValue::from_str(request_id) {
        headers.insert(HeaderName::from_static(REQUEST_ID_HEADER), value);
    }

    headers.insert(X_CONTENT_TYPE_OPTIONS, HeaderValue::from_static("nosniff"));
    headers.insert(X_FRAME_OPTIONS, HeaderValue::from_static("DENY"));
    headers.insert(REFERRER_POLICY, HeaderValue::from_static("no-referrer"));
    headers.insert(CONTENT_SECURITY_POLICY, HeaderValue::from_static(CSP));
    headers.insert(
        HeaderName::from_static("permissions-policy"),
        HeaderValue::from_static(PERMISSIONS),
    );
    headers.insert(
        HeaderName::from_static("cross-origin-opener-policy"),
        HeaderValue::from_static("same-origin"),
    );

    if environment == Environment::Production {
        headers.insert(
            STRICT_TRANSPORT_SECURITY,
            HeaderValue::from_static("max-age=31536000; includeSubDomains"),
        );
    }

    if data_route {
        headers.insert(CACHE_CONTROL, HeaderValue::from_static("no-store"));
    } else {
        // The shell, service worker, and WASM bundle must be revalidated so a
        // new build becomes visible without stale shell code.
        headers.insert(CACHE_CONTROL, HeaderValue::from_static("no-cache"));
    }
}

/// Outermost middleware:
/// 1. Validate the Host header against the owner-configured allowlist.
/// 2. Attach a validated or generated request ID and a tracing span.
/// 3. Log method, path, status, and latency only.
/// 4. Add security and cache headers to every response.
pub async fn request_context(
    State(state): State<AppState>,
    mut request: Request,
    next: Next,
) -> Response {
    let request_id = request_id_from(request.headers());
    let path = request.uri().path().to_owned();
    let method = request.method().clone();
    let data_route = is_data_route(&path);

    let host_ok = host_is_allowed(request.headers(), &state.config.allowed_hosts);
    if !host_ok {
        let body = ApiErrorResponse {
            error: ApiErrorBody {
                code: "invalid_host".to_owned(),
                message: "The request Host is not allowed.".to_owned(),
                request_id: request_id.clone(),
            },
        };
        let mut response = (StatusCode::BAD_REQUEST, Json(body)).into_response();
        apply_response_headers(
            &mut response,
            &request_id,
            state.config.environment,
            data_route,
        );
        return response;
    }

    request
        .extensions_mut()
        .insert(RequestId(request_id.clone()));
    let span = tracing::info_span!(
        "http_request",
        request_id = %request_id,
        method = %method,
        path = %path
    );

    let started = Instant::now();
    let mut response = next.run(request).instrument(span.clone()).await;
    let latency_ms = started.elapsed().as_millis() as u64;

    tracing::info!(
        parent: &span,
        status = response.status().as_u16(),
        latency_ms,
        "request completed"
    );

    apply_response_headers(
        &mut response,
        &request_id,
        state.config.environment,
        data_route,
    );
    response
}

#[cfg(test)]
mod tests {
    use super::*;

    fn headers(host: &str) -> HeaderMap {
        let mut headers = HeaderMap::new();
        headers.insert(HOST, HeaderValue::from_str(host).unwrap());
        headers
    }

    #[test]
    fn inbound_request_ids_are_restricted_to_safe_characters() {
        assert!(valid_inbound_request_id("abc-123_x.y"));
        assert!(!valid_inbound_request_id(""));
        assert!(!valid_inbound_request_id("bad\nline"));
        assert!(!valid_inbound_request_id("bad id"));
        assert!(!valid_inbound_request_id(&"a".repeat(129)));
    }

    #[test]
    fn invalid_inbound_ids_are_replaced() {
        let mut map = HeaderMap::new();
        map.insert(REQUEST_ID_HEADER, HeaderValue::from_static("bad id"));
        let generated = request_id_from(&map);
        assert_ne!(generated, "bad id");
        assert!(Uuid::parse_str(&generated).is_ok());
    }

    #[test]
    fn valid_inbound_ids_are_kept() {
        let mut map = HeaderMap::new();
        map.insert(REQUEST_ID_HEADER, HeaderValue::from_static("edge-42"));
        assert_eq!(request_id_from(&map), "edge-42");
    }

    #[test]
    fn host_allowlist_compares_without_ports() {
        let allowed = vec!["localhost".to_owned(), "[::1]".to_owned()];
        assert!(host_is_allowed(&headers("localhost:8787"), &allowed));
        assert!(host_is_allowed(&headers("[::1]:8787"), &allowed));
        assert!(!host_is_allowed(&headers("evil.example"), &allowed));
        assert!(!host_is_allowed(&HeaderMap::new(), &allowed));
    }

    #[test]
    fn data_and_asset_routes_have_different_cache_policy() {
        assert!(is_data_route("/api/v1/meta"));
        assert!(is_data_route("/api"));
        assert!(is_data_route("/health/ready"));
        assert!(!is_data_route("/sw.js"));
        assert!(!is_data_route("/apiary"));
    }
}
