# System Architecture Specification

**Purpose:** Define deployable components, trust boundaries, data flow, interfaces, and operational topology for Agent OS.

## 1. Architecture decision summary

Use a **modular monolith control plane** with separately supervised worker processes and an authenticated local runner. This is simpler to operate than a microservice fleet while preserving clear module boundaries. Run the initial system with Docker Compose.

Recommended baseline:

| Layer | Technology | Responsibility |
|---|---|---|
| Web application | TanStack Start + React + TypeScript | PWA, chat, dashboard, settings, approval UI |
| API/control plane | FastAPI | Authenticated API, orchestration facade, policy checks |
| Primary database | PostgreSQL | Durable relational source of truth |
| Vector retrieval | pgvector | Embedding-backed retrieval for memories and artifacts |
| Workflow runtime | Temporal | Durable schedules, timers, workflow state, retries, resumability |
| Cache | Redis | Cache, rate limiting, transient coordination, not canonical state |
| Agent workers | Python processes/containers | LLM loops, tool calls, task execution |
| Browser worker | Playwright | Isolated browser automation |
| Task isolation | Docker | Per-run or per-task execution containers |
| Local execution | Local runner daemon | Approved local model, files, browser, shell, and desktop adapters |
| Artifact storage | S3-compatible object storage | Files and versioned outputs |
| Push | Web Push + VAPID | PWA notifications only |
| Realtime | WebSocket/SSE | Live status, activity, token/task updates |

Do not treat the web application or an LLM as the system of record. PostgreSQL and Temporal hold durable state; model outputs are proposals until validated and committed.

## 2. Logical topology

### 2.1 Cloud control plane

Cloud-hosted components:

- PWA frontend and static assets.
- FastAPI application.
- Main-agent orchestration service.
- Provider registry and model router.
- Policy/risk service.
- Agent, project, memory, job, and artifact metadata modules.
- Temporal server and workflow workers.
- PostgreSQL and pgvector.
- Redis.
- Object storage.
- Notification service and web push subscription store.
- Audit, metrics, logging, and backup processes.

The cloud plane remains available when a local computer is offline. Tasks requiring local resources are queued as `waiting_for_runner` or assigned to another eligible execution target only when explicitly allowed.

### 2.2 Local execution node

A local runner is installed on an owner-controlled computer. It establishes an outbound TLS connection to the control plane and authenticates using a device identity/certificate or rotating enrollment token. It exposes only registered and owner-approved capabilities.

Local adapters may include:

- Local model endpoints such as llama.cpp or Ollama.
- Selected local filesystem roots.
- Local container runtime.
- Local browser profiles.
- Local terminal execution.
- Optional desktop-control adapter.
- Filesystem watchers and local events.

The runner must not open a public inbound listener as its normal communication path. Commands are received over the authenticated outbound channel. A runner heartbeat advertises availability, labels, capabilities, resource state, and version.

### 2.3 Separation of model and execution location

Model location and execution location are independent dimensions:

- A cloud model may control a local browser or filesystem through the local runner.
- A local model may plan a cloud-hosted task.
- A cloud task may use a local model only if an eligible local runner is online and policy permits it.
- Data locality policy is evaluated before context is sent to a provider.

Do not assume that a task using a local computer must use a local model, or that a cloud model implies cloud execution.

## 3. Core backend modules

### 3.1 Identity and access module

- Single-owner authentication; no public registration.
- Session lifecycle, device/session revocation, and CSRF protections as applicable.
- Owner identity is a fixed system principal, not a multi-tenant tenant model.
- Local runners have separate machine identities and scoped capability grants.

### 3.2 Agent registry

Stores versioned agent definitions and capability profiles. It does not run the agent itself. Agent execution is performed by workers using a saved definition version.

### 3.3 Orchestration service

Receives owner requests, constructs plans, consults capability profiles, requests risk evaluation, creates tasks, dispatches runs, and synthesizes results. Orchestration may invoke a model but must call policy services before tool execution or privileged state changes.

### 3.4 Model provider registry and router

Stores provider connections and model catalogs. Provider credentials are encrypted and referenced by ID. The router selects a model based on explicit agent preference or routing policy: capability, context length, privacy/locality, cost, latency, availability, and task type.

### 3.5 Tool gateway

All built-in and external tools are registered behind one interface. The gateway handles schema validation, authorization, risk assessment, secret injection, rate limits, execution dispatch, result normalization, and audit records. Agents do not receive raw provider credentials.

### 3.6 Policy and risk service

