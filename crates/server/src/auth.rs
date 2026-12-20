//! Owner authentication: first-run setup, Argon2id login, server sessions,
//! CSRF protection, and the middleware that gates every private API route.

use argon2::password_hash::rand_core::OsRng as PasswordOsRng;
use argon2::password_hash::{PasswordHash, PasswordHasher, PasswordVerifier, SaltString};
use argon2::{Algorithm, Argon2, Params, Version};
use axum::Json;
use axum::extract::{FromRequestParts, Request, State};
use axum::http::request::Parts;
use axum::http::{HeaderMap, HeaderValue, Method, StatusCode, header};
use axum::middleware::Next;
use axum::response::{IntoResponse, Response};
use chrono::Duration;
use serde::Deserialize;
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use sqlx::{Row, SqlitePool};

use crate::audit::{self, AuditEntry, constant_time_eq};
use crate::error::ApiError;
use crate::middleware::RequestId;
use crate::state::AppState;
use crate::util::{now, now_iso, parse_time};
use crate::vault::random_token;

pub const SESSION_COOKIE: &str = "agent_os_session";
pub const CSRF_HEADER: &str = "x-csrf-token";
const SESSION_DAYS: i64 = 30;
const MAX_FAILED_ATTEMPTS: i64 = 5;
const LOCK_MINUTES: i64 = 5;

#[derive(Debug, Clone)]
pub struct CurrentSession {
    pub session_id: String,
    pub csrf_token: String,
}

impl FromRequestParts<AppState> for CurrentSession {
    type Rejection = ApiError;

    async fn from_request_parts(
        parts: &mut Parts,
        _state: &AppState,
    ) -> Result<Self, Self::Rejection> {
        parts
            .extensions
            .get::<CurrentSession>()
            .cloned()
            .ok_or_else(|| ApiError::unauthorized("Sign in to continue."))
    }
}

#[derive(Debug, Deserialize)]
pub struct SetupRequest {
    pub password: String,
    #[serde(default)]
    pub setup_token: Option<String>,
}

#[derive(Debug, Deserialize)]
pub struct LoginRequest {
    pub password: String,
}

fn hash_password(password: &str) -> Result<String, ApiError> {
    let salt = SaltString::generate(&mut PasswordOsRng);
    let params =
        Params::new(19 * 1024, 2, 1, None).map_err(|e| ApiError::internal(e, "argon2 params"))?;
    let argon = Argon2::new(Algorithm::Argon2id, Version::V0x13, params);
    argon
        .hash_password(password.as_bytes(), &salt)
        .map(|hash| hash.to_string())
        .map_err(|e| ApiError::internal(e, "hash password"))
}

fn verify_password(password: &str, encoded: &str) -> bool {
    let Ok(parsed) = PasswordHash::new(encoded) else {
        return false;
    };
    let params = match Params::new(19 * 1024, 2, 1, None) {
        Ok(params) => params,
        Err(_) => return false,
    };
    let argon = Argon2::new(Algorithm::Argon2id, Version::V0x13, params);
    argon.verify_password(password.as_bytes(), &parsed).is_ok()
}

fn validate_password(password: &str) -> Result<(), ApiError> {
    let length = password.chars().count();
    if length < 12 {
        return Err(ApiError::bad_request(
            "weak_password",
            "Use at least 12 characters for the owner passphrase.",
        ));
    }
    if length > 128 {
        return Err(ApiError::bad_request(
            "invalid_password",
            "The passphrase must be 128 characters or fewer.",
        ));
    }
    Ok(())
}

pub fn parse_cookie(headers: &HeaderMap, name: &str) -> Option<String> {
    for value in headers.get_all(header::COOKIE) {
        let Ok(text) = value.to_str() else { continue };
        for part in text.split(';') {
            let part = part.trim();
            if let Some((key, value)) = part.split_once('=')
                && key.trim() == name
                && !value.trim().is_empty()
            {
                return Some(value.trim().to_owned());
            }
        }
    }
    None
}

fn cookie_value(token: &str, max_age_seconds: i64, secure: bool) -> String {
    format!(
        "{SESSION_COOKIE}={token}; Path=/; HttpOnly; SameSite=Lax; Max-Age={max_age_seconds}{}",
        if secure { "; Secure" } else { "" }
    )
}

