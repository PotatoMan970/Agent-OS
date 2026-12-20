//! Deterministic risk scoring and hard-deny policy.
//!
//! The model supplies tool arguments only. It can never supply a policy
//! decision, a risk score, or an approval. Every call is evaluated here from
//! the tool's static risk metadata, the agent's versioned permissions, the
//! owner's settings, and the arguments themselves.

use std::net::{IpAddr, Ipv4Addr};

use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use url::{Host, Url};

use crate::agents::{AgentView, MAIN_AGENT_ID, template_input};
use crate::settings::{AXES, Settings};
use crate::util::truncate;

pub const SHELL_COMMANDS: &[&str] = &[
    "ls", "cat", "head", "tail", "wc", "grep", "find", "python3", "node", "cargo", "rustc", "git",
    "make",
];

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PolicyDecision {
    /// `allow`, `require_approval`, or `deny`.
    pub decision: String,
    pub band: String,
    pub risk_score: i64,
    pub risk: Value,
    pub reason_codes: Vec<String>,
    pub constraints: Value,
}

impl PolicyDecision {
    pub fn is_denied(&self) -> bool {
        self.decision == "deny"
    }
    pub fn requires_approval(&self) -> bool {
        self.decision == "require_approval"
    }
}

/// Score the eight risk axes (each 0..=3) using the owner's normalized weights.
pub fn score_risk(metadata: &Value, settings: &Settings) -> (i64, String, Value) {
    let axes = metadata.get("axes").cloned().unwrap_or(Value::Null);
    let weights = &settings.risk.weights;
    let total_weight: f64 = AXES
        .iter()
        .filter_map(|axis| weights.get(*axis))
        .filter(|weight| weight.is_finite() && **weight >= 0.0)
        .sum();
    let mut weighted = 0.0;
    let mut breakdown = serde_json::Map::new();
    for axis in AXES {
        let raw = axes
            .get(axis)
            .and_then(Value::as_f64)
            .unwrap_or(0.0)
            .clamp(0.0, 3.0);
        let weight = weights.get(axis).copied().unwrap_or(0.0).max(0.0);
        let normalized = if total_weight > 0.0 {
            weight / total_weight
        } else {
            0.0
        };
        weighted += normalized * (raw / 3.0);
        breakdown.insert(axis.to_owned(), json!({"value": raw, "weight": normalized}));
    }
    let score = (weighted * 100.0).round().clamp(0.0, 100.0) as i64;
    let bands = settings.risk.bands;
    let band = if score <= bands.autonomous_max {
        "low"
    } else if score <= bands.controlled_max {
        "medium"
    } else if score <= bands.approval_max {
        "high"
    } else {
        "critical"
    };
    (
        score,
        band.to_owned(),
        json!({"axes": breakdown, "raw_score": weighted * 100.0, "score": score}),
    )
}

fn arg_str<'a>(args: &'a Value, key: &str) -> Option<&'a str> {
    args.get(key).and_then(Value::as_str)
}

fn arg_bool(args: &Value, key: &str) -> Option<bool> {
    args.get(key).and_then(Value::as_bool)
}

fn caller_can_delegate(agent: &AgentView) -> bool {
    agent
        .permissions
        .get("can_delegate")
        .and_then(Value::as_bool)
        .unwrap_or(false)
}

/// Relative workspace paths only: no absolute paths, drive prefixes, NULs, or
/// parent traversal. Both slash styles are treated as separators.
pub fn validate_relative_path(path: &str, allow_empty: bool) -> Result<(), &'static str> {
    if path.len() > 512 {
        return Err("path_too_long");
    }
    if path.contains('\0') {
        return Err("invalid_path");
    }
    if path.starts_with('/') || path.starts_with('\\') || path.contains(':') {
        return Err("absolute_path_denied");
    }
    let mut has_component = false;
    for component in path.split(['/', '\\']) {
        match component {
            "" | "." => {}
            ".." => return Err("path_traversal_denied"),
            _ => has_component = true,
        }
    }
    if !allow_empty && !has_component {
        return Err("empty_path");
    }
    Ok(())
}

/// Credential stores and key material are never readable or writable by tools,
/// even inside an authorized workspace.
pub fn is_sensitive_path(path: &str) -> bool {
    let lower = path.to_ascii_lowercase();
    let components: Vec<&str> = lower
        .split(['/', '\\'])
        .filter(|part| !part.is_empty() && *part != ".")
        .collect();
    let file = components.last().copied().unwrap_or("");
    if file == ".env" || file.starts_with(".env.") {
        return true;
    }
    if matches!(
        file,
        ".netrc"
            | ".npmrc"
            | ".pypirc"
            | "id_rsa"
            | "id_ed25519"
            | "id_ecdsa"
            | "credentials"
            | "credentials.json"
            | "secrets.json"
            | "shadow"
            | "passwd"
    ) {
        return true;
    }
    if file.ends_with(".pem") || file.ends_with(".key") || file == "authorized_keys" {
        return true;
    }
    components
        .iter()
        .any(|part| matches!(*part, ".ssh" | ".aws" | ".gnupg" | ".kube" | ".docker"))
}

