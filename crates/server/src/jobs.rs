//! Durable jobs, schedules (cron with IANA timezones and DST handling),
//! webhooks, event subscriptions, and checkpointed agent/workflow runs.
//!
//! The workflow engine is Rust-native and SQLite-backed. It covers a DAG of
//! agent task steps with dependencies, conditional branches, waits, bounded
//! retries, and a durable checkpoint after every step. It is intentionally a
//! subset of the Temporal feature set described in ADR 0001.

use std::collections::{BTreeMap, HashSet, VecDeque};
use std::str::FromStr;

use chrono::{DateTime, Datelike, Duration, NaiveDateTime, Timelike, Utc};
use chrono_tz::Tz;
use serde::Deserialize;
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use sqlx::{Row, SqlitePool};

use crate::agents::MAIN_AGENT_ID;
use crate::audit::{self, AuditEntry, constant_time_eq, sign_hex};
use crate::error::ApiError;
use crate::rooms;
use crate::state::AppState;
use crate::tasks::{self, NewTask};
use crate::util::{new_id, now, now_iso, parse_json, parse_time, to_json, truncate};
use crate::vault;

pub const JOB_TRIGGERS: [&str; 4] = ["manual", "schedule", "webhook", "event"];

// ---------------------------------------------------------------------------
// Cron parsing and next-occurrence calculation
// ---------------------------------------------------------------------------

#[derive(Debug, Clone)]
pub struct CronSpec {
    minutes: [bool; 60],
    hours: [bool; 24],
    days_of_month: [bool; 32],
    months: [bool; 13],
    days_of_week: [bool; 7],
    dom_any: bool,
    dow_any: bool,
}

fn parse_field(
    field: &str,
    min: i64,
    max: i64,
    allow_seven_sunday: bool,
) -> Result<Vec<i64>, String> {
    let mut values = Vec::new();
    for part in field.split(',') {
        if part.is_empty() {
            return Err("empty cron list item".to_owned());
        }
        let (range_part, step) = match part.split_once('/') {
            Some((range, step)) => {
                let step: i64 = step.parse().map_err(|_| "invalid cron step".to_owned())?;
                if step <= 0 {
                    return Err("cron step must be positive".to_owned());
                }
                (range, step)
            }
            None => (part, 1),
        };
        let (start, end) = if range_part == "*" {
            (min, max)
        } else if let Some((a, b)) = range_part.split_once('-') {
            let a: i64 = a.parse().map_err(|_| "invalid cron range".to_owned())?;
            let b: i64 = b.parse().map_err(|_| "invalid cron range".to_owned())?;
            if a > b {
                return Err("cron range start is after its end".to_owned());
            }
            (a, b)
        } else {
            let value: i64 = range_part
                .parse()
                .map_err(|_| "invalid cron value".to_owned())?;
            if part.contains('/') {
                (value, max)
            } else {
                (value, value)
            }
        };
        if start < min || end > max {
            return Err(format!("cron value out of range {min}-{max}"));
        }
        let mut value = start;
        while value <= end {
            if allow_seven_sunday && value == 7 {
                values.push(0);
            } else {
                values.push(value);
            }
            value += step;
        }
    }
    Ok(values)
}

pub fn parse_cron(expression: &str) -> Result<CronSpec, String> {
    let fields: Vec<&str> = expression.split_whitespace().collect();
    if fields.len() != 5 {
        return Err(
            "Cron expression must have 5 fields: minute hour day-of-month month day-of-week."
                .to_owned(),
        );
    }
    let minutes_list = parse_field(fields[0], 0, 59, false)?;
    let hours_list = parse_field(fields[1], 0, 23, false)?;
    let dom_list = parse_field(fields[2], 1, 31, false)?;
    let months_list = parse_field(fields[3], 1, 12, false)?;
    let dow_list = parse_field(fields[4], 0, 7, true)?;

    let mut minutes = [false; 60];
    let mut hours = [false; 24];
    let mut days_of_month = [false; 32];
    let mut months = [false; 13];
    let mut days_of_week = [false; 7];
    for value in minutes_list {
        minutes[value as usize] = true;
    }
    for value in hours_list {
        hours[value as usize] = true;
    }
    for value in dom_list {
        days_of_month[value as usize] = true;
    }
    for value in months_list {
        months[value as usize] = true;
    }
    for value in dow_list {
        days_of_week[value as usize] = true;
    }
    Ok(CronSpec {
        minutes,
        hours,
        days_of_month,
        months,
        days_of_week,
        dom_any: fields[2] == "*",
        dow_any: fields[4] == "*",
    })
}

impl CronSpec {
    fn matches_local(&self, local: &NaiveDateTime) -> bool {
        if !self.minutes[local.minute() as usize]
            || !self.hours[local.hour() as usize]
            || !self.months[local.month() as usize]
        {
            return false;
        }
        let dom_match = self.days_of_month[local.day() as usize];
        let dow_match = self.days_of_week[local.weekday().num_days_from_sunday() as usize];
        if self.dom_any && self.dow_any {
            true
        } else if self.dom_any {
            dow_match
        } else if self.dow_any {
            dom_match
        } else {
            dom_match || dow_match
        }
    }
}

/// Next cron occurrence strictly after `after`, expressed in UTC. Walks UTC
/// minutes so DST spring-forward gaps are skipped naturally and fall-back
/// duplicates fire only once (on the first occurrence of the local time).
pub fn next_occurrence(spec: &CronSpec, tz: Tz, after: DateTime<Utc>) -> Option<DateTime<Utc>> {
    let start = after
        .with_second(0)
        .and_then(|dt| dt.with_nanosecond(0))
        .unwrap_or(after)
        + Duration::minutes(1);
    for offset in 0..(60 * 24 * 370) {
        let candidate = start + Duration::minutes(offset);
        let local = candidate.with_timezone(&tz).naive_local();
        if spec.matches_local(&local) {
            return Some(candidate);
        }
    }
    None
}

pub fn compute_next_run(
    schedule: &str,
    timezone: &str,
    after: DateTime<Utc>,
) -> Result<Option<String>, String> {
    let spec = parse_cron(schedule)?;
    let tz =
        Tz::from_str(timezone).map_err(|_| "Timezone must be a valid IANA name.".to_owned())?;
    Ok(next_occurrence(&spec, tz, after).map(crate::util::iso))
}

// ---------------------------------------------------------------------------
// Job rows and views
// ---------------------------------------------------------------------------

#[derive(Debug, Clone)]
pub struct JobRow {
    pub id: String,
    pub name: String,
    pub description: String,
    pub kind: String,
    pub definition: Value,
    pub trigger_type: String,
    pub trigger_config: Value,
    pub schedule: Option<String>,
    pub timezone: String,
    pub enabled: bool,
    pub catch_up: String,
    pub next_run_at: Option<String>,
    pub last_run_at: Option<String>,
    pub webhook_secret_ciphertext: Option<String>,
    pub version: i64,
    pub origin: String,
    pub created_at: String,
    pub updated_at: String,
}

impl JobRow {
    fn from_row(row: &sqlx::sqlite::SqliteRow) -> Self {
        Self {
            id: row.get("id"),
            name: row.get("name"),
            description: row.get("description"),
            kind: row.get("kind"),
            definition: parse_json(&row.get::<String, _>("definition_json")),
            trigger_type: row.get("trigger_type"),
            trigger_config: parse_json(&row.get::<String, _>("trigger_config_json")),
            schedule: row.get("schedule"),
            timezone: row.get("timezone"),
            enabled: row.get::<i64, _>("enabled") != 0,
            catch_up: row.get("catch_up"),
            next_run_at: row.get("next_run_at"),
            last_run_at: row.get("last_run_at"),
            webhook_secret_ciphertext: row.get("webhook_secret_ciphertext"),
            version: row.get("version"),
            origin: row.get("origin"),
            created_at: row.get("created_at"),
            updated_at: row.get("updated_at"),
        }
    }
}

fn decrypt_secret(state: &AppState, job: &JobRow) -> Result<Option<String>, ApiError> {
    match job.webhook_secret_ciphertext.as_deref() {
        Some(cipher) if !cipher.is_empty() => {
            let value = vault::decrypt_text(&state.config.master_key, cipher)
                .map_err(|e| ApiError::internal(e, "decrypt webhook secret"))?;
            Ok(Some(value))
        }
        _ => Ok(None),
    }
}

fn job_view(state: &AppState, job: &JobRow, include_secret: bool) -> Result<Value, ApiError> {
    let secret = if include_secret && job.trigger_type == "webhook" {
        decrypt_secret(state, job)?
    } else {
        None
    };
    let webhook_url = if job.trigger_type == "webhook" {
        Some(format!("/api/v1/hooks/{}", job.id))
    } else {
        None
    };
    Ok(json!({
        "id": job.id,
        "name": job.name,
        "description": job.description,
        "kind": job.kind,
        "definition": job.definition,
        "trigger_type": job.trigger_type,
        "trigger_config": job.trigger_config,
        "schedule": job.schedule,
        "timezone": job.timezone,
        "enabled": job.enabled,
        "catch_up": job.catch_up,
        "next_run_at": job.next_run_at,
        "last_run_at": job.last_run_at,
        "version": job.version,
        "origin": job.origin,
        "webhook_url": webhook_url,
        "webhook_secret": secret,
        "created_at": job.created_at,
        "updated_at": job.updated_at,
    }))
}

