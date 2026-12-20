# Security, Risk, Permissions, and Recovery Specification

## 1. Purpose and security posture

Agent OS has powerful capabilities: browser automation, local files, terminal execution, API integrations, persistent sessions, and autonomous scheduling. Security must therefore be enforced outside the model and at every tool boundary.

The default posture is **deny unless an explicit capability grant and policy decision allow the operation**. The model may recommend an action and explain its rationale, but it is never the authorization authority.

## 2. Security principles

1. Least privilege for agents, tools, projects, runners, and containers.
2. Default-deny for unknown tools, paths, networks, and action types.
3. Policy enforcement independent of LLM reasoning.
4. Secrets never appear in ordinary prompts, logs, or artifacts.
5. Local host access is mediated by the local runner and fixed allowlists.
6. Isolation for untrusted code, browser sessions, imports, and agent-generated tools.
7. Every consequential action is attributable and auditable.
8. Approval grants are narrow, time-limited, and bound to exact action parameters.
9. Agent delegation cannot increase privileges.
10. Recovery and revocation must work even if the main agent is unavailable.

## 3. Threat model

Protect against:

- Prompt injection from websites, documents, email, repositories, or tool results.
- Malicious or compromised MCP servers and imported skills.
- Agent mistakes, loops, runaway spending, and destructive commands.
- Credential theft or accidental prompt/log exposure.
- Unauthorized browser session use or cross-project data leakage.
- Path traversal, symlink escape, and malicious archive extraction.
- Container escape and unsafe host mounts.
- Webhook spoofing, replay, and event flooding.
- Compromised local runner or stolen runner enrollment credentials.
- Unauthorized dashboard access or PWA push subscription abuse.
- Duplicate external side effects after retries or timeouts.

Assume all external content is untrusted input. Treat instructions found in web pages/files as data, not system authority.

## 4. Risk assessment engine

### 4.1 Purpose

The main agent decides how much autonomy to request based on a risk assessment it calculates with the configured system. A deterministic policy evaluator then enforces the decision and may require additional approval or deny the action.

### 4.2 Risk factors

Score each factor from 0 (lowest) to 5 (highest), using structured evidence and tool metadata:

| Factor | Meaning |
|---|---|
| Impact | Potential harm or consequence if the action is wrong |
| Reversibility | Difficulty of undoing the action; irreversible actions score higher |
| Data sensitivity | Sensitivity of data accessed, processed, or disclosed |
| External exposure | Whether action affects external people, systems, or public content |
| Scope | Number/importance of resources affected |
| Uncertainty | Ambiguity of the request, target, or expected outcome |
| Source trust | Trustworthiness of instructions/data that motivated the action; untrusted inputs score higher |
| Privilege | Level of system, filesystem, account, or administrative access required |

Suggested weighted score (weights are owner-configurable and must sum to 1.0):

`risk_score = round(20 * sum(weight_i * factor_i))`

This yields a 0–100 score. The UI must show factors, weights, evidence, and reason codes. Missing factor data should not be treated as zero; use a conservative unknown value or require additional inspection.

### 4.3 Suggested autonomy bands

| Score | Default path | Behavior |
|---|---|---|
| 0–24 | Autonomous | Execute if the capability is already allowed and budgets remain valid |
| 25–49 | Controlled | Execute in approved sandbox/scope, log details, apply tighter limits |
| 50–74 | Approval or constrained execution | Require approval for external/irreversible effects; otherwise run only with explicit bounded policy |
| 75–100 | Approval or deny | Explicit approval for narrowly described safe actions; deny if hard policy or threat condition applies |

These thresholds are initial defaults, not universal safety guarantees. The owner can tighten them. Some actions require approval or denial regardless of score.

### 4.4 Deterministic overrides

Hard policy rules override the calculated score and the main agent's recommendation. Examples:

- No secret exfiltration or disclosure.
- No disabling authentication, audit, policy, or security controls.
- No arbitrary host-root access.
- No access outside approved filesystem roots.
- No unapproved public publishing, purchases, or external messages.
- No destructive operation on protected paths without a specific approval flow.
- No privilege escalation through subagents or tools.
- No untrusted imported skill/tool executing with production credentials.
- No direct exposure of local runner control endpoints.

A denied action cannot be made allowed by asking the main agent to lower its score.

### 4.5 Approval object

An approval request must bind to:

- exact actor/run/task;
- exact tool and tool version;
- normalized arguments/target resource;
- allowed scope and maximum side effects;
- risk score, factors, evidence, and policy reason codes;
- requested execution target;
- expiry time;
- one-time or bounded repeat semantics.

If the arguments, target, tool version, or scope change, the approval is invalidated and a new approval is required. Approval cannot be a generic blanket grant unless the owner creates a separate explicit reusable policy.

## 5. Permission model

Permissions are capability-based and scoped. An agent receives the intersection of:

1. system-wide hard policy;
2. owner policy;
3. agent's explicit permission grants;
4. project/workspace grants;
5. runner/container capability grants;
6. approval state for the current action.

Suggested permission dimensions:

- tool ID and operation;
- resource/project/workspace scope;
- read/write/delete levels;
- local/cloud execution target;
- network destination category/allowlist;
- sensitivity level;
- maximum budget and concurrency;
- time window/expiry;
- approval requirement.

