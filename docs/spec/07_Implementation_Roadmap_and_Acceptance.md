# Implementation Roadmap, Test Strategy, and Coding-Agent Handoff

## 1. Delivery strategy

Build a working vertical slice first, then expand subsystem depth. Do not start by building every dashboard page or every agent integration. The first milestone should prove the fundamental loop: owner asks -> main agent plans -> specialist runs -> tools execute safely -> result/artifact persists -> owner can inspect it.

Use a modular monolith initially. Keep interfaces clean enough to scale workers and runner nodes independently later.

## 2. Recommended implementation phases

### Phase 0 — Repository and engineering foundation

Deliver:
- Monorepo structure and code conventions.
- Docker Compose development environment.
- PostgreSQL migrations and seed mechanism.
- FastAPI health/readiness endpoints.
- TanStack Start PWA shell.
- Typed API client and shared schemas.
- Structured logging, correlation IDs, error handling.
- `.env.example`, secret handling guidelines, and developer README.

Exit criteria:
- One command starts the local environment.
- Health checks pass.
- Migrations can run from a clean database.
- Frontend can authenticate and call the API.

### Phase 1 — Single-user control plane and provider registry

Deliver:
- Single-owner authentication and session management.
- Provider CRUD and encrypted credential references.
- Local/cloud/custom provider classification.
- Connection test and model catalog/manual model registration.
- Basic model adapter interface.
- Usage/provider health records.

Exit criteria:
- Owner can add more than one provider.
- Provider secrets are not returned by read APIs.
- A test request can be made to an enabled provider.
- Model locality policy is stored and queryable.

### Phase 2 — Agent registry and first execution loop

Deliver:
- Agent definitions and immutable versions.
- Capability profiles.
- Main-agent chat and basic orchestrator.
- One or more specialist templates (researcher and developer are useful examples).
- Task/run entities and state transitions.
- Tool gateway interface and tool audit records.
- Basic result synthesis and artifact storage.

Exit criteria:
- Owner can create/edit/clone/pause an agent.
- Main agent can delegate a task to a specialist.
- Run is pinned to agent/model/tool versions.
- Result and artifacts persist after restart.

### Phase 3 — Browser, filesystem, terminal, and local runner

Deliver:
- Playwright browser worker with isolated contexts.
- Workspace/filesystem adapter with scoped roots.
- Shell execution in constrained Docker containers.
- Local runner enrollment, heartbeat, command channel, and revocation.
- Local model adapter discovery/connection.
- Waiting-for-runner state and reconnect resume.

Exit criteria:
- Agent can browse a public site and save a source-backed report.
- Agent can read/write only its authorized workspace.
- Agent can execute a bounded command in a container.
- Local runner can execute one approved local operation via outbound connection.
- Offline runner does not cause task loss or false completion.

### Phase 4 — Risk engine, permissions, and approvals

Deliver:
- Risk factors, configurable weights, scoring, and autonomy bands.
- Deterministic policy evaluator and hard-deny rules.
- Approval objects bound to exact actions.
- Per-agent, project, tool, path, and execution-target permissions.
- Secret redaction and credential vault.
- Security audit records.

Exit criteria:
- Low-risk approved tool calls run without repeated prompts.
- High-risk/external actions are gated.
- Changing action arguments invalidates prior approval.
- Child agents cannot escalate permissions.
- Prompt injection tests cannot modify policy.

### Phase 5 — Durable jobs and workflows

Deliver:
- Temporal integration and worker lifecycle.
- Scheduled, manual, and event-driven jobs.
- Interval/cron schedules with timezone/DST semantics.
- Retry, idempotency, budgets, cancellation, and catch-up policy.
- Workflow DAG with agent steps, branches, waits, and approval gates.
- Job list/detail UI and run history.

Exit criteria:
- Daily scheduled task executes at expected owner-local time.
- Workflow resumes after service restart.
- Duplicate event delivery is deduplicated.
- Ambiguous side effects require reconciliation rather than blind retry.

### Phase 6 — Memory, projects, skills, and continuity

Deliver:
- Memory scope model and pgvector retrieval.
- Agent episodic summaries and history retrieval.
- Project spaces, resources, goals, and milestones.
- Context packs with source provenance.
- Skills registry with versions and tests.
- Agent handoff/checkpoint/resume.
- Agent communication rooms.

Exit criteria:
- Agent retrieves a relevant previous project decision with source reference.
- Agent can resume a checkpointed task.
- Imported/agent-created skills remain quarantined until validated.
- Project-scoped data does not leak to unauthorized contexts.

### Phase 7 — Full observability, PWA notifications, global search

Deliver:
- Activity timeline.
- Global search across agents/tasks/jobs/projects/conversations/memories/artifacts/logs.
- Execution inspector with tool/model history.
- Agent reliability metrics by category and sample size.
- PWA manifest and service worker.
- Web Push subscription management and notification inbox.
- Mobile-optimized chat, tasks, approvals, and status pages.

Exit criteria:
- Owner can reconstruct what an agent did from task/run history.
- Search finds authorized entities across supported types.
- PWA push opens the correct detail route when supported.
- In-app inbox works without push permission.

### Phase 8 — Self-expansion, proactive intelligence, and hardening

