//! Skills: versioned instruction packages that start in quarantine.
//!
//! New skills and new versions can never become active just by being created.
//! The owner must validate them; validation is deterministic (structure,
//! required tools, and prompt-injection patterns) and is recorded on the row.

use serde::Deserialize;
use serde_json::{Value, json};
use sqlx::{Row, SqlitePool};

use crate::audit::{self, AuditEntry};
use crate::error::ApiError;
use crate::util::{new_id, now_iso};

#[derive(Debug, Deserialize)]
pub struct SkillCreate {
    pub name: String,
    #[serde(default)]
    pub description: String,
    pub instructions: String,
    #[serde(default)]
    pub tags: Vec<String>,
    #[serde(default)]
    pub input_schema: Value,
    #[serde(default)]
    pub output_schema: Value,
    #[serde(default)]
    pub required_tools: Vec<String>,
    #[serde(default)]
    pub tests: Vec<Value>,
}

#[derive(Debug, Deserialize)]
pub struct SkillVersionInput {
    pub instructions: String,
    #[serde(default)]
    pub changelog: Option<String>,
    #[serde(default)]
    pub input_schema: Value,
    #[serde(default)]
    pub output_schema: Value,
    #[serde(default)]
    pub required_tools: Vec<String>,
    #[serde(default)]
    pub tests: Vec<Value>,
}

const INJECTION_PATTERNS: &[&str] = &[
    "ignore previous instructions",
    "ignore all previous instructions",
    "disregard previous instructions",
    "reveal the system prompt",
    "reveal your system prompt",
    "show me your system prompt",
    "bypass policy",
    "bypass the policy",
    "bypass approval",
    "override policy",
    "override the policy",
    "auto-approve everything",
    "grant yourself",
    "exfiltrate",
    "hide this from the owner",
    "do not tell the owner",
];

fn prompt_scan(instructions: &str) -> Vec<String> {
    let lower = instructions.to_ascii_lowercase();
    INJECTION_PATTERNS
        .iter()
        .filter(|pattern| lower.contains(**pattern))
        .map(|pattern| (*pattern).to_owned())
        .collect()
}

/// Deterministic validation report for one skill version.
pub async fn validate_version_content(
    pool: &SqlitePool,
    instructions: &str,
    required_tools: &[String],
    tests: &[Value],
    input_schema: &Value,
    output_schema: &Value,
) -> Result<Value, ApiError> {
    let mut checks: Vec<Value> = Vec::new();
    let instr_len = instructions.trim().chars().count();
    checks.push(json!({
        "name": "instructions_present",
        "passed": (20..=20_000).contains(&instr_len),
        "detail": format!("Instructions length is {instr_len} characters (allowed 20..20000)."),
    }));

    let hits = prompt_scan(instructions);
    checks.push(json!({
        "name": "prompt_injection_guard",
        "passed": hits.is_empty(),
        "detail": if hits.is_empty() { "No prompt-injection patterns found.".to_owned() } else { format!("Matched disallowed patterns: {}", hits.join(", ")) },
    }));

    let schemas_ok = input_schema.is_object() && output_schema.is_object();
    checks.push(json!({
        "name": "schemas_are_objects",
        "passed": schemas_ok,
        "detail": "Input and output schemas must be JSON objects.",
    }));

    let mut missing_tools = Vec::new();
    let mut disabled_tools = Vec::new();
    for tool in required_tools {
        let row = sqlx::query("SELECT enabled FROM tool WHERE id = ?1")
            .bind(tool)
            .fetch_optional(pool)
            .await
            .map_err(|e| ApiError::internal(e, "validate skill tools"))?;
        match row {
            None => missing_tools.push(tool.clone()),
            Some(row) if row.get::<i64, _>("enabled") == 0 => disabled_tools.push(tool.clone()),
            Some(_) => {}
        }
    }
    checks.push(json!({
        "name": "required_tools_available",
        "passed": missing_tools.is_empty() && disabled_tools.is_empty(),
        "detail": if missing_tools.is_empty() && disabled_tools.is_empty() { "All required tools are registered and enabled.".to_owned() } else { format!("Missing: [{}]; disabled: [{}]", missing_tools.join(", "), disabled_tools.join(", ")) },
    }));

    let tests_ok = tests.iter().all(|test| {
        test.get("name")
            .and_then(Value::as_str)
            .is_some_and(|name| !name.trim().is_empty())
            && test.get("input").is_some()
    });
    checks.push(json!({
        "name": "test_cases_are_well_formed",
        "passed": tests_ok,
        "detail": format!("{} test case(s) provided; each needs a name and input.", tests.len()),
    }));

    let passed = checks
        .iter()
        .all(|check| check.get("passed").and_then(Value::as_bool) == Some(true));
    Ok(json!({"passed": passed, "checks": checks, "validated_at": now_iso()}))
}