pub async fn get_job_row(pool: &SqlitePool, id: &str) -> Result<Option<JobRow>, ApiError> {
    let row = sqlx::query("SELECT * FROM job WHERE id = ?1")
        .bind(id)
        .fetch_optional(pool)
        .await
        .map_err(|e| ApiError::internal(e, "get job"))?;
    Ok(row.as_ref().map(JobRow::from_row))
}

pub async fn get_job(
    state: &AppState,
    id: &str,
    include_secret: bool,
) -> Result<Option<Value>, ApiError> {
    let Some(job) = get_job_row(&state.pool, id).await? else {
        return Ok(None);
    };
    Ok(Some(job_view(state, &job, include_secret)?))
}

pub async fn list_jobs(state: &AppState) -> Result<Vec<Value>, ApiError> {
    let rows = sqlx::query("SELECT * FROM job ORDER BY created_at DESC")
        .fetch_all(&state.pool)
        .await
        .map_err(|e| ApiError::internal(e, "list jobs"))?;
    let mut out = Vec::with_capacity(rows.len());
    for row in rows {
        out.push(job_view(state, &JobRow::from_row(&row), false)?);
    }
    Ok(out)
}

// ---------------------------------------------------------------------------
// Validation
// ---------------------------------------------------------------------------

fn validate_name(name: &str, label: &str, max: usize) -> Result<String, String> {
    let trimmed = name.trim();
    if trimmed.is_empty() || trimmed.chars().count() > max {
        return Err(format!(
            "{label} is required and must be {max} characters or fewer."
        ));
    }
    Ok(trimmed.to_owned())
}

type AgentDefinition = (
    String,
    Option<String>,
    Option<String>,
    Option<String>,
    String,
);

fn parse_agent_definition(definition: &Value) -> Result<AgentDefinition, String> {
    if !definition.is_object() {
        return Err("Agent job definition must be an object with a prompt.".to_owned());
    }
    let prompt = definition
        .get("prompt")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|value| !value.is_empty())
        .ok_or_else(|| "Agent job definition needs a non-empty prompt.".to_owned())?;
    if prompt.chars().count() > 20_000 {
        return Err("Job prompt must be 20,000 characters or fewer.".to_owned());
    }
    let title = definition
        .get("title")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|value| !value.is_empty())
        .map(str::to_owned);
    let agent_id = definition
        .get("agent_id")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|value| !value.is_empty())
        .map(str::to_owned);
    let project_id = definition
        .get("project_id")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|value| !value.is_empty())
        .map(str::to_owned);
    let category = definition
        .get("category")
        .and_then(Value::as_str)
        .unwrap_or("general")
        .trim()
        .to_ascii_lowercase();
    Ok((prompt.to_owned(), title, agent_id, project_id, category))
}

#[derive(Debug, Clone)]
pub struct WorkflowStep {
    pub id: String,
    pub title: Option<String>,
    pub description: String,
    pub agent_id: Option<String>,
    pub category: String,
    pub depends_on: Vec<String>,
    pub max_attempts: i64,
    pub delay_seconds: i64,
    pub when: Option<Value>,
}

pub fn parse_workflow_definition(definition: &Value) -> Result<Vec<WorkflowStep>, String> {
    let steps_value = definition
        .get("steps")
        .and_then(Value::as_array)
        .ok_or_else(|| "Workflow definition needs a `steps` array.".to_owned())?;
    if steps_value.is_empty() || steps_value.len() > 30 {
        return Err("A workflow needs between 1 and 30 steps.".to_owned());
    }
    let mut steps = Vec::new();
    let mut ids = HashSet::new();
    for raw in steps_value {
        let id = raw
            .get("id")
            .and_then(Value::as_str)
            .map(str::trim)
            .unwrap_or("")
            .to_owned();
        if id.is_empty()
            || id.len() > 40
            || !id
                .chars()
                .all(|ch| ch.is_ascii_alphanumeric() || ch == '_' || ch == '-')
        {
            return Err(
                "Each workflow step needs an id of 1-40 letters, digits, `_`, or `-`.".to_owned(),
            );
        }
        if !ids.insert(id.clone()) {
            return Err(format!("Duplicate workflow step id `{id}`."));
        }
        let description = raw
            .get("description")
            .or_else(|| raw.get("prompt"))
            .and_then(Value::as_str)
            .map(str::trim)
            .unwrap_or("")
            .to_owned();
        if description.is_empty() || description.chars().count() > 20_000 {
            return Err(format!(
                "Workflow step `{id}` needs a description of 1-20,000 characters."
            ));
        }
        let depends_on: Vec<String> = raw
            .get("depends_on")
            .and_then(Value::as_array)
            .map(|items| {
                items
                    .iter()
                    .filter_map(Value::as_str)
                    .map(str::to_owned)
                    .collect()
            })
            .unwrap_or_default();
        let max_attempts = raw.get("max_attempts").and_then(Value::as_i64).unwrap_or(1);
        if !(1..=3).contains(&max_attempts) {
            return Err(format!("Step `{id}` max_attempts must be between 1 and 3."));
        }
        let delay_seconds = raw
            .get("delay_seconds")
            .and_then(Value::as_i64)
            .unwrap_or(0);
        if !(0..=86_400).contains(&delay_seconds) {
            return Err(format!(
                "Step `{id}` delay_seconds must be between 0 and 86400."
            ));
        }
        let when = raw.get("when").cloned().filter(|value| !value.is_null());
        if let Some(condition) = &when {
            let condition_step = condition.get("step").and_then(Value::as_str).unwrap_or("");
            if condition_step.is_empty()
                || !(condition.get("contains").and_then(Value::as_str).is_some()
                    || condition.get("equals").and_then(Value::as_str).is_some())
            {
                return Err(format!(
                    "Step `{id}` condition needs `step` and either `contains` or `equals`."
                ));
            }
            if !depends_on.iter().any(|dep| dep == condition_step) {
                return Err(format!(
                    "Step `{id}` condition references a step that is not in depends_on."
                ));
            }
        }
        steps.push(WorkflowStep {
            id,
            title: raw
                .get("title")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|value| !value.is_empty())
                .map(str::to_owned),
            description,
            agent_id: raw
                .get("agent_id")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|value| !value.is_empty())
                .map(str::to_owned),
            category: raw
                .get("category")
                .and_then(Value::as_str)
                .unwrap_or("general")
                .trim()
                .to_ascii_lowercase(),
            depends_on,
            max_attempts,
            delay_seconds,
            when,
        });
    }
    // Validate references and acyclicity (Kahn).
    let mut indegree: BTreeMap<String, usize> = ids.iter().map(|id| (id.clone(), 0)).collect();
    let mut edges: BTreeMap<String, Vec<String>> = BTreeMap::new();
    for step in &steps {
        for dep in &step.depends_on {
            if dep == &step.id {
                return Err(format!(
                    "Workflow step `{}` cannot depend on itself.",
                    step.id
                ));
            }
            if !ids.contains(dep) {
                return Err(format!(
                    "Workflow step `{}` depends on unknown step `{dep}`.",
                    step.id
                ));
            }
            edges.entry(dep.clone()).or_default().push(step.id.clone());
            *indegree.get_mut(&step.id).expect("id exists") += 1;
        }
    }
    let mut queue: VecDeque<String> = indegree
        .iter()
        .filter(|(_, degree)| **degree == 0)
        .map(|(id, _)| id.clone())
        .collect();
    let mut visited = 0usize;
    while let Some(current) = queue.pop_front() {
        visited += 1;
        if let Some(nexts) = edges.get(&current) {
            for next in nexts {
                let degree = indegree.get_mut(next).expect("id exists");
                *degree -= 1;
                if *degree == 0 {
                    queue.push_back(next.clone());
                }
            }
        }
    }
    if visited != steps.len() {
        return Err("Workflow step dependencies contain a cycle.".to_owned());
    }
    Ok(steps)
}

async fn validate_agent_reference(
    pool: &SqlitePool,
    agent_id: &str,
    label: &str,
) -> Result<(), String> {
    let row = sqlx::query("SELECT status FROM agent WHERE id = ?1")
        .bind(agent_id)
        .fetch_optional(pool)
        .await
        .map_err(|e| format!("{e}"))?;
    match row {
        None => Err(format!("{label} references an unknown agent.")),
        Some(row) if row.get::<String, _>("status") != "active" => {
            Err(format!("{label} references an agent that is not active."))
        }
        Some(_) => Ok(()),
    }
}

