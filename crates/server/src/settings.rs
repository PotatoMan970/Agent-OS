//! Owner settings: timezone, quiet hours, notification categories, risk
//! weights and bands, and proactive suggestions controls.

use std::collections::BTreeMap;

use chrono::{DateTime, Datelike, NaiveTime, Timelike, Utc};
use chrono_tz::Tz;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use sqlx::SqlitePool;

use crate::error::ApiError;
use crate::util::now_iso;

pub const AXES: [&str; 8] = [
    "impact",
    "reversibility",
    "data_sensitivity",
    "external_exposure",
    "scope",
    "uncertainty",
    "source_trust",
    "privilege",
];

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Settings {
    #[serde(default = "default_timezone")]
    pub timezone: String,
    #[serde(default)]
    pub quiet_hours: QuietHours,
    #[serde(default)]
    pub notifications: NotificationPrefs,
    #[serde(default)]
    pub risk: RiskSettings,
    #[serde(default)]
    pub proactive: ProactiveSettings,
    #[serde(default)]
    pub profile: ProfileSettings,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ProfileSettings {
    #[serde(default = "default_display_name")]
    pub display_name: String,
    #[serde(default)]
    pub pronouns: String,
    #[serde(default)]
    pub notes: String,
}

fn default_display_name() -> String {
    "User".to_owned()
}

impl Default for ProfileSettings {
    fn default() -> Self {
        Self {
            display_name: default_display_name(),
            pronouns: String::new(),
            notes: String::new(),
        }
    }
}

fn default_timezone() -> String {
    "UTC".to_owned()
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            timezone: default_timezone(),
            quiet_hours: QuietHours::default(),
            notifications: NotificationPrefs::default(),
            risk: RiskSettings::default(),
            proactive: ProactiveSettings::default(),
            profile: ProfileSettings::default(),
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct QuietHours {
    #[serde(default)]
    pub enabled: bool,
    #[serde(default = "default_quiet_start")]
    pub start: String,
    #[serde(default = "default_quiet_end")]
    pub end: String,
}

fn default_quiet_start() -> String {
    "22:00".to_owned()
}
fn default_quiet_end() -> String {
    "07:00".to_owned()
}

impl Default for QuietHours {
    fn default() -> Self {
        Self {
            enabled: false,
            start: default_quiet_start(),
            end: default_quiet_end(),
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct NotificationPrefs {
    #[serde(default = "yes")]
    pub job_completed: bool,
    #[serde(default = "yes")]
    pub job_failed: bool,
    #[serde(default = "yes")]
    pub approval_required: bool,
    #[serde(default = "yes")]
    pub task_completed: bool,
    #[serde(default = "yes")]
    pub task_failed: bool,
    #[serde(default = "yes")]
    pub suggestion: bool,
}

fn yes() -> bool {
    true
}

impl Default for NotificationPrefs {
    fn default() -> Self {
        Self {
            job_completed: true,
            job_failed: true,
            approval_required: true,
            task_completed: true,
            task_failed: true,
            suggestion: true,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RiskSettings {
    #[serde(default = "default_weights")]
    pub weights: BTreeMap<String, f64>,
    #[serde(default)]
    pub bands: RiskBands,
    #[serde(default)]
    pub allow_private_network: bool,
    #[serde(default = "yes")]
    pub auto_approve_low_risk: bool,
    /// When true, every approval-gated call is auto-approved. Hard-deny rules
    /// still block dangerous calls; the model can never turn this on.
    #[serde(default)]
    pub risky_mode: bool,
    /// When true, every approval gate is auto-approved, including self-edit
    /// source code changes. Hard-deny rules still block dangerous calls; the
    /// model can never turn this on.
    #[serde(default)]
    pub full_autonomous: bool,
}

fn default_weights() -> BTreeMap<String, f64> {
    [
        ("impact", 0.20),
        ("reversibility", 0.20),
        ("data_sensitivity", 0.12),
        ("external_exposure", 0.12),
        ("scope", 0.10),
        ("uncertainty", 0.10),
        ("source_trust", 0.08),
        ("privilege", 0.08),
    ]
    .into_iter()
    .map(|(k, v)| (k.to_owned(), v))
    .collect()
}

impl Default for RiskSettings {
    fn default() -> Self {
        Self {
            weights: default_weights(),
            bands: RiskBands::default(),
            allow_private_network: false,
            auto_approve_low_risk: true,
            risky_mode: false,
            full_autonomous: false,
        }
    }
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
pub struct RiskBands {
    #[serde(default = "default_autonomous")]
    pub autonomous_max: i64,
    #[serde(default = "default_controlled")]
    pub controlled_max: i64,
    #[serde(default = "default_approval")]
    pub approval_max: i64,
}

fn default_autonomous() -> i64 {
    34
}
fn default_controlled() -> i64 {
    44
}
fn default_approval() -> i64 {
    84
}

impl Default for RiskBands {
    fn default() -> Self {
        Self {
            autonomous_max: default_autonomous(),
            controlled_max: default_controlled(),
            approval_max: default_approval(),
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ProactiveSettings {
    #[serde(default = "yes")]
    pub enabled: bool,
    #[serde(default = "default_threshold")]
    pub threshold: f64,
}

fn default_threshold() -> f64 {
    1.0
}

impl Default for ProactiveSettings {
    fn default() -> Self {
        Self {
            enabled: true,
            threshold: default_threshold(),
        }
    }
}

pub fn validate(settings: &Settings) -> Result<(), String> {
    if settings.timezone.parse::<Tz>().is_err() {
        return Err(
            "Timezone must be a valid IANA name such as UTC or Europe/Amsterdam.".to_owned(),
        );
    }
    if parse_hhmm(&settings.quiet_hours.start).is_none()
        || parse_hhmm(&settings.quiet_hours.end).is_none()
    {
        return Err("Quiet hours must use HH:MM in 24-hour time.".to_owned());
    }
    let bands = settings.risk.bands;
    if bands.autonomous_max < 0
        || bands.controlled_max < bands.autonomous_max
        || bands.approval_max < bands.controlled_max
        || bands.approval_max > 100
    {
        return Err(
            "Risk bands must satisfy 0 <= autonomous <= controlled <= approval <= 100.".to_owned(),
        );
    }
    let mut total = 0.0;
    for axis in AXES {
        let Some(weight) = settings.risk.weights.get(axis) else {
            return Err(format!("Risk weight `{axis}` is required."));
        };
        if !weight.is_finite() || *weight < 0.0 || *weight > 1.0 {
            return Err(format!("Risk weight `{axis}` must be between 0 and 1."));
        }
        total += weight;
    }
    if (total - 1.0).abs() > 0.001 {
        return Err("Risk weights must sum to 1.0.".to_owned());
    }
    if !settings.proactive.threshold.is_finite()
        || settings.proactive.threshold < 0.0
        || settings.proactive.threshold > 1.0
    {
        return Err("Proactive threshold must be between 0 and 1.".to_owned());
    }
    let name = settings.profile.display_name.trim();
    if name.is_empty() || name.chars().count() > 80 {
        return Err("Your name is required and must be 80 characters or fewer.".to_owned());
    }
    if settings.profile.pronouns.chars().count() > 80 {
        return Err("Pronouns must be 80 characters or fewer.".to_owned());
    }
    if settings.profile.notes.chars().count() > 2000 {
        return Err("Profile notes must be 2,000 characters or fewer.".to_owned());
    }
    Ok(())
}

pub fn parse_hhmm(value: &str) -> Option<NaiveTime> {
    NaiveTime::parse_from_str(value, "%H:%M").ok()
}

pub async fn load_settings(pool: &SqlitePool) -> Result<Settings, sqlx::Error> {
    let raw: Option<String> =
        sqlx::query_scalar("SELECT settings_json FROM owner_settings WHERE id = 1")
            .fetch_optional(pool)
            .await?;
    let Some(raw) = raw else {
        return Ok(Settings::default());
    };
    let value: Value = serde_json::from_str(&raw).unwrap_or(Value::Null);
    let settings: Settings = serde_json::from_value(value).unwrap_or_default();
    if validate(&settings).is_ok() {
        Ok(settings)
    } else {
        Ok(Settings::default())
    }
}

pub async fn load_settings_value(pool: &SqlitePool) -> Result<Value, ApiError> {
    let settings = load_settings(pool)
        .await
        .map_err(|e| ApiError::internal(e, "load settings"))?;
    serde_json::to_value(settings).map_err(|e| ApiError::internal(e, "serialize settings"))
}

fn deep_merge(base: &mut Value, patch: &Value) {
    match (base, patch) {
        (Value::Object(base_map), Value::Object(patch_map)) => {
            for (key, value) in patch_map {
                match base_map.get_mut(key) {
                    Some(existing) => deep_merge(existing, value),
                    None => {
                        base_map.insert(key.clone(), value.clone());
                    }
                }
            }
        }
        (base_value, patch_value) => *base_value = patch_value.clone(),
    }
}

pub async fn update_settings(pool: &SqlitePool, patch: Value) -> Result<Settings, ApiError> {
    if !patch.is_object() {
        return Err(ApiError::bad_request(
            "invalid_settings",
            "Settings update must be a JSON object.",
        ));
    }
    let mut current = load_settings_value(pool).await?;
    deep_merge(&mut current, &patch);
    let settings: Settings = serde_json::from_value(current.clone()).map_err(|error| {
        ApiError::bad_request("invalid_settings", format!("Settings are invalid: {error}"))
    })?;
    validate(&settings).map_err(|message| ApiError::bad_request("invalid_settings", message))?;
    let stored =
        serde_json::to_value(&settings).map_err(|e| ApiError::internal(e, "serialize settings"))?;
    sqlx::query("UPDATE owner_settings SET settings_json = ?1, updated_at = ?2 WHERE id = 1")
        .bind(crate::util::to_json(&stored))
        .bind(now_iso())
        .execute(pool)
        .await
        .map_err(|e| ApiError::internal(e, "update settings"))?;
    Ok(settings)
}

pub fn local_time(settings: &Settings, at: DateTime<Utc>) -> DateTime<Tz> {
    let tz = settings.timezone.parse::<Tz>().unwrap_or(chrono_tz::UTC);
    at.with_timezone(&tz)
}

pub fn in_quiet_hours(settings: &Settings, at: DateTime<Utc>) -> bool {
    if !settings.quiet_hours.enabled {
        return false;
    }
    let Some(start) = parse_hhmm(&settings.quiet_hours.start) else {
        return false;
    };
    let Some(end) = parse_hhmm(&settings.quiet_hours.end) else {
        return false;
    };
    let local = local_time(settings, at);
    let minute = local.hour() * 60 + local.minute();
    let start_min = start.hour() * 60 + start.minute();
    let end_min = end.hour() * 60 + end.minute();
    if start_min == end_min {
        return false;
    }
    if start_min < end_min {
        minute >= start_min && minute < end_min
    } else {
        minute >= start_min || minute < end_min
    }
}

pub fn local_date(settings: &Settings, at: DateTime<Utc>) -> (i32, u32, u32) {
    let local = local_time(settings, at);
    (local.year(), local.month(), local.day())
}

pub fn default_settings_json() -> Value {
    serde_json::to_value(Settings::default()).unwrap_or_else(|_| json!({}))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn default_settings_validate_and_weights_sum_to_one() {
        let settings = Settings::default();
        assert!(validate(&settings).is_ok());
        let total: f64 = settings.risk.weights.values().sum();
        assert!((total - 1.0).abs() < 0.0001);
    }

    #[test]
    fn quiet_hours_wrap_midnight() {
        let mut settings = Settings::default();
        settings.quiet_hours.enabled = true;
        settings.quiet_hours.start = "22:00".to_owned();
        settings.quiet_hours.end = "07:00".to_owned();
        let at = |h: u32| {
            chrono::TimeZone::with_ymd_and_hms(&Utc, 2026, 1, 1, h, 0, 0)
                .single()
                .unwrap()
        };
        assert!(in_quiet_hours(&settings, at(23)));
        assert!(in_quiet_hours(&settings, at(3)));
        assert!(!in_quiet_hours(&settings, at(12)));
    }

    #[test]
    fn invalid_band_order_is_rejected() {
        let mut settings = Settings::default();
        settings.risk.bands = RiskBands {
            autonomous_max: 50,
            controlled_max: 40,
            approval_max: 80,
        };
        assert!(validate(&settings).is_err());
    }
}