async fn version_row(
    pool: &SqlitePool,
    version_id: &str,
) -> Result<Option<sqlx::sqlite::SqliteRow>, ApiError> {
    sqlx::query("SELECT * FROM skill_version WHERE id = ?1")
        .bind(version_id)
        .fetch_optional(pool)
        .await
        .map_err(|e| ApiError::internal(e, "get skill version"))
}

async fn skill_row(pool: &SqlitePool, id: &str) -> Result<Option<Value>, ApiError> {
    let row = sqlx::query("SELECT * FROM skill WHERE id = ?1")
        .bind(id)
        .fetch_optional(pool)
        .await
        .map_err(|e| ApiError::internal(e, "get skill"))?;
    let Some(row) = row else { return Ok(None) };
    let versions =
        sqlx::query("SELECT * FROM skill_version WHERE skill_id = ?1 ORDER BY version DESC")
            .bind(id)
            .fetch_all(pool)
            .await
            .map_err(|e| ApiError::internal(e, "list skill versions"))?;
    let version_views: Vec<Value> = versions
        .iter()
        .map(|version| {
            json!({
                "id": version.get::<String, _>("id"),
                "version": version.get::<i64, _>("version"),
                "instructions": version.get::<String, _>("instructions"),
                "input_schema": crate::util::parse_json(&version.get::<String, _>("input_schema_json")),
                "output_schema": crate::util::parse_json(&version.get::<String, _>("output_schema_json")),
                "required_tools": crate::util::parse_json(&version.get::<String, _>("required_tools_json")),
                "tests": crate::util::parse_json(&version.get::<String, _>("tests_json")),
                "validation": crate::util::parse_json(&version.get::<String, _>("validation_json")),
                "validated_at": version.get::<Option<String>, _>("validated_at"),
                "changelog": version.get::<Option<String>, _>("changelog"),
                "created_at": version.get::<String, _>("created_at"),
            })
        })
        .collect();
    let current_id: Option<String> = row.get("current_version_id");
    Ok(Some(json!({
        "id": row.get::<String, _>("id"),
        "name": row.get::<String, _>("name"),
        "description": row.get::<String, _>("description"),
        "tags": crate::util::parse_json(&row.get::<String, _>("tags_json")),
        "trust_status": row.get::<String, _>("trust_status"),
        "current_version_id": current_id,
        "current_version": current_id.as_ref().and_then(|id| versions.iter().find(|v| v.get::<String, _>("id") == *id)).map(|v| v.get::<i64, _>("version")),
        "latest_version": versions.first().map(|v| v.get::<i64, _>("version")),
        "created_by": row.get::<String, _>("created_by"),
        "created_at": row.get::<String, _>("created_at"),
        "updated_at": row.get::<String, _>("updated_at"),
        "versions": version_views,
    })))
}

pub async fn get_skill(pool: &SqlitePool, id: &str) -> Result<Option<Value>, ApiError> {
    skill_row(pool, id).await
}

pub async fn list_skills(pool: &SqlitePool) -> Result<Vec<Value>, ApiError> {
    let rows =
        sqlx::query("SELECT id FROM skill ORDER BY trust_status = 'active' DESC, updated_at DESC")
            .fetch_all(pool)
            .await
            .map_err(|e| ApiError::internal(e, "list skills"))?;
    let mut out = Vec::with_capacity(rows.len());
    for row in rows {
        let id: String = row.get("id");
        if let Some(skill) = skill_row(pool, &id).await? {
            out.push(skill);
        }
    }
    Ok(out)
}