#[allow(clippy::too_many_arguments)]
pub async fn validate_job_definition(
    pool: &SqlitePool,
    kind: &str,
    definition: &Value,
    trigger_type: &str,
    trigger_config: &Value,
    schedule: Option<&str>,
    timezone: &str,
    catch_up: &str,
) -> Result<(), ApiError> {
    let bad = |message: String| ApiError::bad_request("invalid_job", message);
    if !JOB_TRIGGERS.contains(&trigger_type) {
        return Err(bad(
            "Trigger type must be manual, schedule, webhook, or event.".to_owned(),
        ));
    }
    match kind {
        "agent" => {
            let (_prompt, _title, agent_id, project_id, _category) =
                parse_agent_definition(definition).map_err(bad)?;
            if let Some(agent_id) = agent_id {
                validate_agent_reference(pool, &agent_id, "Agent job")
                    .await
                    .map_err(bad)?;
            }
            if let Some(project_id) = project_id {
                let exists: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM project WHERE id = ?1")
                    .bind(&project_id)
                    .fetch_one(pool)
                    .await
                    .map_err(|e| ApiError::internal(e, "validate job project"))?;
                if exists == 0 {
                    return Err(bad("Agent job references an unknown project.".to_owned()));
                }
            }
        }
        "workflow" => {
            let steps = parse_workflow_definition(definition).map_err(bad)?;
            for step in &steps {
                if let Some(agent_id) = &step.agent_id {
                    validate_agent_reference(pool, agent_id, &format!("Step `{}`", step.id))
                        .await
                        .map_err(bad)?;
                }
            }
        }
        _ => return Err(bad("Job kind must be `agent` or `workflow`.".to_owned())),
    }
    Tz::from_str(timezone).map_err(|_| bad("Timezone must be a valid IANA name.".to_owned()))?;
    if !matches!(catch_up, "skip" | "run_once") {
        return Err(bad("catch_up must be `skip` or `run_once`.".to_owned()));
    }
    if trigger_type == "schedule" {
        let expression =
            schedule.ok_or_else(|| bad("A scheduled job needs a cron schedule.".to_owned()))?;
        parse_cron(expression).map_err(bad)?;
    }
    if trigger_type == "event" {
        let event_type = trigger_config
            .get("event_type")
            .and_then(Value::as_str)
            .unwrap_or("");
        if event_type.trim().is_empty() {
            return Err(bad(
                "An event-triggered job needs trigger_config.event_type.".to_owned(),
            ));
        }
    }
    Ok(())
}

// ---------------------------------------------------------------------------
// Create / update / rotate / delete / run now
// ---------------------------------------------------------------------------

#[derive(Debug, Deserialize)]
pub struct JobCreate {
    pub name: String,
    #[serde(default)]
    pub description: String,
    #[serde(default)]
    pub kind: Option<String>,
    pub definition: Value,
    #[serde(default)]
    pub trigger_type: Option<String>,
    #[serde(default)]
    pub trigger_config: Option<Value>,
    #[serde(default)]
    pub schedule: Option<String>,
    #[serde(default)]
    pub timezone: Option<String>,
    #[serde(default)]
    pub catch_up: Option<String>,
    #[serde(default)]
    pub enabled: Option<bool>,
}

#[derive(Debug, Deserialize)]
pub struct JobPatch {
    #[serde(default)]
    pub name: Option<String>,
    #[serde(default)]
    pub description: Option<String>,
    #[serde(default)]
    pub kind: Option<String>,
    #[serde(default)]
    pub definition: Option<Value>,
    #[serde(default)]
    pub trigger_type: Option<String>,
    #[serde(default)]
    pub trigger_config: Option<Value>,
    #[serde(default)]
    pub schedule: Option<String>,
    #[serde(default)]
    pub timezone: Option<String>,
    #[serde(default)]
    pub catch_up: Option<String>,
    #[serde(default)]
    pub enabled: Option<bool>,
}

fn generate_webhook_secret() -> Result<String, ApiError> {
    let bytes = vault::random_bytes(32);
    Ok(format!("whsec_{}", hex::encode(bytes)))
}

async fn new_webhook_secret(state: &AppState) -> Result<String, ApiError> {
    let secret = generate_webhook_secret()?;
    vault::encrypt_text(&state.config.master_key, &secret)
        .map_err(|e| ApiError::internal(e, "encrypt webhook secret"))?;
    Ok(secret)
}

pub async fn create_job(
    state: &AppState,
    input: JobCreate,
    origin: &str,
    actor: &str,
) -> Result<Value, ApiError> {
    let name = validate_name(&input.name, "Job name", 120)
        .map_err(|message| ApiError::bad_request("invalid_job", message))?;
    let description = input.description.trim().to_owned();
    if description.chars().count() > 2000 {
        return Err(ApiError::bad_request(
            "invalid_job",
            "Job description must be 2000 characters or fewer.",
        ));
    }
    let kind = input.kind.unwrap_or_else(|| "agent".to_owned());
    let trigger_type = input.trigger_type.unwrap_or_else(|| "manual".to_owned());
    let trigger_config = input.trigger_config.unwrap_or_else(|| json!({}));
    let timezone = input.timezone.unwrap_or_else(|| "UTC".to_owned());
    let catch_up = input.catch_up.unwrap_or_else(|| "skip".to_owned());
    validate_job_definition(
        &state.pool,
        &kind,
        &input.definition,
        &trigger_type,
        &trigger_config,
        input.schedule.as_deref(),
        &timezone,
        &catch_up,
    )
    .await?;

    let enabled = input.enabled.unwrap_or(true);
    let now_dt = now();
    let next_run_at = if trigger_type == "schedule" && enabled {
        let expression = input.schedule.as_deref().unwrap_or("");
        compute_next_run(expression, &timezone, now_dt)
            .map_err(|message| ApiError::bad_request("invalid_job", message))?
    } else {
        None
    };
    let mut secret: Option<String> = None;
    let secret_cipher = if trigger_type == "webhook" {
        let plain = new_webhook_secret(state).await?;
        let cipher = vault::encrypt_text(&state.config.master_key, &plain)
            .map_err(|e| ApiError::internal(e, "encrypt webhook secret"))?;
        secret = Some(plain);
        Some(cipher)
    } else {
        None
    };

    // Rotate generated plain secret to match stored ciphertext exactly.
    let secret_cipher = if let Some(plain) = &secret {
        Some(
            vault::encrypt_text(&state.config.master_key, plain)
                .map_err(|e| ApiError::internal(e, "encrypt webhook secret"))?,
        )
    } else {
        let _ = secret_cipher;
        None
    };

    let id = new_id();
    let now_text = now_iso();
    sqlx::query(
        "INSERT INTO job (id, name, description, kind, definition_json, trigger_type, trigger_config_json, schedule, timezone, enabled, catch_up, next_run_at, last_run_at, webhook_secret_ciphertext, version, origin, created_at, updated_at)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, NULL, ?13, 1, ?14, ?15, ?15)",
    )
    .bind(&id)
    .bind(&name)
    .bind(&description)
    .bind(&kind)
    .bind(to_json(&input.definition))
    .bind(&trigger_type)
    .bind(to_json(&trigger_config))
    .bind(&input.schedule)
    .bind(&timezone)
    .bind(if enabled { 1 } else { 0 })
    .bind(&catch_up)
    .bind(&next_run_at)
    .bind(&secret_cipher)
    .bind(origin)
    .bind(&now_text)
    .execute(&state.pool)
    .await
    .map_err(|e| ApiError::internal(e, "insert job"))?;

    let _ = audit::record(
        &state.pool,
        AuditEntry {
            actor,
            action: "job.created",
            target: Some(&id),
            policy_decision: Some("ALLOW"),
            details: json!({"name": name, "kind": kind, "trigger_type": trigger_type, "origin": origin}),
            correlation_id: None,
        },
    )
    .await;
    let _ = audit::activity(
        &state.pool,
        if actor == "owner" { "owner" } else { "agent" },
        Some(actor),
        if actor == "owner" { "Owner" } else { actor },
        "job.created",
        "job",
        Some(&id),
        &format!("Created job {name}"),
    )
    .await;

    let job = get_job_row(&state.pool, &id)
        .await?
        .ok_or_else(|| ApiError::internal("job missing after create", "create_job"))?;
    job_view(state, &job, true)
}

