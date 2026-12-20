//! JSON API client for the owner control plane.
//!
//! Uses same-origin cookies for the session and echoes the CSRF token from
//! `/api/v1/auth/status` (or setup/login) on state-changing requests.

use std::cell::RefCell;

use gloo_net::http::Request;
use serde_json::Value;

thread_local! {
    static CSRF: RefCell<Option<String>> = const { RefCell::new(None) };
}

pub fn set_csrf(token: &str) {
    CSRF.with(|slot| *slot.borrow_mut() = Some(token.to_owned()));
}

pub fn clear_csrf() {
    CSRF.with(|slot| *slot.borrow_mut() = None);
}

fn csrf() -> Option<String> {
    CSRF.with(|slot| slot.borrow().clone())
}

fn error_message(body: &Value, status: u16) -> String {
    body.pointer("/error/message")
        .and_then(Value::as_str)
        .map(str::to_owned)
        .unwrap_or_else(|| format!("The control plane answered with HTTP {status}."))
}

pub async fn call(method: &str, path: &str, body: Option<Value>) -> Result<Value, String> {
    let mut request = match method {
        "GET" => Request::get(path),
        "POST" => Request::post(path),
        "PUT" => Request::put(path),
        "PATCH" => Request::patch(path),
        "DELETE" => Request::delete(path),
        other => return Err(format!("Unsupported method {other}.")),
    };
    if method != "GET"
        && method != "HEAD"
        && let Some(token) = csrf()
    {
        request = request.header("x-csrf-token", &token);
    }
    let request = match body {
        Some(value) => match request
            .header("content-type", "application/json")
            .body(value.to_string())
        {
            Ok(request) => request,
            Err(_) => return Err("Could not prepare the request body.".to_owned()),
        },
        None if method != "GET" => match request
            .header("content-type", "application/json")
            .body("{}".to_owned())
        {
            Ok(request) => request,
            Err(_) => return Err("Could not prepare the request body.".to_owned()),
        },
        None => match request.build() {
            Ok(request) => request,
            Err(_) => return Err("Could not prepare the request.".to_owned()),
        },
    };

    let response = request
        .send()
        .await
        .map_err(|_| "Could not reach the control plane.".to_owned())?;
    let status = response.status();
    let text = response.text().await.unwrap_or_default();
    let parsed: Value = serde_json::from_str(&text).unwrap_or(Value::Null);
    if (200..300).contains(&status) {
        if let Some(token) = parsed.get("csrf_token").and_then(Value::as_str) {
            set_csrf(token);
        }
        return Ok(parsed);
    }
    if status == 401 && !path.starts_with("/api/v1/auth/") {
        clear_csrf();
    }
    Err(error_message(&parsed, status))
}

pub async fn get(path: &str) -> Result<Value, String> {
    call("GET", path, None).await
}
pub async fn post(path: &str, body: Value) -> Result<Value, String> {
    call("POST", path, Some(body)).await
}
pub async fn patch(path: &str, body: Value) -> Result<Value, String> {
    call("PATCH", path, Some(body)).await
}
pub async fn del(path: &str) -> Result<Value, String> {
    call("DELETE", path, None).await
}