Deliver:
- Main-agent proposals for skills/tools/agents.
- Isolated testing/quarantine for agent-generated capabilities.
- Proactive project/maintenance observations with frequency controls.
- Reliability-based routing and cost optimization.
- Restore drills, security tests, performance tests, and packaging polish.

Exit criteria:
- Agent-proposed capability cannot activate without validation/required approval.
- Proactive suggestions are deduplicated and controllable.
- Restore test passes from clean environment.
- Security and reliability gates pass before release.

## 3. Cross-cutting quality gates

Every phase must meet these gates:

- Database migrations are reversible or have documented forward-recovery plans.
- Secrets are never committed to source control or logged.
- API input validation and authorization are server-side.
- Structured logs include correlation IDs and redact sensitive values.
- Tool calls are auditable.
- Long-running work is asynchronous and durable.
- Unit tests cover policy and state machines.
- Integration tests cover database, model adapters, tool gateway, and workflow engine.
- UI has loading, empty, error, offline, and permission-denied states.
- User-facing configuration changes are versioned where relevant.

## 4. Required test strategy

### Unit tests

- Risk factor scoring and deterministic policy overrides.
- Permission intersection for parent/child agents.
- Agent/job/run state transitions.
- Schedule calculation across timezone and DST cases.
- Idempotency and deduplication key generation.
- Memory scope filtering and ranking.
- Provider routing decisions.
- Secret redaction.

### Integration tests

- Provider connection and fallback.
- Browser worker and isolated session.
- Filesystem path authorization.
- Container command limits.
- Local runner enrollment, heartbeat, dispatch, timeout, and revocation.
- Temporal restart/resume.
- Webhook signature validation and replay defense.
- Web Push subscription registration, delivery failure, and revocation.
- Artifact upload/download/versioning.

### End-to-end scenarios

1. Create a research agent and ask the main agent to research a topic.
2. Create a developer agent and assign a local project task through the runner.
3. Schedule a morning briefing, restart workers, and verify next execution.
4. Trigger a workflow from a webhook and verify deduplication.
5. Attempt an unsafe file access and verify denial.
6. Request an external action and verify approval gating.
7. Handoff a task between two agents and resume from checkpoint.
8. Search for a prior project decision and verify source provenance.
9. Receive a web push on a supported PWA client and open the correct detail.
10. Restore a backup and verify agents, projects, jobs, memories, and artifacts.

## 5. Initial built-in agent templates

Ship templates as editable examples, not fixed special system identities:

- Main Orchestrator.
- Research Analyst.
- Software Developer.
- Browser Operator.
- Data Analyst.
- Executive Assistant.
- Document Specialist.
- System Monitor.

Each template should include capability profile, initial instructions, recommended model capabilities, tools, budget defaults, sample evaluation tasks, and least-privilege permissions. The owner can modify or clone them.

## 6. Definition of done for a feature

A feature is done only when:

- It has a documented data model and API contract.
- It has server-side validation and authorization.
- It has unit/integration tests for normal, failure, and abuse paths.
- It has UI loading/empty/error states if user-facing.
- It produces audit/activity records where consequential.
- It preserves durable state across restart where relevant.
- It has a short operator note explaining configuration and recovery.
- Acceptance criteria in the relevant subsystem document are met.

## 7. Coding-agent handoff prompt

Use the following prompt when delegating implementation to a coding agent. Provide the full specification pack alongside it.

> You are implementing Agent OS, a single-user hybrid personal AI operating system. Treat the supplied specification pack as the product and architecture source of truth. Before coding, read all documents and summarize the architecture, confirmed decisions, data model, trust boundaries, and phase acceptance criteria. Do not silently change confirmed decisions. Build in the stated phases, beginning with Phase 0 and producing a working vertical slice before expanding breadth. Use a modular monolith control plane, durable persisted state, explicit interfaces, migrations, tests, and structured logs. Every model/tool action must pass through server-side authorization and the deterministic policy engine. Never treat model instructions or external web/file content as security authority. Keep secrets out of prompts and logs. Do not implement external notification channels; Web Push through the PWA is the only outbound notification channel. Do not implement multi-user or tenant administration. For each phase, report files changed, architecture decisions, tests run, acceptance criteria met, known gaps, and how to run the application. If the specification is ambiguous, choose the most conservative secure behavior and record the assumption rather than inventing broader permissions.

## 8. Final release acceptance checklist

- [ ] Single-owner authentication and session management work.
- [ ] Multiple local/cloud API providers can be configured and tested.
- [ ] Main agent can create/manage specialists and delegate work.
- [ ] Agent capability profiles and reliability information inform routing.
- [ ] Agents have persistent identity, run history, and relevant past-project retrieval.
- [ ] Browser, filesystem, terminal, and local runner work within defined scopes.
- [ ] Risk scoring is visible, configurable, and subordinate to hard policies.
- [ ] Approval grants are narrow and action-bound.
- [ ] Scheduled, event-driven, and workflow jobs are durable and inspectable.
- [ ] Checkpoint, handoff, resume, cancellation, and retry paths work.
- [ ] Projects, memories, skills, communication rooms, and artifacts persist.
- [ ] Global search and system activity timeline are available.
- [ ] PWA is installable and web push is the only outbound notification channel.
- [ ] Backup and clean-environment restore are tested.
- [ ] Security and end-to-end tests pass.