pub async fn update_job(
    state: &AppState,
    id: &str,
    patch: JobPatch,
    actor: &str,
) -> Result<Value, ApiError> {
    let current = get_job_row(&state.pool, id)
        .await?
        .ok_or_else(|| ApiError::not_found("Job not found."))?;
    let name = match patch.name {
        Some(name) => validate_name(&name, "Job name", 120)
            .map_err(|message| ApiError::bad_request("invalid_job", message))?,
        None => current.name.clone(),
    };
    let description = patch
        .description
        .map(|value| value.trim().to_owned())
        .unwrap_or_else(|| current.description.clone());
    if description.chars().count() > 2000 {
        return Err(ApiError::bad_request(
            "invalid_job",
            "Job description must be 2000 characters or fewer.",
        ));
    }
    let kind = patch.kind.unwrap_or_else(|| current.kind.clone());
    let definition = patch
        .definition
        .unwrap_or_else(|| current.definition.clone());
    let trigger_type = patch
        .trigger_type
        .unwrap_or_else(|| current.trigger_type.clone());
    let trigger_config = patch
        .trigger_config
        .unwrap_or_else(|| current.trigger_config.clone());
    let schedule = patch.schedule.or_else(|| current.schedule.clone());
    let timezone = patch.timezone.unwrap_or_else(|| current.timezone.clone());
    let catch_up = patch.catch_up.unwrap_or_else(|| current.catch_up.clone());
    let enabled = patch.enabled.unwrap_or(current.enabled);

    validate_job_definition(
        &state.pool,
        &kind,
        &definition,
        &trigger_type,
        &trigger_config,
        schedule.as_deref(),
        &timezone,
        &catch_up,
    )
    .await?;

    let next_run_at = if trigger_type == "schedule" && enabled {
        compute_next_run(schedule.as_deref().unwrap_or(""), &timezone, now())
            .map_err(|message| ApiError::bad_request("invalid_job", message))?
    } else {
        None
    };

    let mut new_secret: Option<String> = None;
    let mut secret_cipher = current.webhook_secret_ciphertext.clone();
    if trigger_type == "webhook" && secret_cipher.is_none() {
        let plain = generate_webhook_secret()?;
        secret_cipher = Some(
            vault::encrypt_text(&state.config.master_key, &plain)
                .map_err(|e| ApiError::internal(e, "encrypt webhook secret"))?,
        );
        new_secret = Some(plain);
    }

    sqlx::query(
        "UPDATE job SET name = ?1, description = ?2, kind = ?3, definition_json = ?4, trigger_type = ?5, trigger_config_json = ?6, schedule = ?7, timezone = ?8, enabled = ?9, catch_up = ?10, next_run_at = ?11, webhook_secret_ciphertext = ?12, version = version + 1, updated_at = ?13 WHERE id = ?14",
    )
    .bind(&name)
    .bind(&description)
    .bind(&kind)
    .bind(to_json(&definition))
    .bind(&trigger_type)
    .bind(to_json(&trigger_config))
    .bind(&schedule)
    .bind(&timezone)
    .bind(if enabled { 1 } else { 0 })
    .bind(&catch_up)
    .bind(&next_run_at)
    .bind(&secret_cipher)
    .bind(now_iso())
    .bind(id)
    .execute(&state.pool)
    .await
    .map_err(|e| ApiError::internal(e, "update job"))?;

    let _ = audit::record(
        &state.pool,
        AuditEntry {
            actor,
            action: "job.updated",
            target: Some(id),
            policy_decision: Some("ALLOW"),
            details: json!({"name": name, "trigger_type": trigger_type, "enabled": enabled, "version": current.version + 1}),
            correlation_id: None,
        },
    )
    .await;
    let job = get_job_row(&state.pool, id)
        .await?
        .ok_or_else(|| ApiError::internal("job missing after update", "update_job"))?;
    job_view(state, &job, new_secret.is_some())
}

pub async fn rotate_webhook_secret(
    state: &AppState,
    id: &str,
    actor: &str,
) -> Result<Value, ApiError> {
    let job = get_job_row(&state.pool, id)
        .await?
        .ok_or_else(|| ApiError::not_found("Job not found."))?;
    if job.trigger_type != "webhook" {
        return Err(ApiError::conflict(
            "not_a_webhook_job",
            "Only webhook-triggered jobs have a webhook secret.",
        ));
    }
    let plain = generate_webhook_secret()?;
    let cipher = vault::encrypt_text(&state.config.master_key, &plain)
        .map_err(|e| ApiError::internal(e, "encrypt webhook secret"))?;
    sqlx::query("UPDATE job SET webhook_secret_ciphertext = ?1, updated_at = ?2 WHERE id = ?3")
        .bind(&cipher)
        .bind(now_iso())
        .bind(id)
        .execute(&state.pool)
        .await
        .map_err(|e| ApiError::internal(e, "rotate webhook secret"))?;
    let _ = audit::record(
        &state.pool,
        AuditEntry {
            actor,
            action: "job.webhook_secret_rotated",
            target: Some(id),
            policy_decision: Some("ALLOW"),
            details: json!({}),
            correlation_id: None,
        },
    )
    .await;
    let updated = get_job_row(&state.pool, id)
        .await?
        .ok_or_else(|| ApiError::internal("job missing after rotate", "rotate_webhook_secret"))?;
    job_view(state, &updated, true)
}

pub async fn delete_job(pool: &SqlitePool, id: &str, actor: &str) -> Result<(), ApiError> {
    let job = get_job_row(pool, id)
        .await?
        .ok_or_else(|| ApiError::not_found("Job not found."))?;
    let active: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM job_run WHERE job_id = ?1 AND status IN ('queued','running','waiting')",
    )
    .bind(id)
    .fetch_one(pool)
    .await
    .map_err(|e| ApiError::internal(e, "check active job runs"))?;
    if active > 0 {
        return Err(ApiError::conflict(
            "job_has_active_runs",
            "Cancel or wait for active job runs before deleting this job.",
        ));
    }
    sqlx::query("DELETE FROM job WHERE id = ?1")
        .bind(id)
        .execute(pool)
        .await
        .map_err(|e| ApiError::internal(e, "delete job"))?;
    let _ = audit::record(
        pool,
        AuditEntry {
            actor,
            action: "job.deleted",
            target: Some(id),
            policy_decision: Some("ALLOW"),
            details: json!({"name": job.name}),
            correlation_id: None,
        },
    )
    .await;
    Ok(())
}

// ---------------------------------------------------------------------------
// Job runs
// ---------------------------------------------------------------------------

fn run_state(row: &sqlx::sqlite::SqliteRow) -> Value {
    parse_json(&row.get::<String, _>("state_json"))
}

pub fn job_run_view(row: &sqlx::sqlite::SqliteRow) -> Value {
    let state = run_state(row);
    let mut view = json!({
        "id": row.get::<String, _>("id"),
        "job_id": row.get::<String, _>("job_id"),
        "job_version": row.get::<i64, _>("job_version"),
        "trigger_kind": row.get::<String, _>("trigger_kind"),
        "trigger_payload": parse_json(&row.get::<String, _>("trigger_payload_json")),
        "scheduled_for": row.get::<Option<String>, _>("scheduled_for"),
        "status": row.get::<String, _>("status"),
        "result": row.get::<Option<String>, _>("result"),
        "error": row.get::<Option<String>, _>("error"),
        "attempt": row.get::<i64, _>("attempt"),
        "available_at": row.get::<Option<String>, _>("available_at"),
        "started_at": row.get::<Option<String>, _>("started_at"),
        "ended_at": row.get::<Option<String>, _>("ended_at"),
        "waiting_task_id": row.get::<Option<String>, _>("waiting_task_id"),
        "created_at": row.get::<String, _>("created_at"),
        "updated_at": row.get::<String, _>("updated_at"),
        "task_id": state.get("task_id").cloned(),
        "steps": state.get("steps").cloned(),
    });
    if let Some(name) = state.get("job_name").and_then(Value::as_str) {
        view["job_name"] = json!(name);
    }
    view
}

pub async fn get_job_run(pool: &SqlitePool, id: &str) -> Result<Option<Value>, ApiError> {
    let row = sqlx::query(
        "SELECT r.*, j.name AS job_name FROM job_run r JOIN job j ON j.id = r.job_id WHERE r.id = ?1",
    )
    .bind(id)
    .fetch_optional(pool)
    .await
    .map_err(|e| ApiError::internal(e, "get job run"))?;
    let Some(row) = row else { return Ok(None) };
    let mut view = job_run_view(&row);
    view["job_name"] = json!(row.get::<String, _>("job_name"));
    Ok(Some(view))
}

pub async fn list_job_runs(
    pool: &SqlitePool,
    job_id: Option<&str>,
    limit: i64,
) -> Result<Vec<Value>, ApiError> {
    let rows = sqlx::query(
        "SELECT r.*, j.name AS job_name FROM job_run r JOIN job j ON j.id = r.job_id WHERE (?1 IS NULL OR r.job_id = ?1) ORDER BY r.created_at DESC LIMIT ?2",
    )
    .bind(job_id)
    .bind(limit.clamp(1, 200))
    .fetch_all(pool)
    .await
    .map_err(|e| ApiError::internal(e, "list job runs"))?;
    Ok(rows
        .iter()
        .map(|row| {
            let mut view = job_run_view(row);
            view["job_name"] = json!(row.get::<String, _>("job_name"));
            view
        })
        .collect())
}

async fn queue_job_run(
    pool: &SqlitePool,
    job: &JobRow,
    trigger_kind: &str,
    payload: &Value,
    scheduled_for: Option<&str>,
    dedupe_key: Option<&str>,
) -> Result<Option<String>, ApiError> {
    let id = new_id();
    let now = now_iso();
    let result = sqlx::query(
        "INSERT OR IGNORE INTO job_run (id, job_id, job_version, trigger_kind, trigger_payload_json, scheduled_for, status, definition_snapshot_json, state_json, attempt, available_at, dedupe_key, created_at, updated_at)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, 'queued', ?7, '{}', 1, ?8, ?9, ?8, ?8)",
    )
    .bind(&id)
    .bind(&job.id)
    .bind(job.version)
    .bind(trigger_kind)
    .bind(to_json(payload))
    .bind(scheduled_for)
    .bind(to_json(&job.definition))
    .bind(&now)
    .bind(dedupe_key)
    .execute(pool)
    .await
    .map_err(|e| ApiError::internal(e, "insert job run"))?;
    if result.rows_affected() == 0 {
        Ok(None)
    } else {
        Ok(Some(id))
    }
}