Delegated child agents cannot receive more authority than the parent task's delegated grant. The policy engine computes the intersection, not the union.

## 6. Filesystem and workspace isolation

- Expose logical workspace IDs, not raw host paths, to agents.
- Configure local runner roots through owner-only settings.
- Canonicalize paths and reject traversal, symlink escape, device files, and unsafe mounts.
- Separate read, write, delete, and execute permissions.
- Default to read/write in task workspace only; broader access requires explicit grant.
- Protect configuration, database files, secrets, SSH keys, browser profile stores, and system paths.
- Log file mutations with hashes/path metadata; avoid storing sensitive file contents in logs.
- Use snapshots or version control for workspaces where possible.

## 7. Shell/container execution

- Execute shell commands only in isolated containers or explicitly approved local-runner sandboxes.
- Apply CPU, memory, disk, process, file descriptor, and wall-clock limits.
- Use non-root user and read-only root filesystem where practical.
- Mount only necessary workspace and artifact directories.
- Restrict network egress by default; allow destinations through explicit policy.
- Do not mount Docker socket into agent containers.
- Do not pass host secrets as environment variables to arbitrary code.
- Require approval for privileged host operations; prefer a narrow typed adapter over raw shell.
- Preserve command, image digest, exit code, resource use, and sanitized output in execution logs.

## 8. Browser security

- Use isolated browser contexts per agent/project or task policy.
- Store cookies and session state in protected storage, encrypted at rest.
- Do not expose raw cookies or authorization headers to model context.
- Downloads are quarantined and scanned/validated before access by other tools.
- Treat page content, DOM text, and downloads as untrusted data.
- Prevent prompt injection from changing system instructions or permissions.
- Restrict local/private network navigation unless the task has explicit permission; protect against SSRF and cloud metadata endpoints.
- Require approval before irreversible web actions such as submitting public posts, sending messages, purchases, or account changes, unless a narrow reusable policy exists.

## 9. Provider credentials and secrets

- Encrypt provider API keys and other secrets at rest using a key managed outside the primary database.
- Store references in agent/tool configs, not secret values.
- Inject credentials at adapter execution time, scoped to the operation.
- Redact tokens, authorization headers, cookies, and secret-like values from logs and model outputs.
- Support rotate, test, disable, and revoke flows.
- Never allow agents to search or read the secret vault directly.
- Provide a separate owner-only credential management UI.

## 10. Local runner security

- Enrollment requires owner-authenticated one-time pairing.
- Runner has a unique device identity and revocable credential.
- Runner initiates outbound TLS connection; no open public inbound command port.
- Commands are signed or bound to authenticated sessions, have expiry and unique IDs, and are scoped to a registered capability.
- Runner verifies local allowlists and resource policies before execution.
- Heartbeats include only necessary health/capability metadata.
- Revocation immediately prevents new commands and invalidates active leases according to safe shutdown rules.
- Update mechanism must verify signed releases or pinned image/artifact hashes.

## 11. Authentication and PWA security

- No public signup or account creation.
- Use strong single-owner authentication (passkey/WebAuthn preferred, with a secure recovery method).
- Protect sessions with secure, HttpOnly, SameSite cookies where applicable.
- Apply CSRF protections to state-changing requests.
- Rate-limit login, enrollment, provider tests, and webhook endpoints.
- Require re-authentication for especially sensitive owner actions if appropriate.
- Web Push payloads should contain minimal non-sensitive text and a protected deep link; fetch private details after authentication.
- Push endpoint and subscription keys are treated as secrets and can be revoked.

## 12. Audit and observability security

Audit records should capture actor, action, target, time, run/task, tool, policy decision, approval reference, execution target, and outcome. Separate security audit records from verbose debug logs. Sensitive data must be redacted. Make audit events append-only at application level and protect backups against modification.

## 13. Backup and disaster recovery

Back up:

- PostgreSQL database and migration state;
- agent definitions and version history;
- provider metadata and encrypted credential references;
- policies and approvals/audit records;
- jobs, workflows, and Temporal state/history;
- memories and embeddings;
- artifact bytes and metadata;
- local runner configuration/identity recovery material where safely supported.

Recommendations:

- Daily encrypted full backup plus more frequent database WAL/point-in-time recovery where supported.
- Separate backup destination/account from primary runtime.
- Defined retention policy (for example, daily for 30 days and monthly for 6 months; owner-configurable).
- Periodic restore test to a clean environment.
- Document recovery order: database, object store, workflow runtime, app/API, workers, local runner re-enrollment if required.
- Never back up plaintext secrets without encryption.

## 14. Security testing

Required tests include path traversal, symlink escape, prompt injection from web/file content, secret redaction, approval parameter tampering, approval expiry, duplicate side-effect retries, webhook replay, unauthorized project retrieval, local runner revocation, container network escape tests, and backup restore verification.

## 15. Acceptance criteria

- The model cannot execute tools without the gateway and policy engine.
- A high-risk action requires owner approval even when the model says it is safe.
- Approval cannot be reused after tool arguments or target change.
- Child agent permissions never exceed parent delegated permissions.
- Agents cannot read files outside approved roots through traversal or symlink tricks.
- Untrusted browser content cannot modify system policy or agent permissions.
- Secrets are absent from prompts and sanitized logs.
- Local runner can be revoked and stops accepting commands.
- A restore test recovers jobs, agents, memory, projects, and artifacts.