fn clear_cookie(secure: bool) -> String {
    cookie_value("", 0, secure)
}

fn hash_token(token: &str) -> String {
    hex::encode(Sha256::digest(token.as_bytes()))
}

struct SessionRow {
    id: String,
    csrf_token: String,
}

async fn lookup_session(pool: &SqlitePool, token: &str) -> Result<Option<SessionRow>, sqlx::Error> {
    let hash = hash_token(token);
    let row = sqlx::query(
        "SELECT id, csrf_token, expires_at, revoked_at FROM auth_session WHERE token_hash = ?1",
    )
    .bind(&hash)
    .fetch_optional(pool)
    .await?;
    let Some(row) = row else { return Ok(None) };
    let revoked: Option<String> = row.get("revoked_at");
    if revoked.is_some() {
        return Ok(None);
    }
    let expires_at: String = row.get("expires_at");
    let Some(expiry) = parse_time(&expires_at) else {
        return Ok(None);
    };
    if expiry <= now() {
        return Ok(None);
    }
    Ok(Some(SessionRow {
        id: row.get("id"),
        csrf_token: row.get("csrf_token"),
    }))
}

async fn create_session(
    pool: &SqlitePool,
    user_agent: Option<&str>,
) -> Result<(String, String), ApiError> {
    // Housekeeping: remove sessions that expired more than a day ago.
    let _ = sqlx::query("DELETE FROM auth_session WHERE expires_at < ?1")
        .bind(crate::util::iso(now() - Duration::days(1)))
        .execute(pool)
        .await;

    let token = random_token(32);
    let csrf = random_token(24);
    let now_dt = now();
    sqlx::query(
        "INSERT INTO auth_session (id, token_hash, csrf_token, created_at, expires_at, last_seen_at, user_agent)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)",
    )
    .bind(crate::util::new_id())
    .bind(hash_token(&token))
    .bind(&csrf)
    .bind(crate::util::iso(now_dt))
    .bind(crate::util::iso(now_dt + Duration::days(SESSION_DAYS)))
    .bind(crate::util::iso(now_dt))
    .bind(user_agent)
    .execute(pool)
    .await
    .map_err(|e| ApiError::internal(e, "create auth session"))?;
    Ok((token, csrf))
}

fn with_cookie(mut response: Response, cookie: String) -> Response {
    if let Ok(value) = HeaderValue::from_str(&cookie) {
        response.headers_mut().append(header::SET_COOKIE, value);
    }
    response
}

fn status_body(configured: bool, authenticated: bool, csrf: Option<&str>) -> Value {
    json!({
        "configured": configured,
        "authenticated": authenticated,
        "csrf_token": csrf,
        "owner_name": if configured { Some("Owner") } else { None },
    })
}

async fn owner_exists(pool: &SqlitePool) -> Result<bool, ApiError> {
    let count: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM owner")
        .fetch_one(pool)
        .await
        .map_err(|e| ApiError::internal(e, "check owner"))?;
    Ok(count > 0)
}

pub async fn status(
    State(state): State<AppState>,
    headers: HeaderMap,
) -> Result<Json<Value>, ApiError> {
    let configured = owner_exists(&state.pool).await?;
    if !configured {
        return Ok(Json(status_body(false, false, None)));
    }
    let authenticated = match parse_cookie(&headers, SESSION_COOKIE) {
        Some(token) => lookup_session(&state.pool, &token)
            .await
            .map_err(|e| ApiError::internal(e, "session lookup"))?,
        None => None,
    };
    Ok(Json(status_body(
        true,
        authenticated.is_some(),
        authenticated
            .as_ref()
            .map(|session| session.csrf_token.as_str()),
    )))
}

pub async fn setup(
    State(state): State<AppState>,
    request_id: RequestId,
    headers: HeaderMap,
    Json(body): Json<SetupRequest>,
) -> Response {
    let rid = request_id.0;
    match setup_inner(&state, &headers, body).await {
        Ok(response) => response,
        Err(error) => error.into_response(&rid),
    }
}