pub async fn run_job_now(state: &AppState, job_id: &str, actor: &str) -> Result<Value, ApiError> {
    let job = get_job_row(&state.pool, job_id)
        .await?
        .ok_or_else(|| ApiError::not_found("Job not found."))?;
    let run_id = queue_job_run(
        &state.pool,
        &job,
        "manual",
        &json!({"requested_by": actor}),
        None,
        None,
    )
    .await?
    .ok_or_else(|| ApiError::internal("job run was not queued", "run_job_now"))?;
    let _ = audit::record(
        &state.pool,
        AuditEntry {
            actor,
            action: "job.run_requested",
            target: Some(job_id),
            policy_decision: Some("ALLOW"),
            details: json!({"run_id": run_id}),
            correlation_id: None,
        },
    )
    .await;
    let _ = audit::activity(
        &state.pool,
        "owner",
        Some(actor),
        "Owner",
        "job.run_requested",
        "job",
        Some(job_id),
        &format!("Started job {}", job.name),
    )
    .await;
    get_job_run(&state.pool, &run_id)
        .await?
        .ok_or_else(|| ApiError::internal("job run missing after queue", "run_job_now"))
}

/// Consume due scheduled jobs. Called by the background worker. Returns the
/// number of job runs created.
pub async fn schedule_due_jobs(state: &AppState) -> Result<usize, ApiError> {
    let now_dt = now();
    let now_text = crate::util::iso(now_dt);
    let rows = sqlx::query(
        "SELECT * FROM job WHERE trigger_type = 'schedule' AND enabled = 1 AND next_run_at IS NOT NULL AND next_run_at <= ?1",
    )
    .bind(&now_text)
    .fetch_all(&state.pool)
    .await
    .map_err(|e| ApiError::internal(e, "select due jobs"))?;
    let mut created = 0usize;
    for row in rows {
        let job = JobRow::from_row(&row);
        let Some(scheduled_for) = job.next_run_at.clone() else {
            continue;
        };
        let Some(schedule) = job.schedule.as_deref() else {
            continue;
        };
        let computed = compute_next_run(schedule, &job.timezone, now_dt);
        let next_run = match computed {
            Ok(value) => value,
            Err(error) => {
                tracing::error!(job_id = %job.id, %error, "scheduled job has an invalid schedule; disabling");
                sqlx::query(
                    "UPDATE job SET enabled = 0, next_run_at = NULL, updated_at = ?1 WHERE id = ?2",
                )
                .bind(&now_text)
                .bind(&job.id)
                .execute(&state.pool)
                .await
                .map_err(|e| ApiError::internal(e, "disable broken schedule"))?;
                continue;
            }
        };
        let scheduled_dt = parse_time(&scheduled_for).unwrap_or(now_dt);
        let late_seconds = (now_dt - scheduled_dt).num_seconds().max(0);
        let skip_missed = job.catch_up == "skip" && late_seconds > 300;
        if !skip_missed {
            let dedupe = format!("schedule:{}:{scheduled_for}", job.id);
            if queue_job_run(
                &state.pool,
                &job,
                "schedule",
                &json!({"scheduled_for": scheduled_for, "late_seconds": late_seconds}),
                Some(&scheduled_for),
                Some(&dedupe),
            )
            .await?
            .is_some()
            {
                created += 1;
                let _ = audit::activity(
                    &state.pool,
                    "system",
                    None,
                    "Scheduler",
                    "job.triggered",
                    "job",
                    Some(&job.id),
                    &format!("Scheduled job {} started", job.name),
                )
                .await;
            }
        }
        sqlx::query(
            "UPDATE job SET next_run_at = ?1, last_run_at = ?2, updated_at = ?2 WHERE id = ?3",
        )
        .bind(&next_run)
        .bind(&now_text)
        .bind(&job.id)
        .execute(&state.pool)
        .await
        .map_err(|e| ApiError::internal(e, "advance job schedule"))?;
    }
    Ok(created)
}

// ---------------------------------------------------------------------------
// Webhooks and events
// ---------------------------------------------------------------------------

/// Public webhook endpoint handler. Requires `X-Agent-OS-Signature:
/// sha256=<hex>` over the exact raw body. Duplicate delivery ids are harmless.
pub async fn handle_webhook(
    state: &AppState,
    job_id: &str,
    signature: Option<&str>,
    event_id: Option<&str>,
    raw_body: &[u8],
) -> Result<Value, ApiError> {
    let job = get_job_row(&state.pool, job_id)
        .await?
        .filter(|job| job.trigger_type == "webhook" && job.enabled)
        .ok_or_else(|| ApiError::not_found("Webhook not found."))?;
    let secret = decrypt_secret(state, &job)?
        .ok_or_else(|| ApiError::internal("webhook secret missing", "handle_webhook"))?;
    let supplied = signature
        .unwrap_or("")
        .strip_prefix("sha256=")
        .unwrap_or("");
    let expected = sign_hex(&secret, raw_body);
    if supplied.is_empty() || !constant_time_eq(supplied, &expected) {
        return Err(ApiError::forbidden(
            "invalid_signature",
            "The webhook signature is missing or invalid.",
        ));
    }
    let payload = if raw_body.is_empty() {
        json!({})
    } else {
        match serde_json::from_slice::<Value>(raw_body) {
            Ok(value) => value,
            Err(_) => json!({"raw": truncate(&String::from_utf8_lossy(raw_body), 20_000)}),
        }
    };
    if to_json(&payload).len() > 100_000 {
        return Err(ApiError::bad_request(
            "payload_too_large",
            "Webhook payload exceeds 100,000 characters.",
        ));
    }
    let delivery_id = event_id
        .map(|value| value.trim().chars().take(200).collect::<String>())
        .filter(|value| !value.is_empty())
        .unwrap_or_else(|| hex::encode(Sha256::digest(raw_body)));
    let dedupe = format!("webhook:{job_id}:{delivery_id}");
    let existing = sqlx::query_scalar::<_, String>("SELECT id FROM job_run WHERE dedupe_key = ?1")
        .bind(&dedupe)
        .fetch_optional(&state.pool)
        .await
        .map_err(|e| ApiError::internal(e, "webhook dedupe lookup"))?;
    if let Some(run_id) = existing {
        return Ok(
            json!({"accepted": true, "duplicate": true, "run_id": run_id, "job_id": job_id}),
        );
    }
    let run_id = queue_job_run(
        &state.pool,
        &job,
        "webhook",
        &json!({"delivery_id": delivery_id, "payload": payload}),
        None,
        Some(&dedupe),
    )
    .await?;
    if let Some(run_id) = run_id {
        let _ = audit::activity(
            &state.pool,
            "system",
            None,
            "Webhook",
            "job.triggered",
            "job",
            Some(job_id),
            &format!("Webhook triggered job {}", job.name),
        )
        .await;
        Ok(json!({"accepted": true, "duplicate": false, "run_id": run_id, "job_id": job_id}))
    } else {
        Ok(json!({"accepted": true, "duplicate": true, "job_id": job_id}))
    }
}

/// Ingest an event and start every event-triggered job subscribed to its type.
pub async fn ingest_event(
    state: &AppState,
    source: &str,
    event_type: &str,
    dedupe_key: Option<&str>,
    payload: &Value,
    correlation_id: Option<&str>,
) -> Result<Value, ApiError> {
    let source = source.trim();
    let event_type = event_type.trim();
    if source.is_empty() || source.len() > 80 || event_type.is_empty() || event_type.len() > 120 {
        return Err(ApiError::bad_request(
            "invalid_event",
            "Event source and type are required (source <= 80, type <= 120 characters).",
        ));
    }
    if to_json(payload).len() > 100_000 {
        return Err(ApiError::bad_request(
            "payload_too_large",
            "Event payload exceeds 100,000 characters.",
        ));
    }
    let event_id = new_id();
    let now_text = now_iso();
    let inserted = sqlx::query(
        "INSERT OR IGNORE INTO event (id, source, event_type, dedupe_key, payload_json, correlation_id, received_at) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)",
    )
    .bind(&event_id)
    .bind(source)
    .bind(event_type)
    .bind(dedupe_key)
    .bind(to_json(payload))
    .bind(correlation_id)
    .bind(&now_text)
    .execute(&state.pool)
    .await
    .map_err(|e| ApiError::internal(e, "insert event"))?;
    if inserted.rows_affected() == 0 {
        let existing: Option<String> =
            sqlx::query_scalar("SELECT id FROM event WHERE dedupe_key = ?1")
                .bind(dedupe_key)
                .fetch_optional(&state.pool)
                .await
                .map_err(|e| ApiError::internal(e, "read duplicate event"))?;
        return Ok(json!({"duplicate": true, "event_id": existing, "triggered_runs": []}));
    }

    let jobs = sqlx::query("SELECT * FROM job WHERE trigger_type = 'event' AND enabled = 1")
        .fetch_all(&state.pool)
        .await
        .map_err(|e| ApiError::internal(e, "read event jobs"))?;
    let mut triggered_runs = Vec::new();
    for row in jobs {
        let job = JobRow::from_row(&row);
        let subscribed = job
            .trigger_config
            .get("event_type")
            .and_then(Value::as_str)
            .is_some_and(|wanted| wanted == event_type || wanted == "*");
        if !subscribed {
            continue;
        }
        let dedupe = format!("event:{event_id}:{}", job.id);
        if let Some(run_id) = queue_job_run(
            &state.pool,
            &job,
            "event",
            &json!({
                "event_id": event_id,
                "event_type": event_type,
                "source": source,
                "payload": payload,
            }),
            None,
            Some(&dedupe),
        )
        .await?
        {
            triggered_runs.push(json!({"job_id": job.id, "run_id": run_id}));
        }
    }
    let _ = audit::activity(
        &state.pool,
        "system",
        None,
        source,
        "event.received",
        "event",
        Some(&event_id),
        &format!(
            "Received event {event_type}; {} job(s) triggered",
            triggered_runs.len()
        ),
    )
    .await;
    Ok(json!({"duplicate": false, "event_id": event_id, "triggered_runs": triggered_runs}))
}