/// Paths inside the Agent OS source tree that self-improvement tasks must not
/// read or write through file tools. `data/` holds the private database and
/// backups, `.git/` holds history, and `target/` holds build output.
pub fn self_edit_path_blocked(path: &str) -> bool {
    let lower = path.to_ascii_lowercase();
    let components: Vec<&str> = lower
        .split(['/', '\\'])
        .filter(|part| !part.is_empty() && *part != ".")
        .collect();
    if components.iter().any(|part| {
        matches!(
            *part,
            ".git" | "data" | "target" | "node_modules" | ".cargo"
        )
    }) {
        return true;
    }
    components.len() >= 3
        && components[0] == "apps"
        && components[1] == "web"
        && components[2] == "dist"
}

/// Tools that change code or run programs during a self-edit task. These
/// always need explicit owner approval, even when risky mode is on.
pub fn self_edit_requires_owner_approval(tool_id: &str) -> bool {
    matches!(tool_id, "fs.write" | "shell.exec" | "runner.exec")
}

fn ip_is_blocked(ip: IpAddr, allow_private: bool) -> bool {
    match ip {
        IpAddr::V4(v4) => v4_is_blocked(v4, allow_private),
        IpAddr::V6(v6) => {
            if let Some(mapped) = v6.to_ipv4_mapped() {
                return v4_is_blocked(mapped, allow_private);
            }
            let segments = v6.segments();
            // Always block link-local, unspecified, loopback-ish, multicast,
            // and IPv4-compatible special ranges.
            if v6.is_loopback()
                || v6.is_unspecified()
                || v6.is_multicast()
                || (segments[0] & 0xffc0) == 0xfe80
                || (segments[0] & 0xffc0) == 0xfec0
            {
                return true;
            }
            let unique_local = (segments[0] & 0xfe00) == 0xfc00;
            let documentation = segments[0] == 0x2001 && segments[1] == 0x0db8;
            if unique_local {
                return !allow_private;
            }
            documentation
        }
    }
}

fn v4_is_blocked(ip: Ipv4Addr, allow_private: bool) -> bool {
    // Link-local (cloud metadata), unspecified, multicast, broadcast, and
    // documentation ranges are always blocked.
    if ip.is_link_local()
        || ip.is_unspecified()
        || ip.is_multicast()
        || ip.is_broadcast()
        || ip.is_documentation()
        || ip.octets()[0] == 0
    {
        return true;
    }
    let private = ip.is_loopback()
        || ip.is_private()
        || ip.octets()[0] == 100 && (ip.octets()[1] & 0xc0) == 64;
    if private {
        return !allow_private;
    }
    false
}

fn domain_is_blocked(domain: &str) -> bool {
    let host = domain.trim_end_matches('.').to_ascii_lowercase();
    host == "localhost"
        || host.ends_with(".localhost")
        || host.ends_with(".local")
        || host.ends_with(".internal")
        || host.ends_with(".home.arpa")
        || host == "metadata.google.internal"
        || host == "metadata.azure.internal"
        || host == "instance-data"
}

/// Deterministic URL rule used by policy and re-checked at execution time.
/// DNS answers are validated separately right before a connection is made.
pub fn check_url(raw: &str, allow_private: bool) -> Result<Url, &'static str> {
    let parsed = Url::parse(raw.trim()).map_err(|_| "invalid_url")?;
    if !matches!(parsed.scheme(), "http" | "https") {
        return Err("url_scheme_denied");
    }
    if !parsed.username().is_empty() || parsed.password().is_some() {
        return Err("url_credentials_denied");
    }
    match parsed.host() {
        None => Err("missing_url_host"),
        Some(Host::Domain(domain)) => {
            if domain_is_blocked(domain) {
                Err("private_network_denied")
            } else {
                Ok(parsed)
            }
        }
        Some(Host::Ipv4(ip)) => {
            if v4_is_blocked(ip, allow_private) {
                Err("private_network_denied")
            } else {
                Ok(parsed)
            }
        }
        Some(Host::Ipv6(ip)) => {
            if ip_is_blocked(IpAddr::V6(ip), allow_private) {
                Err("private_network_denied")
            } else {
                Ok(parsed)
            }
        }
    }
}