Computes action risk and evaluates deterministic access rules. The service returns an execution decision such as `ALLOW`, `ALLOW_WITH_LIMITS`, `REQUIRE_APPROVAL`, `DEFER`, or `DENY` with reason codes.

### 3.7 Task and workflow services

PostgreSQL stores task metadata and outputs. Temporal coordinates durable workflow/run state, timers, retries, approvals, and scheduled execution. Every Temporal workflow maps to application-level task/job/run records.

### 3.8 Memory and retrieval service

Supports keyword and vector retrieval with scope filtering. It stores curated memories, links to raw task/run records, applies recency and relevance ranking, and returns source-bearing context packs.

### 3.9 Project service

Stores project descriptions, objectives, milestones, files/repository references, agent access rules, and project-specific memory. Project context is discoverable by authorized agents.

### 3.10 Artifact service

Stores artifact metadata in PostgreSQL and bytes in object storage. Artifacts are immutable versions; updates create new versions or derived artifacts.

### 3.11 Notification service

Creates durable in-app notifications. If the owner has an active web-push subscription and preferences permit delivery, sends Web Push. No other outbound notification adapters are to be implemented.

### 3.12 Observability service

Captures structured logs, trace/correlation IDs, model and tool usage, state transitions, audit events, metrics, and run-level diagnostics.

## 4. Data and execution flow

### 4.1 Owner request flow

1. PWA submits authenticated request.
2. API stores conversation message and creates/updates an orchestration task.
3. Main agent retrieves relevant owner, agent, and project context.
4. Main agent plans and proposes delegation/tool operations.
5. Capability registry identifies eligible agents/tools.
6. Policy/risk service evaluates each proposed action.
7. Authorized tasks/runs are persisted and dispatched through Temporal/workers.
8. Workers call model providers and tools through their adapters/gateway.
9. Results, artifacts, logs, and state changes are committed.
10. Main agent synthesizes results and responds; activity and notifications update.

### 4.2 Tool call flow

A tool call must include: invoking agent/run, tool ID, version, arguments, target resource, requested execution location, context labels, and idempotency key where relevant. The gateway validates the schema, resolves permissions, evaluates risk, retrieves only the required secret, dispatches to a sandbox/runner/provider, records the result, and returns normalized output.

### 4.3 Local runner flow

1. Runner enrolls with one-time owner-authorized enrollment.
2. Runner establishes outbound authenticated connection.
3. Control plane records heartbeat and advertised capabilities.
4. Dispatcher selects runner only if capability and policy match.
5. Runner verifies command signature/expiry and local policy.
6. Runner executes in configured isolation boundary.
7. Runner returns structured result, logs, and artifact references.
8. Control plane records completion and closes the execution lease.

A disconnected runner must not lose durable task state; unacknowledged commands expire and are retried only under idempotency rules.

## 5. Persistence model — principal entities

| Entity | Important fields |
|---|---|
| owner_settings | owner_id, preferences, timezone, quiet_hours, risk_profile |
| auth_session | session_id, created_at, expires_at, device, revoked_at |
| provider | id, name, type, locality, endpoint, credential_ref, status, metadata |
| model | id, provider_id, model_name, capabilities, context_window, pricing_metadata |
| agent | id, name, description, status, current_version_id, workspace_id |
| agent_version | id, agent_id, instructions, model_policy, tools, skills, permissions, budgets |
| capability_profile | agent_id/version_id, task_types, required_tools, constraints, availability |
| project | id, name, instructions, objectives, status, metadata |
| task | id, title, description, project_id, parent_task_id, status, priority, budget |
| agent_run | id, task_id, agent_id, agent_version_id, status, execution_target, started_at, ended_at |
| job | id, name, definition, trigger, schedule, timezone, enabled |
| workflow_run | id, job_id, temporal_id, status, checkpoint, result_ref |
| event | id, source, type, payload_ref, received_at, dedupe_key |
| memory | id, owner_scope, scope_id, content, embedding, provenance, confidence, validity |
| artifact | id, storage_key, mime_type, size, hash, origin_run_id, project_id, version |
| tool | id, name, adapter, schema, version, risk_class |
| approval | id, action_ref, risk_assessment, status, expires_at, decision_audit_id |
| audit_event | id, actor, action, target, policy_decision, timestamp, correlation_id |
| notification | id, category, title, body, deep_link, read_at, dedupe_key |
| push_subscription | id, endpoint, keys_encrypted, enabled, last_success_at |
| runner | id, device_name, public_identity, capabilities, last_seen, status |
| activity_event | id, actor, event_type, entity_ref, summary, created_at |

Use UUID/ULID-style opaque IDs. Store all timestamps in UTC and retain the relevant IANA timezone for schedule interpretation and display.