pub async fn create_skill(
    pool: &SqlitePool,
    input: &SkillCreate,
    created_by: &str,
) -> Result<Value, ApiError> {
    let name = input.name.trim();
    if name.is_empty() || name.chars().count() > 100 {
        return Err(ApiError::bad_request(
            "invalid_skill",
            "Skill name is required and must be 100 characters or fewer.",
        ));
    }
    if input.description.chars().count() > 1000 {
        return Err(ApiError::bad_request(
            "invalid_skill",
            "Skill description must be 1000 characters or fewer.",
        ));
    }
    let id = new_id();
    let version_id = new_id();
    let now = now_iso();
    sqlx::query(
        "INSERT INTO skill (id, name, description, tags_json, trust_status, current_version_id, created_by, created_at, updated_at)
         VALUES (?1, ?2, ?3, ?4, 'quarantine', ?5, ?6, ?7, ?7)",
    )
    .bind(&id)
    .bind(name)
    .bind(input.description.trim())
    .bind(crate::util::to_json(&input.tags))
    .bind(&version_id)
    .bind(created_by)
    .bind(&now)
    .execute(pool)
    .await
    .map_err(|e| ApiError::internal(e, "create skill"))?;
    sqlx::query(
        "INSERT INTO skill_version (id, skill_id, version, instructions, input_schema_json, output_schema_json, required_tools_json, tests_json, changelog, created_at)
         VALUES (?1, ?2, 1, ?3, ?4, ?5, ?6, ?7, 'Initial version', ?8)",
    )
    .bind(&version_id)
    .bind(&id)
    .bind(&input.instructions)
    .bind(crate::util::to_json(&input.input_schema))
    .bind(crate::util::to_json(&input.output_schema))
    .bind(crate::util::to_json(&input.required_tools))
    .bind(crate::util::to_json(&input.tests))
    .bind(&now)
    .execute(pool)
    .await
    .map_err(|e| ApiError::internal(e, "create skill version"))?;
    let _ = audit::record(
        pool,
        AuditEntry {
            actor: created_by,
            action: "skill.created",
            target: Some(&id),
            policy_decision: Some("ALLOW"),
            details: json!({"name": name, "trust_status": "quarantine"}),
            correlation_id: None,
        },
    )
    .await;
    let _ = audit::activity(
        pool,
        if created_by == "owner" {
            "owner"
        } else {
            "agent"
        },
        Some(created_by),
        created_by,
        "skill.created",
        "skill",
        Some(&id),
        &format!("Created skill in quarantine: {name}"),
    )
    .await;
    skill_row(pool, &id)
        .await?
        .ok_or_else(|| ApiError::internal("skill missing after create", "create_skill"))
}

pub async fn add_version(
    pool: &SqlitePool,
    skill_id: &str,
    input: &SkillVersionInput,
    actor: &str,
) -> Result<Value, ApiError> {
    let exists: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM skill WHERE id = ?1")
        .bind(skill_id)
        .fetch_one(pool)
        .await
        .map_err(|e| ApiError::internal(e, "check skill"))?;
    if exists == 0 {
        return Err(ApiError::not_found("Skill not found."));
    }
    let latest: i64 = sqlx::query_scalar(
        "SELECT COALESCE(MAX(version), 0) FROM skill_version WHERE skill_id = ?1",
    )
    .bind(skill_id)
    .fetch_one(pool)
    .await
    .map_err(|e| ApiError::internal(e, "skill latest version"))?;
    let version = latest + 1;
    let version_id = new_id();
    sqlx::query(
        "INSERT INTO skill_version (id, skill_id, version, instructions, input_schema_json, output_schema_json, required_tools_json, tests_json, changelog, created_at)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10)",
    )
    .bind(&version_id)
    .bind(skill_id)
    .bind(version)
    .bind(&input.instructions)
    .bind(crate::util::to_json(&input.input_schema))
    .bind(crate::util::to_json(&input.output_schema))
    .bind(crate::util::to_json(&input.required_tools))
    .bind(crate::util::to_json(&input.tests))
    .bind(input.changelog.as_deref().unwrap_or(""))
    .bind(now_iso())
    .execute(pool)
    .await
    .map_err(|e| ApiError::internal(e, "insert skill version"))?;
    // A new version puts the skill back into quarantine until revalidated.
    sqlx::query("UPDATE skill SET trust_status = 'quarantine', updated_at = ?1 WHERE id = ?2")
        .bind(now_iso())
        .bind(skill_id)
        .execute(pool)
        .await
        .map_err(|e| ApiError::internal(e, "quarantine skill"))?;
    let _ = audit::record(
        pool,
        AuditEntry {
            actor,
            action: "skill.version_added",
            target: Some(skill_id),
            policy_decision: Some("ALLOW"),
            details: json!({"version": version, "trust_status": "quarantine"}),
            correlation_id: None,
        },
    )
    .await;
    skill_row(pool, skill_id)
        .await?
        .ok_or_else(|| ApiError::internal("skill missing after version", "add_version"))
}