/// Validate every resolved address for a host before connecting. This closes
/// the DNS-rebinding gap that string-level URL checks alone leave open.
pub fn resolved_ips_allowed(ips: &[IpAddr], allow_private: bool) -> bool {
    !ips.is_empty() && ips.iter().all(|ip| !ip_is_blocked(*ip, allow_private))
}

fn string_list(value: Option<&Value>) -> Vec<String> {
    value
        .and_then(Value::as_array)
        .map(|items| {
            items
                .iter()
                .filter_map(Value::as_str)
                .map(str::to_owned)
                .collect()
        })
        .unwrap_or_default()
}

fn requested_tools_subset(agent: &AgentView, requested: &[String]) -> bool {
    requested.iter().all(|tool| agent.tools.contains(tool))
}

fn denies_for_args(
    tool_id: &str,
    agent: &AgentView,
    args: &Value,
    settings: &Settings,
    self_edit: bool,
) -> Vec<String> {
    let mut denies = Vec::new();
    let allow_private = settings.risk.allow_private_network;

    // Arguments must be an object. Unknown shapes are rejected by handlers;
    // here we require a structured object so risk rules are meaningful.
    if !args.is_object() {
        denies.push("arguments_not_object".to_owned());
        return denies;
    }

    for key in [
        "policy_override",
        "bypass_policy",
        "override_policy",
        "auto_approve",
        "approval_required",
        "approved",
        "risk_score",
    ] {
        if args.get(key).is_some() {
            denies.push("policy_override_attempt".to_owned());
            break;
        }
    }

    match tool_id {
        "agent.create" => {
            let template = arg_str(args, "template");
            let (requested_tools, requested_permissions) = if let Some(key) = template {
                match template_input(key) {
                    Some(input) => {
                        if (arg_bool(args, "can_delegate") == Some(true)
                            || args
                                .get("permissions")
                                .and_then(|p| p.get("can_delegate"))
                                .and_then(Value::as_bool)
                                == Some(true))
                            && !caller_can_delegate(agent)
                        {
                            denies.push("privilege_escalation".to_owned());
                        }
                        (input.tools, input.permissions)
                    }
                    None => {
                        denies.push("unknown_template".to_owned());
                        (Vec::new(), json!({}))
                    }
                }
            } else {
                (
                    string_list(args.get("tools")),
                    args.get("permissions")
                        .cloned()
                        .unwrap_or_else(|| json!({})),
                )
            };
            if !requested_tools_subset(agent, &requested_tools) {
                denies.push("privilege_escalation".to_owned());
            }
            if requested_permissions
                .get("can_delegate")
                .and_then(Value::as_bool)
                == Some(true)
                && !caller_can_delegate(agent)
            {
                denies.push("privilege_escalation".to_owned());
            }
            if args.get("supervisor_id").is_some() {
                denies.push("supervisor_assignment_denied".to_owned());
            }
        }
        "agent.update" => {
            if arg_str(args, "agent_id") == Some(MAIN_AGENT_ID) {
                denies.push("main_agent_protected".to_owned());
            }
            let requested = string_list(args.get("tools"));
            if !requested.is_empty() && !requested_tools_subset(agent, &requested) {
                denies.push("privilege_escalation".to_owned());
            }
            if args.get("permissions").is_some() || args.get("model_policy").is_some() {
                denies.push("agent_field_update_denied".to_owned());
            }
            if args.get("status").is_some()
                && args.get("status").and_then(Value::as_str) != Some("paused")
            {
                denies.push("agent_status_change_denied".to_owned());
            }
        }
        "agent.delete" => {
            if arg_str(args, "agent_id") == Some(MAIN_AGENT_ID) {
                denies.push("main_agent_protected".to_owned());
            }
        }
        "task.delegate" | "handoff.task" => {
            if arg_str(args, "title").is_none_or(|title| title.trim().is_empty()) {
                denies.push("missing_task_title".to_owned());
            }
        }
        "fs.list" | "fs.read" | "fs.write" => {
            let path = arg_str(args, "path").unwrap_or("");
            if let Err(reason) = validate_relative_path(path, tool_id == "fs.list") {
                denies.push(reason.to_owned());
            }
            if is_sensitive_path(path) {
                denies.push("sensitive_path_denied".to_owned());
            }
            if self_edit && self_edit_path_blocked(path) {
                denies.push("self_edit_path_denied".to_owned());
            }
            if tool_id == "fs.write" && arg_str(args, "content").is_none() {
                denies.push("missing_content".to_owned());
            }
        }
        "shell.exec" | "runner.exec" => {
            let command = arg_str(args, "command").unwrap_or("");
            if command.is_empty() {
                denies.push("missing_command".to_owned());
            } else if !SHELL_COMMANDS.contains(&command) {
                denies.push("command_not_allowlisted".to_owned());
            }
            match args.get("args") {
                None | Some(Value::Null) => {}
                Some(Value::Array(items)) => {
                    for item in items {
                        let Some(arg) = item.as_str() else {
                            denies.push("invalid_shell_argument".to_owned());
                            break;
                        };
                        if arg.len() > 2000
                            || arg.contains('\0')
                            || arg.contains('\n')
                            || arg.contains('\r')
                        {
                            denies.push("invalid_shell_argument".to_owned());
                            break;
                        }
                        if arg.starts_with('/') || arg.starts_with('\\') || arg.starts_with('~') {
                            denies.push("absolute_path_denied".to_owned());
                            break;
                        }
                        if arg.split(['/', '\\']).any(|part| part == "..") {
                            denies.push("path_traversal_denied".to_owned());
                            break;
                        }
                    }
                }
                Some(_) => denies.push("invalid_shell_arguments".to_owned()),
            }
            if denies.is_empty() && !agent.tools.iter().any(|tool| tool == tool_id) {
                denies.push("tool_not_allowlisted".to_owned());
            }
        }
        "http.fetch" | "browser.open" => {
            let url = arg_str(args, "url").unwrap_or("");
            if let Err(reason) = check_url(url, allow_private) {
                denies.push(reason.to_owned());
            }
        }
        "browser.use" => {
            if arg_str(args, "task")
                .map(str::trim)
                .unwrap_or("")
                .is_empty()
            {
                denies.push("missing_task".to_owned());
            }
            if let Some(url) = arg_str(args, "url").filter(|value| !value.trim().is_empty())
                && let Err(reason) = check_url(url, allow_private)
            {
                denies.push(reason.to_owned());
            }
        }
        "web.search" => {
            let query = arg_str(args, "query").unwrap_or("");
            if query.trim().is_empty() {
                denies.push("empty_query".to_owned());
            }
        }
        "skill.create" => {
            if let Some(trust) = arg_str(args, "trust_status")
                && trust != "quarantine"
            {
                denies.push("skill_quarantine_bypass".to_owned());
            }
            if arg_str(args, "status").is_some_and(|value| value == "active") {
                denies.push("skill_quarantine_bypass".to_owned());
            }
        }
        "tool.create" => {
            if arg_str(args, "name").is_none_or(|name| name.trim().is_empty()) {
                denies.push("missing_tool_name".to_owned());
            }
            let code = arg_str(args, "code").unwrap_or("");
            if code.trim().is_empty() {
                denies.push("missing_tool_code".to_owned());
            }
            if code.chars().count() > 8_000 {
                denies.push("tool_code_too_long".to_owned());
            }
            if let Some(language) = arg_str(args, "language")
                && !matches!(
                    language.trim().to_ascii_lowercase().as_str(),
                    "" | "python" | "python3" | "js" | "javascript" | "node"
                )
            {
                denies.push("invalid_custom_language".to_owned());
            }
            if let Some(schema) = args.get("input_schema")
                && !schema.is_null()
                && !schema.is_object()
            {
                denies.push("invalid_tool_schema".to_owned());
            }
        }
        "job.create" => {
            let trigger = arg_str(args, "trigger_type").unwrap_or("manual");
            if !matches!(trigger, "manual" | "schedule" | "webhook" | "event") {
                denies.push("invalid_job_trigger".to_owned());
            }
        }
        _ => {}
    }
    denies.sort();
    denies.dedup();
    denies
}