async fn setup_inner(
    state: &AppState,
    headers: &HeaderMap,
    body: SetupRequest,
) -> Result<Response, ApiError> {
    if owner_exists(&state.pool).await? {
        return Err(ApiError::conflict(
            "already_configured",
            "Agent OS already has an owner. Sign in instead.",
        ));
    }
    if state.config.environment == crate::config::Environment::Production {
        let expected = std::env::var("AGENT_OS_SETUP_TOKEN").unwrap_or_default();
        let supplied = body.setup_token.clone().unwrap_or_default();
        if expected.is_empty() {
            return Err(ApiError::forbidden(
                "setup_disabled",
                "Set AGENT_OS_SETUP_TOKEN on the server before first-run setup in production.",
            ));
        }
        if !constant_time_eq(&expected, &supplied) {
            return Err(ApiError::forbidden(
                "invalid_setup_token",
                "The setup token is invalid.",
            ));
        }
    }
    validate_password(&body.password)?;
    let password_hash = hash_password(&body.password)?;
    sqlx::query("INSERT INTO owner (id, password_hash, created_at) VALUES (1, ?1, ?2)")
        .bind(&password_hash)
        .bind(now_iso())
        .execute(&state.pool)
        .await
        .map_err(|e| ApiError::internal(e, "insert owner"))?;

    if let Err(error) = crate::agents::create_main_agent(&state.pool, "owner").await {
        let _ = sqlx::query("DELETE FROM owner WHERE id = 1")
            .execute(&state.pool)
            .await;
        return Err(error);
    }

    let _ = audit::record(
        &state.pool,
        AuditEntry {
            actor: "owner",
            action: "owner.setup",
            target: Some("owner"),
            policy_decision: Some("ALLOW"),
            details: json!({"main_agent_created": true}),
            correlation_id: None,
        },
    )
    .await;
    let _ = audit::activity(
        &state.pool,
        "owner",
        Some("owner"),
        "Owner",
        "owner.setup",
        "owner",
        Some("owner"),
        "Initialized the Agent OS owner account and main orchestrator",
    )
    .await;

    let user_agent = headers
        .get(header::USER_AGENT)
        .and_then(|value| value.to_str().ok());
    let (token, csrf) = create_session(&state.pool, user_agent).await?;
    let response = Json(status_body(true, true, Some(&csrf))).into_response();
    Ok(with_cookie(
        response,
        cookie_value(
            &token,
            SESSION_DAYS * 86_400,
            state.config.environment == crate::config::Environment::Production,
        ),
    ))
}

pub async fn login(
    State(state): State<AppState>,
    request_id: RequestId,
    headers: HeaderMap,
    Json(body): Json<LoginRequest>,
) -> Response {
    let rid = request_id.0;
    match login_inner(&state, &headers, body).await {
        Ok(response) => response,
        Err(error) => error.into_response(&rid),
    }
}

async fn login_inner(
    state: &AppState,
    headers: &HeaderMap,
    body: LoginRequest,
) -> Result<Response, ApiError> {
    let row =
        sqlx::query("SELECT password_hash, failed_attempts, locked_until FROM owner WHERE id = 1")
            .fetch_optional(&state.pool)
            .await
            .map_err(|e| ApiError::internal(e, "read owner"))?
            .ok_or_else(|| {
                ApiError::conflict("not_configured", "Agent OS has not been set up yet.")
            })?;

    let failed_attempts: i64 = row.get("failed_attempts");
    let locked_until: Option<String> = row.get("locked_until");
    if let Some(until) = locked_until.as_deref().and_then(parse_time)
        && until > now()
    {
        return Err(ApiError::too_many(
            "login_locked",
            "Too many failed attempts. Try again in a few minutes.",
        ));
    }

    let stored_hash: String = row.get("password_hash");
    if !verify_password(&body.password, &stored_hash) {
        let attempts = failed_attempts + 1;
        let lock_until = if attempts >= MAX_FAILED_ATTEMPTS {
            Some(crate::util::iso(now() + Duration::minutes(LOCK_MINUTES)))
        } else {
            None
        };
        sqlx::query("UPDATE owner SET failed_attempts = ?1, locked_until = ?2 WHERE id = 1")
            .bind(attempts)
            .bind(&lock_until)
            .execute(&state.pool)
            .await
            .map_err(|e| ApiError::internal(e, "update failed attempts"))?;
        let _ = audit::record(
            &state.pool,
            AuditEntry {
                actor: "anonymous",
                action: "owner.login_failed",
                target: Some("owner"),
                policy_decision: Some("DENY"),
                details: json!({"failed_attempts": attempts, "locked": lock_until.is_some()}),
                correlation_id: None,
            },
        )
        .await;
        return Err(ApiError::unauthorized("Invalid passphrase."));
    }

    sqlx::query("UPDATE owner SET failed_attempts = 0, locked_until = NULL WHERE id = 1")
        .execute(&state.pool)
        .await
        .map_err(|e| ApiError::internal(e, "reset failed attempts"))?;

    let _ = audit::record(
        &state.pool,
        AuditEntry {
            actor: "owner",
            action: "owner.login",
            target: Some("owner"),
            policy_decision: Some("ALLOW"),
            details: json!({"method": "passphrase"}),
            correlation_id: None,
        },
    )
    .await;

    let user_agent = headers
        .get(header::USER_AGENT)
        .and_then(|value| value.to_str().ok());
    let (token, csrf) = create_session(&state.pool, user_agent).await?;
    let response = Json(status_body(true, true, Some(&csrf))).into_response();
    Ok(with_cookie(
        response,
        cookie_value(
            &token,
            SESSION_DAYS * 86_400,
            state.config.environment == crate::config::Environment::Production,
        ),
    ))
}