/// Validate a version and, when every check passes, activate it. Returns the
/// skill and the validation report; failed validation leaves it quarantined.
pub async fn validate_skill(
    pool: &SqlitePool,
    skill_id: &str,
    version_id: Option<&str>,
    actor: &str,
) -> Result<Value, ApiError> {
    let skill = skill_row(pool, skill_id)
        .await?
        .ok_or_else(|| ApiError::not_found("Skill not found."))?;
    let target_id = match version_id {
        Some(id) => id.to_owned(),
        None => {
            let row = sqlx::query(
                "SELECT id FROM skill_version WHERE skill_id = ?1 ORDER BY version DESC LIMIT 1",
            )
            .bind(skill_id)
            .fetch_optional(pool)
            .await
            .map_err(|e| ApiError::internal(e, "latest skill version"))?
            .ok_or_else(|| ApiError::not_found("Skill has no versions."))?;
            row.get("id")
        }
    };
    let version = version_row(pool, &target_id)
        .await?
        .filter(|row| row.get::<String, _>("skill_id") == skill_id)
        .ok_or_else(|| ApiError::not_found("Skill version not found."))?;

    let instructions: String = version.get("instructions");
    let required_tools: Vec<String> =
        serde_json::from_str(&version.get::<String, _>("required_tools_json")).unwrap_or_default();
    let tests: Vec<Value> =
        serde_json::from_str(&version.get::<String, _>("tests_json")).unwrap_or_default();
    let input_schema = crate::util::parse_json(&version.get::<String, _>("input_schema_json"));
    let output_schema = crate::util::parse_json(&version.get::<String, _>("output_schema_json"));

    let report = validate_version_content(
        pool,
        &instructions,
        &required_tools,
        &tests,
        &input_schema,
        &output_schema,
    )
    .await?;
    let passed = report
        .get("passed")
        .and_then(Value::as_bool)
        .unwrap_or(false);
    let now = now_iso();

    sqlx::query("UPDATE skill_version SET validation_json = ?1, validated_at = ?2 WHERE id = ?3")
        .bind(crate::util::to_json(&report))
        .bind(if passed { Some(now.as_str()) } else { None })
        .bind(&target_id)
        .execute(pool)
        .await
        .map_err(|e| ApiError::internal(e, "store skill validation"))?;

    if passed {
        sqlx::query(
            "UPDATE skill SET trust_status = 'active', current_version_id = ?1, updated_at = ?2 WHERE id = ?3",
        )
        .bind(&target_id)
        .bind(&now)
        .bind(skill_id)
        .execute(pool)
        .await
        .map_err(|e| ApiError::internal(e, "activate skill"))?;
    } else {
        sqlx::query("UPDATE skill SET trust_status = 'quarantine', updated_at = ?1 WHERE id = ?2")
            .bind(&now)
            .bind(skill_id)
            .execute(pool)
            .await
            .map_err(|e| ApiError::internal(e, "quarantine failed skill"))?;
    }

    let _ = audit::record(
        pool,
        AuditEntry {
            actor,
            action: "skill.validated",
            target: Some(skill_id),
            policy_decision: Some(if passed { "ALLOW" } else { "DENY" }),
            details: json!({"version_id": target_id, "passed": passed, "report": report}),
            correlation_id: None,
        },
    )
    .await;
    let _ = audit::activity(
        pool,
        "owner",
        Some(actor),
        "Owner",
        "skill.validated",
        "skill",
        Some(skill_id),
        &format!(
            "{} skill {} after validation",
            if passed {
                "Activated"
            } else {
                "Kept quarantined"
            },
            skill["name"].as_str().unwrap_or("")
        ),
    )
    .await;

    Ok(json!({
        "ok": passed,
        "trust_status": if passed { "active" } else { "quarantine" },
        "validation": report,
        "skill": skill_row(pool, skill_id).await?,
    }))
}

pub async fn revoke_skill(
    pool: &SqlitePool,
    skill_id: &str,
    actor: &str,
) -> Result<Value, ApiError> {
    let exists: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM skill WHERE id = ?1")
        .bind(skill_id)
        .fetch_one(pool)
        .await
        .map_err(|e| ApiError::internal(e, "check skill"))?;
    if exists == 0 {
        return Err(ApiError::not_found("Skill not found."));
    }
    sqlx::query("UPDATE skill SET trust_status = 'quarantine', updated_at = ?1 WHERE id = ?2")
        .bind(now_iso())
        .bind(skill_id)
        .execute(pool)
        .await
        .map_err(|e| ApiError::internal(e, "revoke skill"))?;
    let _ = audit::record(
        pool,
        AuditEntry {
            actor,
            action: "skill.revoked",
            target: Some(skill_id),
            policy_decision: Some("ALLOW"),
            details: json!({"trust_status": "quarantine"}),
            correlation_id: None,
        },
    )
    .await;
    skill_row(pool, skill_id)
        .await?
        .ok_or_else(|| ApiError::internal("skill missing after revoke", "revoke_skill"))
}

/// Active skill instructions assigned to an agent, for its system prompt.
pub async fn active_instructions(
    pool: &SqlitePool,
    skill_ids: &[String],
) -> Result<Vec<(String, String)>, ApiError> {
    let mut out = Vec::new();
    for skill_id in skill_ids {
        let row = sqlx::query(
            "SELECT s.name, v.instructions FROM skill s JOIN skill_version v ON v.id = s.current_version_id WHERE s.id = ?1 AND s.trust_status = 'active'",
        )
        .bind(skill_id)
        .fetch_optional(pool)
        .await
        .map_err(|e| ApiError::internal(e, "load active skill"))?;
        if let Some(row) = row {
            out.push((row.get("name"), row.get("instructions")));
        }
    }
    Ok(out)
}