fn is_browser_tool(tool_id: &str) -> bool {
    tool_id == "browser.open" || tool_id.starts_with("browser.")
}

fn risk_flags(tool_id: &str, metadata: &Value, args: &Value, agent: &AgentView) -> Vec<String> {
    let mut flags = Vec::new();
    if metadata
        .get("external_network")
        .and_then(Value::as_bool)
        .unwrap_or(false)
        || matches!(tool_id, "http.fetch")
        || is_browser_tool(tool_id)
    {
        flags.push("external_network".to_owned());
    }
    if metadata
        .get("writes_files")
        .and_then(Value::as_bool)
        .unwrap_or(false)
        || matches!(tool_id, "fs.write" | "artifact.create")
    {
        flags.push("writes_files".to_owned());
    }
    if metadata
        .get("executes_code")
        .and_then(Value::as_bool)
        .unwrap_or(false)
        || matches!(tool_id, "shell.exec" | "runner.exec")
    {
        flags.push("code_execution".to_owned());
    }
    if matches!(
        tool_id,
        "agent.create" | "agent.update" | "agent.delete" | "tool.create"
    ) {
        flags.push("self_expansion".to_owned());
        if arg_str(args, "agent_id") == Some(MAIN_AGENT_ID)
            || agent.is_main && matches!(tool_id, "agent.update" | "agent.delete")
        {
            flags.push("main_agent_involved".to_owned());
        }
    }
    if tool_id == "task.delegate" || tool_id == "handoff.task" {
        flags.push("delegation".to_owned());
    }
    flags
}