pub async fn logout(
    State(state): State<AppState>,
    request_id: RequestId,
    session: CurrentSession,
) -> Response {
    let result: Result<Response, ApiError> = async {
        sqlx::query("UPDATE auth_session SET revoked_at = ?1 WHERE id = ?2")
            .bind(now_iso())
            .bind(&session.session_id)
            .execute(&state.pool)
            .await
            .map_err(|e| ApiError::internal(e, "revoke session"))?;
        let _ = audit::record(
            &state.pool,
            AuditEntry {
                actor: "owner",
                action: "owner.logout",
                target: Some(&session.session_id),
                policy_decision: Some("ALLOW"),
                details: json!({}),
                correlation_id: None,
            },
        )
        .await;
        let response = Json(json!({"ok": true})).into_response();
        Ok(with_cookie(
            response,
            clear_cookie(state.config.environment == crate::config::Environment::Production),
        ))
    }
    .await;
    match result {
        Ok(response) => response,
        Err(error) => error.into_response(&request_id.0),
    }
}

/// Middleware for all private `/api/v1` routes. It requires a valid session
/// cookie and, for state-changing methods, a matching CSRF header.
pub async fn require_owner(
    State(state): State<AppState>,
    mut request: Request,
    next: Next,
) -> Response {
    let request_id = request
        .extensions()
        .get::<RequestId>()
        .map(|id| id.0.clone())
        .unwrap_or_else(|| "unknown".to_owned());

    let Some(token) = parse_cookie(request.headers(), SESSION_COOKIE) else {
        return ApiError::unauthorized("Sign in to continue.").into_response(&request_id);
    };
    let session = match lookup_session(&state.pool, &token).await {
        Ok(Some(session)) => session,
        Ok(None) => {
            return ApiError::unauthorized("Your session has expired. Sign in again.")
                .into_response(&request_id);
        }
        Err(error) => {
            return ApiError::internal(error, "auth middleware").into_response(&request_id);
        }
    };

    let method = request.method().clone();
    if !matches!(method, Method::GET | Method::HEAD | Method::OPTIONS) {
        let supplied = request
            .headers()
            .get(CSRF_HEADER)
            .and_then(|value| value.to_str().ok())
            .unwrap_or_default();
        if !constant_time_eq(supplied, &session.csrf_token) {
            return ApiError::forbidden(
                "csrf_failed",
                "The request security token is missing or invalid. Refresh and try again.",
            )
            .into_response(&request_id);
        }
    }

    let _ = sqlx::query("UPDATE auth_session SET last_seen_at = ?1 WHERE id = ?2")
        .bind(now_iso())
        .bind(&session.id)
        .execute(&state.pool)
        .await;

    request.extensions_mut().insert(CurrentSession {
        session_id: session.id,
        csrf_token: session.csrf_token,
    });
    next.run(request).await
}

/// JSON helper for state-changing handlers that need to return nothing.
pub fn ok_json() -> Response {
    (StatusCode::OK, Json(json!({"ok": true}))).into_response()
}