## 6. API boundaries

Use versioned REST APIs for durable CRUD and commands, with WebSocket/SSE for live streams. Exact endpoint paths may evolve, but the following resource boundaries should remain.

| Resource | Example operations |
|---|---|
| `/api/v1/agents` | list, create, inspect, version, pause, archive |
| `/api/v1/agents/{id}/runs` | list runs, start run, inspect run |
| `/api/v1/tasks` | create, search, cancel, resume, retry |
| `/api/v1/jobs` | create, update, enable, pause, clone, inspect runs |
| `/api/v1/projects` | CRUD, attach resources, objectives, permissions |
| `/api/v1/providers` | CRUD, test connection, discover models |
| `/api/v1/models` | list, configure routing preferences |
| `/api/v1/tools` | list, inspect schema, test, enable/disable |
| `/api/v1/approvals` | list, approve, deny, constrain |
| `/api/v1/memories` | search, inspect, edit, archive, delete |
| `/api/v1/artifacts` | list, metadata, download, version history |
| `/api/v1/search` | global search with scope filters |
| `/api/v1/activity` | paginated timeline and filters |
| `/api/v1/notifications` | inbox, read state, preferences |
| `/api/v1/push-subscriptions` | register, test, revoke |
| `/api/v1/runners` | enroll, heartbeat, capability status, revoke |
| `/api/v1/settings` | risk thresholds, privacy, defaults, backups |

Use idempotency keys for commands that create runs, approvals, or external side effects. Validate every request server-side.

## 7. Execution and isolation model

- Agent definitions are persistent identities; runs are ephemeral executions.
- A run may execute in a shared worker process, isolated Docker container, or local runner depending on its capability needs and risk.
- Browser contexts are isolated by agent/project profile and policy. Cookies and sessions are treated as sensitive secrets.
- Shell commands run in a container with restricted mounts, resource quotas, timeout, and network policy.
- Filesystem tools expose logical workspace paths, not arbitrary host paths.
- Local runner maps a logical authorized root to a physical path; the mapping is never model-editable.
- Desktop automation is a separate high-risk adapter.

## 8. Realtime behavior

Publish events such as `agent.status_changed`, `task.progress`, `run.tool_started`, `run.tool_completed`, `approval.created`, `job.run_completed`, `artifact.created`, and `runner.heartbeat`. WebSocket/SSE connections are authenticated and scoped to the single owner. The UI must recover by fetching the durable current state after reconnect; realtime events are hints, not the only record.

## 9. Reliability and recovery

- PostgreSQL is the canonical store for application entities.
- Temporal is the canonical workflow execution history/state for orchestration.
- Redis loss must not delete tasks, jobs, or workflow state.
- Use transactional outbox patterns when database commits must publish events.
- External side effects need idempotency keys or duplicate-risk safeguards.
- Use leases/heartbeats for local execution and worker dispatch.
- On restart, workers resume or reconcile from Temporal and application state.
- Store artifact bytes separately and verify hashes.

## 10. Deployment baseline

### Development

Docker Compose services: frontend, API, PostgreSQL, Temporal, Redis, object storage (MinIO), worker, and optional local runner. Provide `.env.example`, migrations, seed data, and a one-command local startup path.

### Production

- HTTPS reverse proxy.
- Single-owner authentication enabled.
- Database not exposed publicly.
- Redis and Temporal internal-only.
- Object store private.
- Worker containers run with least privilege.
- Local runner connects outbound only.
- Encrypted backups copied to a separate storage location.
- Health checks and restart policies for all services.

## 11. Architecture quality attributes

- **Modularity:** Use package boundaries and explicit interfaces; avoid circular dependency between agent runtime and tool gateway.
- **Portability:** Keep provider and execution adapters replaceable.
- **Traceability:** Every task, run, tool call, approval, and artifact shares correlation IDs.
- **Privacy:** Data classification travels with context and tool requests.
- **Graceful degradation:** If push, local runner, or a provider is unavailable, durable work remains visible and recoverable.
- **Single-user simplicity:** Do not build organization/tenant abstractions unless a future approved requirement changes scope.

## 12. Architectural acceptance criteria

- Cloud control plane starts from Docker Compose and passes health checks.
- Local runner enrolls securely and appears online with capabilities.
- A cloud model can execute an approved local browser/file task through the runner.
- A local model can be selected independently of task execution location.
- A workflow survives API/worker restart without losing run state.
- Redis restart does not lose durable tasks or schedules.
- All API and realtime connections enforce owner authentication.
- Tool calls pass through the gateway and are recorded with policy decisions.
