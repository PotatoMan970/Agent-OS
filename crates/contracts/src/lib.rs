//! Shared API contracts for the Agent OS server and web client.
//!
//! Both sides compile the same Rust types. A wire change therefore fails the
//! build on the side that no longer matches, instead of drifting silently.

use serde::{Deserialize, Serialize};

pub const APP_NAME: &str = "Agent OS";
pub const API_VERSION: &str = "v1";
pub const PHASE: u8 = 8;
pub const REQUEST_ID_HEADER: &str = "x-request-id";

/// Response for `GET /health/live`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct HealthResponse {
    pub status: String,
    pub service: String,
    pub version: String,
}

/// Response for `GET /health/ready`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ReadyResponse {
    pub status: String,
    pub checks: ReadinessChecks,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ReadinessChecks {
    pub database: ComponentHealth,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ComponentHealth {
    pub status: String,
    pub latency_ms: u64,
    pub schema_version: Option<i64>,
}

/// Public, non-sensitive metadata for `GET /api/v1/meta`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MetaResponse {
    pub name: String,
    pub version: String,
    pub api_version: String,
    pub environment: String,
    pub phase: u8,
    pub instance_id: String,
    pub started_at: String,
    pub uptime_seconds: u64,
    pub database: DatabaseMeta,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DatabaseMeta {
    pub engine: String,
    pub connected: bool,
    pub schema_version: i64,
}

/// One consistent error envelope for every API failure.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ApiErrorResponse {
    pub error: ApiErrorBody,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ApiErrorBody {
    pub code: String,
    pub message: String,
    pub request_id: String,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn meta_round_trips_through_json() {
        let meta = MetaResponse {
            name: APP_NAME.to_owned(),
            version: "0.1.0".to_owned(),
            api_version: API_VERSION.to_owned(),
            environment: "development".to_owned(),
            phase: PHASE,
            instance_id: "00000000-0000-4000-8000-000000000000".to_owned(),
            started_at: "2026-12-18T00:00:00Z".to_owned(),
            uptime_seconds: 12,
            database: DatabaseMeta {
                engine: "SQLite".to_owned(),
                connected: true,
                schema_version: 1,
            },
        };

        let json = serde_json::to_string(&meta).expect("serialize");
        let decoded: MetaResponse = serde_json::from_str(&json).expect("deserialize");
        assert_eq!(decoded, meta);
    }
}