pub async fn list_events(pool: &SqlitePool, limit: i64) -> Result<Vec<Value>, ApiError> {
    let rows = sqlx::query("SELECT * FROM event ORDER BY received_at DESC LIMIT ?1")
        .bind(limit.clamp(1, 200))
        .fetch_all(pool)
        .await
        .map_err(|e| ApiError::internal(e, "list events"))?;
    Ok(rows
        .iter()
        .map(|row| {
            json!({
                "id": row.get::<String, _>("id"),
                "source": row.get::<String, _>("source"),
                "event_type": row.get::<String, _>("event_type"),
                "dedupe_key": row.get::<Option<String>, _>("dedupe_key"),
                "payload": parse_json(&row.get::<String, _>("payload_json")),
                "correlation_id": row.get::<Option<String>, _>("correlation_id"),
                "received_at": row.get::<String, _>("received_at"),
            })
        })
        .collect())
}

// ---------------------------------------------------------------------------
// Job run execution
// ---------------------------------------------------------------------------

fn init_workflow_state(steps: &[WorkflowStep]) -> Value {
    let mut map = serde_json::Map::new();
    for step in steps {
        map.insert(
            step.id.clone(),
            json!({
                "status": "pending",
                "attempts": 0,
                "task_id": null,
                "result": null,
                "error": null,
                "ready_at": null,
            }),
        );
    }
    json!({
        "steps": Value::Object(map),
        "order": steps.iter().map(|step| step.id.clone()).collect::<Vec<_>>(),
    })
}

fn step_status(state: &Value, id: &str) -> String {
    state["steps"][id]["status"]
        .as_str()
        .unwrap_or("pending")
        .to_owned()
}

fn condition_matches(condition: &Value, reference: &Value) -> bool {
    let text_value = reference
        .get("result")
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_ascii_lowercase();
    if let Some(contains) = condition.get("contains").and_then(Value::as_str) {
        return text_value.contains(&contains.to_ascii_lowercase());
    }
    if let Some(equals) = condition.get("equals").and_then(Value::as_str) {
        return text_value.trim() == equals.trim().to_ascii_lowercase();
    }
    false
}

#[allow(clippy::too_many_arguments)]
async fn finish_job_run(
    state: &AppState,
    run_id: &str,
    job_name: &str,
    job_id: &str,
    success: bool,
    result: Option<&str>,
    error: Option<&str>,
    state_json: &Value,
) -> Result<(), ApiError> {
    let now_text = now_iso();
    sqlx::query(
        "UPDATE job_run SET status = ?1, result = ?2, error = ?3, ended_at = ?4, updated_at = ?4, waiting_task_id = NULL, available_at = NULL, state_json = ?5 WHERE id = ?6",
    )
    .bind(if success { "completed" } else { "failed" })
    .bind(result)
    .bind(error)
    .bind(&now_text)
    .bind(to_json(state_json))
    .bind(run_id)
    .execute(&state.pool)
    .await
    .map_err(|e| ApiError::internal(e, "finish job run"))?;

    let _ = audit::activity(
        &state.pool,
        "system",
        None,
        "Job runner",
        if success {
            "job.completed"
        } else {
            "job.failed"
        },
        "job",
        Some(job_id),
        &format!(
            "Job {job_name} {}",
            if success { "completed" } else { "failed" }
        ),
    )
    .await;
    crate::notifications::notify_job_finished(
        state, job_name, job_id, run_id, success, result, error,
    )
    .await?;
    Ok(())
}

/// Execute one claimed queued job run. The worker calls this only for rows in
/// `queued`; this function atomically claims the row first.
pub async fn process_job_run(state: &AppState, run_id: &str) -> Result<(), ApiError> {
    let now_text = now_iso();
    let claimed = sqlx::query(
        "UPDATE job_run SET status = 'running', started_at = COALESCE(started_at, ?1), updated_at = ?1, available_at = NULL WHERE id = ?2 AND status = 'queued'",
    )
    .bind(&now_text)
    .bind(run_id)
    .execute(&state.pool)
    .await
    .map_err(|e| ApiError::internal(e, "claim job run"))?;
    if claimed.rows_affected() == 0 {
        return Ok(());
    }
    process_claimed_job_run(state, run_id).await
}

/// Execute a job run that the caller has already atomically claimed (status
/// `running`). The scheduler loop claims queued rows and calls this.
pub async fn process_claimed_job_run(state: &AppState, run_id: &str) -> Result<(), ApiError> {
    let row = sqlx::query("SELECT * FROM job_run WHERE id = ?1")
        .bind(run_id)
        .fetch_optional(&state.pool)
        .await
        .map_err(|e| ApiError::internal(e, "read claimed job run"))?;
    let Some(row) = row else { return Ok(()) };
    let job_id: String = row.get("job_id");
    let job = get_job_row(&state.pool, &job_id)
        .await?
        .ok_or_else(|| ApiError::internal("job missing for run", "process_job_run"))?;
    let definition = parse_json(&row.get::<String, _>("definition_snapshot_json"));
    let mut run_state = run_state(&row);
    if let Some(object) = run_state.as_object_mut() {
        object.insert("job_name".to_owned(), json!(job.name));
        object.insert("job_id".to_owned(), json!(job.id));
    }
    let result = match job.kind.as_str() {
        "agent" => process_agent_job(state, &job, &definition, run_id, &row, &mut run_state).await,
        "workflow" => {
            process_workflow_job(state, &job, &definition, run_id, &row, &mut run_state).await
        }
        other => Err(ApiError::internal(
            format!("unsupported job kind {other}"),
            "process_job_run",
        )),
    };
    if let Err(error) = result {
        let _ = finish_job_run(
            state,
            run_id,
            &job.name,
            &job.id,
            false,
            None,
            Some(error.message()),
            &run_state,
        )
        .await;
    }
    Ok(())
}

async fn process_agent_job(
    state: &AppState,
    job: &JobRow,
    definition: &Value,
    run_id: &str,
    row: &sqlx::sqlite::SqliteRow,
    run_state: &mut Value,
) -> Result<(), ApiError> {
    let waiting_task_id: Option<String> = row.get("waiting_task_id");
    if waiting_task_id.is_none() && run_state.get("task_id").is_some() {
        let task_status = run_state
            .get("task_status")
            .and_then(Value::as_str)
            .unwrap_or("failed")
            .to_owned();
        let success = task_status == "completed";
        let task_result = run_state
            .get("task_result")
            .and_then(Value::as_str)
            .map(str::to_owned);
        let task_error = run_state
            .get("task_error")
            .and_then(Value::as_str)
            .map(str::to_owned);
        let task_id = run_state
            .get("task_id")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_owned();
        return finish_job_run(
            state,
            run_id,
            &job.name,
            &job.id,
            success,
            task_result.as_deref().or(Some("")),
            if success {
                None
            } else {
                Some(
                    task_error
                        .as_deref()
                        .unwrap_or("The job task did not complete."),
                )
            },
            run_state,
        )
        .await
        .inspect_err(|_| {
            let _ = task_id;
        });
    }
    if let Some(trigger_task) = waiting_task_id {
        let _ = trigger_task;
        return Ok(());
    }

    let (prompt, title, agent_id, project_id, category) = parse_agent_definition(definition)
        .map_err(|message| ApiError::bad_request("invalid_job", message))?;
    let spec = NewTask {
        title: title.unwrap_or_else(|| truncate(&job.name, 180)),
        description: prompt.clone(),
        category,
        priority: 1,
        project_id: project_id.clone(),
        agent_id: Some(agent_id.unwrap_or_else(|| MAIN_AGENT_ID.to_owned())),
        created_by: "job".to_owned(),
        actor_name: "Scheduler".to_owned(),
        parent_task_id: None,
        parent_run_id: None,
        root_task_id: None,
        root_run_id: None,
        depth: 0,
        trigger_kind: "job".to_owned(),
        context: json!({"job_id": job.id, "job_run_id": run_id}),
        acceptance_criteria: vec![],
        max_depth: None,
        delegated_tools: None,
        chat_id: None,
    };
    let (task_id, _task_run_id, _view) = tasks::create_task_with_run(state, spec).await?;
    let _ = rooms::post_message(
        &state.pool,
        &task_id,
        "owner",
        Some("scheduler"),
        "Scheduler",
        "message",
        &format!("Scheduled job \"{}\":\n\n{prompt}", job.name),
    )
    .await;
    if let Some(object) = run_state.as_object_mut() {
        object.insert("task_id".to_owned(), json!(task_id));
    }
    sqlx::query(
        "UPDATE job_run SET status = 'waiting', waiting_task_id = ?1, state_json = ?2, available_at = NULL, updated_at = ?3 WHERE id = ?4 AND status = 'running'",
    )
    .bind(&task_id)
    .bind(to_json(run_state))
    .bind(now_iso())
    .bind(run_id)
    .execute(&state.pool)
    .await
    .map_err(|e| ApiError::internal(e, "waiting job run"))?;
    Ok(())
}