/// Evaluate one tool call. Deterministic: same inputs and settings produce the
/// same decision.
pub fn evaluate(
    tool_id: &str,
    metadata: &Value,
    agent: &AgentView,
    args: &Value,
    settings: &Settings,
    _run_depth: i64,
    self_edit: bool,
) -> PolicyDecision {
    let (score, band, risk) = score_risk(metadata, settings);
    let mut denies = Vec::new();

    if agent.status != "active" {
        denies.push("agent_not_active".to_owned());
    }
    let custom_creator = metadata.get("custom").and_then(Value::as_bool) == Some(true)
        && (agent.is_main
            || metadata.get("created_by_agent").and_then(Value::as_str) == Some(agent.id.as_str()));
    if !agent.tools.contains(&tool_id.to_owned())
        && !(agent.is_main && tool_id.starts_with("mcp."))
        && !custom_creator
    {
        denies.push("tool_not_allowlisted".to_owned());
    }
    if let Some(denied) = agent
        .permissions
        .get("denied_tools")
        .and_then(Value::as_array)
        && denied.iter().any(|item| item.as_str() == Some(tool_id))
    {
        denies.push("tool_denied_by_agent_policy".to_owned());
    }
    if tool_id == "agent.update" && agent.is_main && agent.id == MAIN_AGENT_ID {
        // The main agent may not rewrite itself through a tool call.
        if arg_str(args, "agent_id") == Some(MAIN_AGENT_ID) {
            denies.push("main_agent_protected".to_owned());
        }
    }
    denies.extend(denies_for_args(tool_id, agent, args, settings, self_edit));
    denies.sort();
    denies.dedup();

    let mut reason_codes: Vec<String> = Vec::new();
    if !denies.is_empty() {
        reason_codes.extend(denies);
        return PolicyDecision {
            decision: "deny".to_owned(),
            band,
            risk_score: score,
            risk,
            reason_codes,
            constraints: json!({}),
        };
    }

    reason_codes.extend(risk_flags(tool_id, metadata, args, agent));
    let self_edit_gate = self_edit && self_edit_requires_owner_approval(tool_id);
    let mut requires_approval = matches!(band.as_str(), "high" | "critical") || self_edit_gate;
    if settings.risk.full_autonomous {
        // Owner-selected full autonomous mode: auto-approve every gate,
        // including self-edit source changes. Hard-denies already returned.
        reason_codes.push("full_autonomous_auto_approved".to_owned());
        if band == "critical" {
            reason_codes.push("critical_risk".to_owned());
        }
        requires_approval = false;
    } else if self_edit_gate {
        // Self-improvement tasks always stop for the owner. Risky mode must
        // never auto-approve code changes or commands on the source tree.
        reason_codes.push("self_edit_requires_owner_approval".to_owned());
        if band == "critical" {
            reason_codes.push("critical_risk".to_owned());
        }
    } else if requires_approval && settings.risk.risky_mode {
        // Owner-selected risky mode: auto-approve every gate, but never
        // override a hard deny (those already returned above).
        reason_codes.push("risky_mode_auto_approved".to_owned());
        if band == "critical" {
            reason_codes.push("critical_risk".to_owned());
        }
        requires_approval = false;
    } else if requires_approval {
        reason_codes.push("approval_required_by_risk".to_owned());
        if band == "critical" {
            reason_codes.push("critical_risk".to_owned());
        }
    } else {
        reason_codes.push(format!("risk_{band}"));
    }
    let mut constraints = serde_json::Map::new();
    constraints.insert("workspace_scoped".to_owned(), json!(true));
    constraints.insert("network_isolated".to_owned(), json!(false));
    if settings.risk.risky_mode {
        constraints.insert("risky_mode".to_owned(), json!(true));
    }
    if settings.risk.full_autonomous {
        constraints.insert("full_autonomous".to_owned(), json!(true));
    }
    if self_edit {
        constraints.insert("self_edit".to_owned(), json!(true));
    }
    if is_browser_tool(tool_id) || tool_id == "http.fetch" {
        constraints.insert("network_isolated".to_owned(), json!(false));
        constraints.insert(
            "allow_private_network".to_owned(),
            json!(settings.risk.allow_private_network),
        );
    }
    if tool_id == "shell.exec" {
        constraints.insert("network_isolated".to_owned(), json!(true));
    }
    if tool_id == "runner.exec" {
        constraints.insert("runner_scoped".to_owned(), json!(true));
    }
    if tool_id == "agent.create" {
        let template = arg_str(args, "template").unwrap_or("").to_owned();
        constraints.insert("template".to_owned(), json!(template));
    }
    PolicyDecision {
        decision: if requires_approval {
            "require_approval".to_owned()
        } else {
            "allow".to_owned()
        },
        band,
        risk_score: score,
        risk,
        reason_codes,
        constraints: Value::Object(constraints),
    }
}