async fn process_workflow_job(
    state: &AppState,
    job: &JobRow,
    definition: &Value,
    run_id: &str,
    row: &sqlx::sqlite::SqliteRow,
    run_state: &mut Value,
) -> Result<(), ApiError> {
    let steps = parse_workflow_definition(definition)
        .map_err(|message| ApiError::bad_request("invalid_job", message))?;
    if run_state.get("steps").is_none() {
        *run_state = init_workflow_state(&steps);
        if let Some(object) = run_state.as_object_mut() {
            object.insert("job_name".to_owned(), json!(job.name));
            object.insert("job_id".to_owned(), json!(job.id));
        }
    }
    let waiting_task_id: Option<String> = row.get("waiting_task_id");
    if waiting_task_id.is_some() {
        return Ok(());
    }

    let now_text = now_iso();
    let now_dt = now();
    let mut skipped_any = false;

    loop {
        let mut runnable: Option<WorkflowStep> = None;
        for step in &steps {
            if step_status(run_state, &step.id) != "pending" {
                continue;
            }
            let mut blocked = false;
            let mut dep_failed = false;
            for dep in &step.depends_on {
                match step_status(run_state, dep).as_str() {
                    "completed" | "skipped" => {}
                    "failed" => dep_failed = true,
                    _ => blocked = true,
                }
            }
            if dep_failed {
                run_state["steps"][&step.id]["status"] = json!("skipped");
                run_state["steps"][&step.id]["error"] = json!("dependency_failed");
                skipped_any = true;
                continue;
            }
            if blocked {
                continue;
            }
            if let Some(condition) = &step.when {
                let dep = condition.get("step").and_then(Value::as_str).unwrap_or("");
                let dep_status = step_status(run_state, dep);
                if dep_status == "pending" || dep_status == "waiting" {
                    continue;
                }
                if !condition_matches(condition, &run_state["steps"][dep]) {
                    run_state["steps"][&step.id]["status"] = json!("skipped");
                    run_state["steps"][&step.id]["error"] = json!("condition_false");
                    skipped_any = true;
                    continue;
                }
            }
            let ready_at = run_state["steps"][&step.id]["ready_at"]
                .as_str()
                .and_then(parse_time);
            if step.delay_seconds > 0 && ready_at.is_none() {
                let at = crate::util::iso(now_dt + Duration::seconds(step.delay_seconds));
                run_state["steps"][&step.id]["ready_at"] = json!(at);
                continue;
            }
            if let Some(ready) = ready_at
                && ready > now_dt
            {
                continue;
            }
            runnable = Some(step.clone());
            break;
        }

        if let Some(step) = runnable {
            let attempts = run_state["steps"][&step.id]["attempts"]
                .as_i64()
                .unwrap_or(0)
                + 1;
            run_state["steps"][&step.id]["attempts"] = json!(attempts);
            let mut description = step.description.clone();
            let mut dep_context = String::new();
            for dep in &step.depends_on {
                if let Some(result) = run_state["steps"][dep]["result"].as_str()
                    && !result.trim().is_empty()
                {
                    dep_context.push_str(&format!(
                        "\n\nResult from step `{dep}`:\n{}",
                        truncate(result, 2500)
                    ));
                }
            }
            if !dep_context.is_empty() {
                description.push_str("\n\nContext from earlier workflow steps:");
                description.push_str(&dep_context);
            }
            let spec = NewTask {
                title: step
                    .title
                    .clone()
                    .unwrap_or_else(|| format!("{}: {}", job.name, step.id)),
                description,
                category: step.category.clone(),
                priority: 1,
                project_id: definition
                    .get("project_id")
                    .and_then(Value::as_str)
                    .map(str::to_owned),
                agent_id: Some(
                    step.agent_id
                        .clone()
                        .unwrap_or_else(|| MAIN_AGENT_ID.to_owned()),
                ),
                created_by: "job".to_owned(),
                actor_name: "Scheduler".to_owned(),
                parent_task_id: None,
                parent_run_id: None,
                root_task_id: None,
                root_run_id: None,
                depth: 0,
                trigger_kind: "workflow".to_owned(),
                context: json!({"job_id": job.id, "job_run_id": run_id, "step_id": step.id}),
                acceptance_criteria: vec![],
                max_depth: None,
                delegated_tools: None,
                chat_id: None,
            };
            let (task_id, _task_run_id, _view) = tasks::create_task_with_run(state, spec).await?;
            let _ = rooms::post_message(
                &state.pool,
                &task_id,
                "owner",
                Some("scheduler"),
                "Scheduler",
                "message",
                &format!("Workflow job \"{}\" step `{}`", job.name, step.id),
            )
            .await;
            run_state["steps"][&step.id]["status"] = json!("waiting");
            run_state["steps"][&step.id]["task_id"] = json!(task_id);
            run_state["steps"][&step.id]["error"] = Value::Null;
            sqlx::query(
                "UPDATE job_run SET status = 'waiting', waiting_task_id = ?1, state_json = ?2, available_at = NULL, updated_at = ?3 WHERE id = ?4 AND status = 'running'",
            )
            .bind(&task_id)
            .bind(to_json(run_state))
            .bind(&now_text)
            .bind(run_id)
            .execute(&state.pool)
            .await
            .map_err(|e| ApiError::internal(e, "waiting workflow step"))?;
            return Ok(());
        }

        if skipped_any {
            skipped_any = false;
            continue;
        }
        break;
    }

    // No runnable step. Pending steps may be waiting for a delay window.
    let mut earliest_ready: Option<DateTime<Utc>> = None;
    for step in &steps {
        if step_status(run_state, &step.id) == "pending"
            && let Some(ready) = run_state["steps"][&step.id]["ready_at"]
                .as_str()
                .and_then(parse_time)
        {
            earliest_ready = Some(match earliest_ready {
                Some(current) if current <= ready => current,
                _ => ready,
            });
        }
    }
    if let Some(ready) = earliest_ready {
        let delay_ms = (ready - now_dt).num_milliseconds().max(1000);
        let available_at = crate::util::iso(now_dt + Duration::milliseconds(delay_ms));
        sqlx::query(
            "UPDATE job_run SET status = 'queued', available_at = ?1, state_json = ?2, updated_at = ?3 WHERE id = ?4 AND status = 'running'",
        )
        .bind(&available_at)
        .bind(to_json(run_state))
        .bind(&now_text)
        .bind(run_id)
        .execute(&state.pool)
        .await
        .map_err(|e| ApiError::internal(e, "requeue delayed workflow"))?;
        return Ok(());
    }

    let mut failed_step: Option<(String, String)> = None;
    let mut summaries: Vec<String> = Vec::new();
    for step in &steps {
        let st = &run_state["steps"][&step.id];
        match step_status(run_state, &step.id).as_str() {
            "failed" => {
                failed_step = Some((
                    step.id.clone(),
                    st.get("error")
                        .and_then(Value::as_str)
                        .unwrap_or("step failed")
                        .to_owned(),
                ));
            }
            "completed" => summaries.push(format!(
                "[{}] {}",
                step.id,
                truncate(st.get("result").and_then(Value::as_str).unwrap_or(""), 1500)
            )),
            "skipped" => summaries.push(format!("[{}] skipped", step.id)),
            "waiting" => {
                // A waiting step without a waiting_task_id is unrecoverable.
                return finish_job_run(
                    state,
                    run_id,
                    &job.name,
                    &job.id,
                    false,
                    None,
                    Some("Workflow lost track of a waiting step."),
                    run_state,
                )
                .await;
            }
            _ => {}
        }
    }
    if let Some((step_id, error)) = failed_step {
        let message = format!("Workflow step `{step_id}` failed: {error}");
        return finish_job_run(
            state,
            run_id,
            &job.name,
            &job.id,
            false,
            Some(&summaries.join("\n\n")),
            Some(&message),
            run_state,
        )
        .await;
    }
    let summary = if summaries.is_empty() {
        "Workflow finished.".to_owned()
    } else {
        summaries.join("\n\n")
    };
    let _ = now_text;
    finish_job_run(
        state,
        run_id,
        &job.name,
        &job.id,
        true,
        Some(&summary),
        None,
        run_state,
    )
    .await
}

/// Called by the agent worker when a task reaches a terminal state. Wakes
/// every job run that was waiting on this task and advances the workflow state.
pub async fn on_task_finished(state: &AppState, task_id: &str) -> Result<usize, ApiError> {
    let task = sqlx::query("SELECT id, status, result, error FROM task WHERE id = ?1")
        .bind(task_id)
        .fetch_optional(&state.pool)
        .await
        .map_err(|e| ApiError::internal(e, "read finished task for jobs"))?;
    let Some(task) = task else { return Ok(0) };
    let task_status: String = task.get("status");
    if !matches!(task_status.as_str(), "completed" | "failed" | "cancelled") {
        return Ok(0);
    }
    let task_result: Option<String> = task.get("result");
    let task_error: Option<String> = task.get("error");
    let rows = sqlx::query(
        "SELECT r.id, r.state_json, j.kind FROM job_run r JOIN job j ON j.id = r.job_id WHERE r.waiting_task_id = ?1 AND r.status = 'waiting'",
    )
    .bind(task_id)
    .fetch_all(&state.pool)
    .await
    .map_err(|e| ApiError::internal(e, "find job runs waiting on task"))?;
    let mut woken = 0usize;
    for row in rows {
        let run_id: String = row.get("id");
        let kind: String = row.get("kind");
        let mut state_json = parse_json(&row.get::<String, _>("state_json"));
        let now_dt = now();
        if kind == "agent" {
            if let Some(object) = state_json.as_object_mut() {
                object.insert("task_status".to_owned(), json!(task_status));
                object.insert("task_result".to_owned(), json!(task_result));
                object.insert("task_error".to_owned(), json!(task_error));
            }
        } else {
            let mut found_step: Option<String> = None;
            if let Some(steps) = state_json.get("steps").and_then(Value::as_object) {
                for (step_id, step) in steps {
                    if step.get("task_id").and_then(Value::as_str) == Some(task_id) {
                        found_step = Some(step_id.clone());
                        break;
                    }
                }
            }
            if let Some(step_id) = found_step {
                let attempts = state_json["steps"][&step_id]["attempts"]
                    .as_i64()
                    .unwrap_or(1);
                let max_attempts = {
                    // Recover max_attempts from the job definition snapshot.
                    let snapshot: Option<String> = sqlx::query_scalar(
                        "SELECT definition_snapshot_json FROM job_run WHERE id = ?1",
                    )
                    .bind(&run_id)
                    .fetch_optional(&state.pool)
                    .await
                    .map_err(|e| ApiError::internal(e, "read workflow snapshot"))?;
                    snapshot
                        .map(|raw| parse_json(&raw))
                        .and_then(|definition| {
                            parse_workflow_definition(&definition)
                                .ok()
                                .and_then(|steps| {
                                    steps
                                        .into_iter()
                                        .find(|step| step.id == step_id)
                                        .map(|step| step.max_attempts)
                                })
                        })
                        .unwrap_or(1)
                };
                state_json["steps"][&step_id]["task_id"] = Value::Null;
                if task_status == "completed" {
                    state_json["steps"][&step_id]["status"] = json!("completed");
                    state_json["steps"][&step_id]["result"] = json!(task_result);
                    state_json["steps"][&step_id]["error"] = Value::Null;
                } else if attempts < max_attempts {
                    // Bounded retry with a short linear backoff.
                    let backoff = 5 * attempts.max(1);
                    let ready_at = crate::util::iso(now_dt + Duration::seconds(backoff));
                    state_json["steps"][&step_id]["status"] = json!("pending");
                    state_json["steps"][&step_id]["ready_at"] = json!(ready_at);
                    state_json["steps"][&step_id]["error"] = json!(task_error);
                    state_json["steps"][&step_id]["result"] = Value::Null;
                } else {
                    state_json["steps"][&step_id]["status"] = json!("failed");
                    state_json["steps"][&step_id]["error"] = json!(
                        task_error
                            .clone()
                            .unwrap_or_else(|| "Step task failed.".to_owned())
                    );
                }
            }
        }
        sqlx::query(
            "UPDATE job_run SET status = 'queued', waiting_task_id = NULL, state_json = ?1, available_at = ?2, updated_at = ?2 WHERE id = ?3 AND status = 'waiting'",
        )
        .bind(to_json(&state_json))
        .bind(now_iso())
        .bind(&run_id)
        .execute(&state.pool)
        .await
        .map_err(|e| ApiError::internal(e, "wake job run after task"))?;
        woken += 1;
    }
    Ok(woken)
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::TimeZone;

    fn utc(y: i32, m: u32, d: u32, h: u32, min: u32) -> DateTime<Utc> {
        Utc.with_ymd_and_hms(y, m, d, h, min, 0).single().unwrap()
    }

    #[test]
    fn cron_advances_minutes_and_hours() {
        let spec = parse_cron("*/15 9-10 * * 1-5").unwrap();
        let next = next_occurrence(&spec, chrono_tz::UTC, utc(2026, 6, 1, 9, 7)).unwrap();
        assert_eq!(next, utc(2026, 6, 1, 9, 15));
        let after = next_occurrence(&spec, chrono_tz::UTC, utc(2026, 6, 1, 10, 45)).unwrap();
        assert_eq!(after, utc(2026, 6, 2, 9, 0));
    }

    #[test]
    fn cron_dom_and_dow_use_or_when_both_restricted() {
        // 1st of month OR Monday.
        let spec = parse_cron("0 8 1 * 1").unwrap();
        let next = next_occurrence(&spec, chrono_tz::UTC, utc(2026, 6, 2, 0, 0)).unwrap();
        // 2026-06-01 was a Monday; next Monday is 2026-06-08.
        assert_eq!(next, utc(2026, 6, 8, 8, 0));
    }

    #[test]
    fn cron_timezone_respects_offset_and_dst() {
        let tz: Tz = "Europe/Amsterdam".parse().unwrap();
        let spec = parse_cron("30 9 * * *").unwrap();
        // Winter: 09:30 CET = 08:30 UTC.
        let winter = next_occurrence(&spec, tz, utc(2026, 1, 10, 0, 0)).unwrap();
        assert_eq!(winter, utc(2026, 1, 10, 8, 30));
        // Summer: 09:30 CEST = 07:30 UTC.
        let summer = next_occurrence(&spec, tz, utc(2026, 7, 10, 0, 0)).unwrap();
        assert_eq!(summer, utc(2026, 7, 10, 7, 30));
    }

    #[test]
    fn cron_spring_forward_gap_does_not_fire_at_a_nonexistent_time() {
        let tz: Tz = "Europe/Amsterdam".parse().unwrap();
        let spec = parse_cron("30 2 * * *").unwrap();
        // On 2026-03-29 clocks jump 02:00 -> 03:00, so 02:30 does not exist.
        let next = next_occurrence(&spec, tz, utc(2026, 3, 28, 12, 0)).unwrap();
        assert_eq!(next, utc(2026, 3, 30, 0, 30));
    }

    #[test]
    fn invalid_cron_is_rejected() {
        assert!(parse_cron("* * * *").is_err());
        assert!(parse_cron("61 * * * *").is_err());
        assert!(parse_cron("*/0 * * * *").is_err());
        assert!(parse_cron("5-1 * * * *").is_err());
    }

    #[test]
    fn workflow_validation_rejects_cycles_and_unknown_steps() {
        let cyclic = json!({"steps": [
            {"id": "a", "description": "Do A", "depends_on": ["b"]},
            {"id": "b", "description": "Do B", "depends_on": ["a"]}
        ]});
        assert!(
            parse_workflow_definition(&cyclic)
                .unwrap_err()
                .contains("cycle")
        );
        let unknown =
            json!({"steps": [{"id": "a", "description": "Do A", "depends_on": ["missing"]}]});
        assert!(
            parse_workflow_definition(&unknown)
                .unwrap_err()
                .contains("unknown")
        );
        let good = json!({"steps": [
            {"id": "a", "description": "Do A"},
            {"id": "b", "description": "Do B", "depends_on": ["a"], "when": {"step": "a", "contains": "yes"}}
        ]});
        assert_eq!(parse_workflow_definition(&good).unwrap().len(), 2);
    }

    #[test]
    fn workflow_state_starts_with_every_step_pending() {
        let steps =
            parse_workflow_definition(&json!({"steps": [{"id": "a", "description": "Do A"}]}))
                .unwrap();
        let state = init_workflow_state(&steps);
        assert_eq!(state["steps"]["a"]["status"], "pending");
    }
}