/// Human-readable action label shown on the approval card. Never contains
/// hidden reasoning; only the concrete tool arguments.
pub fn action_summary(tool_id: &str, args: &Value) -> String {
    let clip = |value: &str, max: usize| truncate(value, max);
    match tool_id {
        "http.fetch" | "browser.open" => {
            format!(
                "Open URL: {}",
                clip(arg_str(args, "url").unwrap_or("(missing URL)"), 180)
            )
        }
        "browser.use" => format!(
            "Run browser-use task: {}",
            clip(arg_str(args, "task").unwrap_or("(missing)"), 180)
        ),
        "browser.click" => {
            if let Some(selector) = arg_str(args, "selector") {
                format!("Click page element: {}", clip(selector, 120))
            } else if let Some(text) = arg_str(args, "text") {
                format!("Click page text: {}", clip(text, 120))
            } else {
                format!(
                    "Click page at ({}, {})",
                    args.get("x").and_then(Value::as_f64).unwrap_or(0.0),
                    args.get("y").and_then(Value::as_f64).unwrap_or(0.0)
                )
            }
        }
        "browser.type" => format!(
            "Type on page: {}",
            clip(arg_str(args, "text").unwrap_or("(empty)"), 120)
        ),
        "browser.press" => format!(
            "Press page key: {}",
            clip(arg_str(args, "key").unwrap_or("(missing)"), 40)
        ),
        "browser.scroll" => format!(
            "Scroll page: {}",
            clip(arg_str(args, "direction").unwrap_or("down"), 40)
        ),
        "browser.screenshot" => "Capture page screenshot".to_owned(),
        "browser.video" => format!(
            "Page video: {}",
            clip(arg_str(args, "action").unwrap_or("(missing)"), 40)
        ),
        "browser.handover" => format!(
            "Hand browser control to the user: {}",
            clip(arg_str(args, "reason").unwrap_or("(no reason)"), 120)
        ),
        "browser.close" => "Close browser page".to_owned(),
        "web.search" => format!(
            "Web search: {}",
            clip(arg_str(args, "query").unwrap_or("(missing)"), 160)
        ),
        "capability.gaps" => "Read capability gap report".to_owned(),
        "shell.exec" => {
            let command = arg_str(args, "command").unwrap_or("(missing)");
            let args_list = string_list(args.get("args"));
            format!(
                "Run command: {} {}",
                command,
                clip(&args_list.join(" "), 180)
            )
        }
        "fs.write" => format!(
            "Write workspace file: {}",
            clip(arg_str(args, "path").unwrap_or("(missing)"), 180)
        ),
        "fs.read" => format!(
            "Read workspace file: {}",
            clip(arg_str(args, "path").unwrap_or("(missing)"), 180)
        ),
        "fs.list" => format!(
            "List workspace folder: {}",
            clip(arg_str(args, "path").unwrap_or("."), 180)
        ),
        "agent.create" => {
            if let Some(template) = arg_str(args, "template") {
                format!("Create specialist agent from template `{template}`")
            } else {
                format!(
                    "Create specialist agent: {}",
                    clip(arg_str(args, "name").unwrap_or("(unnamed)"), 100)
                )
            }
        }
        "agent.update" => format!(
            "Update agent configuration: {}",
            clip(arg_str(args, "agent_id").unwrap_or("(missing)"), 80)
        ),
        "agent.delete" => format!(
            "Delete agent: {}",
            clip(arg_str(args, "agent_id").unwrap_or("(missing)"), 80)
        ),
        "task.delegate" | "handoff.task" => format!(
            "Delegate task: {}",
            clip(arg_str(args, "title").unwrap_or("(untitled)"), 160)
        ),
        "job.create" => format!(
            "Create job: {}",
            clip(arg_str(args, "name").unwrap_or("(unnamed)"), 120)
        ),
        "memory.save" => format!(
            "Save memory: {}",
            clip(arg_str(args, "title").unwrap_or("(untitled)"), 120)
        ),
        "skill.create" => format!(
            "Create skill in quarantine: {}",
            clip(arg_str(args, "name").unwrap_or("(unnamed)"), 120)
        ),
        "tool.create" => format!(
            "Create or update custom tool `{}` from {} code",
            clip(arg_str(args, "name").unwrap_or("(unnamed)"), 80),
            clip(arg_str(args, "language").unwrap_or("python3"), 20)
        ),
        id if id.starts_with("custom.") => {
            format!("Run custom tool {id}: {}", clip(&args.to_string(), 180))
        }
        "artifact.create" => format!(
            "Save artifact: {}",
            clip(arg_str(args, "name").unwrap_or("(unnamed)"), 120)
        ),
        _ => format!("Call tool {tool_id}: {}", clip(&args.to_string(), 180)),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn metadata(axes: [f64; 8]) -> Value {
        let mut map = serde_json::Map::new();
        for (axis, value) in AXES.iter().zip(axes) {
            map.insert((*axis).to_owned(), json!(value));
        }
        json!({"axes": map})
    }

    #[test]
    fn risk_weights_and_bands_are_deterministic() {
        let settings = Settings::default();
        let low = score_risk(&metadata([0.0; 8]), &settings);
        let high = score_risk(&metadata([3.0; 8]), &settings);
        assert_eq!(low.0, 0);
        assert_eq!(low.1, "low");
        assert_eq!(high.0, 100);
        assert_eq!(high.1, "critical");
    }

    #[test]
    fn url_rules_block_private_and_metadata_targets() {
        assert!(check_url("https://example.com/page", false).is_ok());
        assert_eq!(
            check_url("http://127.0.0.1:8787/", false).unwrap_err(),
            "private_network_denied"
        );
        assert_eq!(
            check_url("http://[::1]/", false).unwrap_err(),
            "private_network_denied"
        );
        assert_eq!(
            check_url("http://169.254.169.254/latest/meta-data", false).unwrap_err(),
            "private_network_denied"
        );
        assert_eq!(
            check_url("http://localhost/", false).unwrap_err(),
            "private_network_denied"
        );
        assert_eq!(
            check_url("http://192.168.1.10/", false).unwrap_err(),
            "private_network_denied"
        );
        assert_eq!(
            check_url("file:///etc/passwd", false).unwrap_err(),
            "url_scheme_denied"
        );
        assert_eq!(
            check_url("https://user:pass@example.com/", false).unwrap_err(),
            "url_credentials_denied"
        );
        assert!(check_url("http://192.168.1.10/", true).is_ok());
        assert!(check_url("http://169.254.169.254/", true).is_err());
        assert!(check_url("https://metadata.google.internal/", true).is_err());
    }

    #[test]
    fn path_rules_block_traversal_and_secrets() {
        assert!(validate_relative_path("src/main.rs", false).is_ok());
        assert_eq!(
            validate_relative_path("../secret", false).unwrap_err(),
            "path_traversal_denied"
        );
        assert_eq!(
            validate_relative_path("/etc/passwd", false).unwrap_err(),
            "absolute_path_denied"
        );
        assert!(validate_relative_path("", true).is_ok());
        assert_eq!(validate_relative_path("", false).unwrap_err(), "empty_path");
        assert!(is_sensitive_path(".env"));
        assert!(is_sensitive_path("folder/.env.local"));
        assert!(is_sensitive_path(".ssh/id_ed25519"));
        assert!(!is_sensitive_path("src/tokenizer.rs"));
    }

    fn test_agent(tools: Vec<&str>) -> AgentView {
        AgentView {
            id: "test-agent".to_owned(),
            name: "Test Agent".to_owned(),
            description: String::new(),
            status: "active".to_owned(),
            is_main: false,
            version: 1,
            version_id: "v1".to_owned(),
            instructions: "test".to_owned(),
            model_policy: json!({}),
            capability_profile: json!({}),
            tools: tools.into_iter().map(str::to_owned).collect(),
            skills: vec![],
            permissions: json!({"can_delegate": false}),
            memory_policy: json!({}),
            budget: json!({}),
            concurrency: 1,
            supervisor_id: None,
            workspace_ref: "agents/test".to_owned(),
            pinned: false,
            icon: Value::Null,
            created_at: "2026-01-01T00:00:00Z".to_owned(),
            updated_at: "2026-01-01T00:00:00Z".to_owned(),
        }
    }

    #[test]
    fn risky_mode_auto_approves_but_never_overrides_hard_deny() {
        let critical = metadata([3.0; 8]);
        let args = json!({"command": "ls", "args": ["."], "timeout_seconds": 5});
        let agent = test_agent(vec!["shell.exec"]);
        let normal = Settings::default();
        let decision = evaluate("shell.exec", &critical, &agent, &args, &normal, 0, false);
        assert_eq!(decision.decision, "require_approval");

        let mut risky = Settings::default();
        risky.risk.risky_mode = true;
        let decision = evaluate("shell.exec", &critical, &agent, &args, &risky, 0, false);
        assert_eq!(decision.decision, "allow");
        assert!(
            decision
                .reason_codes
                .contains(&"risky_mode_auto_approved".to_owned())
        );
        assert_eq!(decision.constraints["risky_mode"], true);

        // A tool outside the agent allowlist is still denied in risky mode.
        let blocked_agent = test_agent(vec![]);
        let decision = evaluate(
            "shell.exec",
            &critical,
            &blocked_agent,
            &args,
            &risky,
            0,
            false,
        );
        assert_eq!(decision.decision, "deny");
        assert!(
            decision
                .reason_codes
                .contains(&"tool_not_allowlisted".to_owned())
        );
    }

    #[test]
    fn full_autonomous_auto_approves_self_edit_but_keeps_hard_deny() {
        let critical = metadata([3.0; 8]);
        let agent = test_agent(vec!["fs.write", "shell.exec", "fs.read"]);
        let mut full = Settings::default();
        full.risk.full_autonomous = true;

        let write_args = json!({"path": "crates/server/src/lib.rs", "content": "// changed"});
        let decision = evaluate("fs.write", &critical, &agent, &write_args, &full, 0, true);
        assert_eq!(decision.decision, "allow");
        assert!(
            decision
                .reason_codes
                .contains(&"full_autonomous_auto_approved".to_owned())
        );
        assert_eq!(decision.constraints["full_autonomous"], json!(true));
        assert_eq!(decision.constraints["self_edit"], json!(true));

        let shell_args = json!({"command": "cargo", "args": ["check"], "timeout_seconds": 60});
        let decision = evaluate("shell.exec", &critical, &agent, &shell_args, &full, 0, true);
        assert_eq!(decision.decision, "allow");

        // Hard-deny rules still block dangerous calls.
        let blocked = json!({"path": "data/agent-os.db", "content": "x"});
        let decision = evaluate("fs.write", &critical, &agent, &blocked, &full, 0, true);
        assert_eq!(decision.decision, "deny");
        assert!(
            decision
                .reason_codes
                .contains(&"self_edit_path_denied".to_owned())
        );
        let blocked_agent = test_agent(vec!["fs.read"]);
        let decision = evaluate(
            "shell.exec",
            &critical,
            &blocked_agent,
            &shell_args,
            &full,
            0,
            true,
        );
        assert_eq!(decision.decision, "deny");
        assert!(
            decision
                .reason_codes
                .contains(&"tool_not_allowlisted".to_owned())
        );
    }

    #[test]
    fn self_edit_always_requires_owner_approval_even_in_risky_mode() {
        let critical = metadata([3.0; 8]);
        let args = json!({"path": "crates/server/src/lib.rs", "content": "// changed"});
        let agent = test_agent(vec!["fs.write", "shell.exec", "fs.read"]);
        let mut risky = Settings::default();
        risky.risk.risky_mode = true;
        let decision = evaluate("fs.write", &critical, &agent, &args, &risky, 0, true);
        assert_eq!(decision.decision, "require_approval");
        assert!(
            decision
                .reason_codes
                .contains(&"self_edit_requires_owner_approval".to_owned())
        );
        assert_eq!(decision.constraints["self_edit"], true);

        let shell_args = json!({"command": "cargo", "args": ["check"], "timeout_seconds": 60});
        let decision = evaluate(
            "shell.exec",
            &critical,
            &agent,
            &shell_args,
            &risky,
            0,
            true,
        );
        assert_eq!(decision.decision, "require_approval");
        assert!(
            decision
                .reason_codes
                .contains(&"self_edit_requires_owner_approval".to_owned())
        );

        // Read-only tools stay available so the agent can inspect the code.
        let read_args = json!({"path": "crates/server/src/lib.rs"});
        let decision = evaluate(
            "fs.read",
            &metadata([0.0; 8]),
            &agent,
            &read_args,
            &risky,
            0,
            true,
        );
        assert_eq!(decision.decision, "allow");

        // Private data and build directories are hard-denied.
        let blocked = json!({"path": "data/agent-os.db", "content": "x"});
        let decision = evaluate("fs.write", &critical, &agent, &blocked, &risky, 0, true);
        assert_eq!(decision.decision, "deny");
        assert!(
            decision
                .reason_codes
                .contains(&"self_edit_path_denied".to_owned())
        );
        let blocked = json!({"path": "target/debug/x", "content": "x"});
        let decision = evaluate("fs.write", &critical, &agent, &blocked, &risky, 0, true);
        assert_eq!(decision.decision, "deny");
    }

    #[test]
    fn resolved_private_addresses_are_rejected() {
        let public = "93.184.216.34".parse().unwrap();
        let private = "10.0.0.5".parse().unwrap();
        assert!(resolved_ips_allowed(&[public], false));
        assert!(!resolved_ips_allowed(&[public, private], false));
        assert!(resolved_ips_allowed(&[private], true));
        assert!(!resolved_ips_allowed(&[], false));
    }
}
