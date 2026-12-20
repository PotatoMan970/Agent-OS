# Master Product Requirements Document (PRD)

**Product:** Agent OS — working name  
**Version:** 1.0 baseline  
**Status:** Ready for architecture and phased implementation

## 1. Product summary

Agent OS is a single-user, hybrid personal AI operating system. One main agent coordinates an expandable ecosystem of specialized agents that can research, code, operate browsers, work with files, use tools, manage projects, and execute scheduled or event-triggered work. The system maintains continuity across conversations, tasks, projects, and restarts.

The product is not merely a chatbot with multiple personas. It is a durable environment for delegating work to AI agents, observing their execution, controlling their permissions, and accumulating reusable knowledge and capabilities over time.

The owner interacts through an installable responsive Progressive Web App (PWA). The PWA works on desktop and phone. Web Push from the PWA/dashboard is the only outbound notification channel.

## 2. Vision and product principles

### Vision

Create a dependable personal AI operating system that can understand the owner's objectives, assemble and manage the right agent workforce, execute work across local and cloud resources, remember relevant past work, and improve its capabilities without escaping the owner's control.

### Product principles

1. **One owner, one control plane:** All data and configuration belong to one authenticated user.
2. **One main agent, many specialists:** The main agent coordinates; specialized agents execute defined responsibilities.
3. **Persistent identity, bounded execution:** Agents remember their work history, while individual runs execute in isolated and recoverable environments.
4. **Hybrid by design:** Models and execution resources may be local or cloud-hosted independently.
5. **Autonomy is earned by risk:** The system selects the least restrictive safe execution path based on risk and explicit policy.
6. **Observable by default:** Important actions, tool calls, state changes, and decisions are recorded and inspectable.
7. **Extensible, not hardcoded:** Agents, tools, skills, providers, triggers, and workflows are data/configuration-driven.
8. **Durable work:** Long-running tasks survive service restarts and can be paused, resumed, retried, or cancelled.
9. **Human ownership:** High-impact or irreversible actions remain under explicit owner control.
10. **No notification sprawl:** Outbound notifications use web push only; all notices also live in the app inbox.

## 3. Goals

- Provide a main agent that can create, configure, supervise, and coordinate specialized agents.
- Allow the owner to add many local and cloud model/API providers and assign models per agent or per task.
- Give agents browser, filesystem, terminal, container, and integration capabilities through a centralized tool gateway.
- Preserve agent identities, memory, task history, learned procedures, artifacts, and relevant project context.
- Run scheduled, event-driven, continuous-monitoring, and multi-agent workflow jobs.
- Let the main agent create agents, skills, tools, jobs, and workflows within permission boundaries.
- Provide risk-based autonomy with configurable policy thresholds and mandatory security rules.
- Offer live observability, global search, activity timeline, agent communication rooms, and task replay.
- Deliver a responsive PWA with install support and dashboard-only web push.
- Support backup, restore, and recovery of the complete ecosystem.

## 4. Non-goals for the initial release

- Multi-tenant SaaS, teams, organization billing, or user invitations.
- A public agent marketplace or public sharing network. Import/export can be supported without a public marketplace.
- A native iOS/Android application; the PWA is the mobile product.
- Replacing the owner's operating system or giving agents unrestricted host access.
- Unrestricted autonomous spending, purchases, public publishing, credential disclosure, or destructive system administration.
- Training foundational models from scratch.
- Guaranteed execution when both cloud services and all eligible local runners are offline.
- Full interactive desktop automation as a release blocker; provide an adapter path for it after core browser and terminal support.

## 5. Users and ownership model

There is exactly one application owner. There are no end-user roles or organization memberships. The owner can configure the system and approve actions. Agents are system actors, not human accounts.

Although single-user, the application must still implement authentication, session security, server-side authorization, CSRF protections where applicable, secure secrets storage, auditability, and local-runner authentication.

## 6. Core product concepts

| Concept | Description |
|---|---|
| Main agent | System orchestrator and primary conversational interface |
| Specialized agent | Reusable worker with identity, instructions, capabilities, memory, model preferences, and permissions |
| Agent run | One execution of an agent for a task |
| Task | Trackable unit of work with status, inputs, dependencies, output, and owner |
| Job | Saved executable definition with triggers and run policy |
| Workflow | Multi-step graph of jobs/tasks with branching, parallelism, and dependencies |
| Project | Persistent context, resources, goals, agents, and task history for a body of work |
| Skill | Versioned reusable procedure or capability package |
| Tool | Callable action through a provider, MCP server, or built-in adapter |
| Provider | Model/API connection with credentials, endpoint, capabilities, and available models |
| Workspace | Persistent logical file area associated with an agent or project |
| Artifact | File or structured result created by an agent run |
| Memory | Curated information retrieved when relevant, separate from raw logs |
| Event | Internal or external occurrence that may trigger a workflow |
| Approval | Owner decision required by policy before a protected action proceeds |

## 7. Functional requirements

Priority labels: **P0** = required for useful first release; **P1** = important follow-on; **P2** = advanced enhancement.

### 7.1 Main intelligence and orchestration

- **PRD-MAIN-001 (P0):** Provide one primary chat interface backed by a configurable main-agent definition.
- **PRD-MAIN-002 (P0):** Main agent can create, edit, clone, disable, archive, and delete specialized agents, subject to confirmation for destructive configuration changes.
- **PRD-MAIN-003 (P0):** Main agent can delegate tasks to one or more agents and collect structured results.
- **PRD-MAIN-004 (P0):** Main agent can inspect agent capability profiles before delegation.
- **PRD-MAIN-005 (P0):** Main agent can monitor, pause, resume, cancel, and retry eligible agent runs.
- **PRD-MAIN-006 (P0):** Main agent can create and modify jobs/workflows within policy limits.
- **PRD-MAIN-007 (P1):** Main agent can propose new tools or skills, test them in isolation, and request installation approval where required.
- **PRD-MAIN-008 (P1):** Main agent can maintain long-term objectives and progress plans.
- **PRD-MAIN-009 (P1):** Main agent can proactively surface useful observations and recommendations, controlled by user-configurable quiet hours and thresholds.
- **PRD-MAIN-010 (P0):** Main agent cannot bypass deterministic authorization, hard-deny rules, budgets, or approval requirements.

### 7.2 Agent management

- **PRD-AGENT-001 (P0):** The owner can create an arbitrary number of agent definitions, limited only by configurable resource quotas.
- **PRD-AGENT-002 (P0):** Each agent definition contains instructions, model preferences, tools, skills, permissions, memory policy, workspace association, budgets, and status.
- **PRD-AGENT-003 (P0):** Each agent has a stable identity and persistent history across runs.
- **PRD-AGENT-004 (P0):** Each agent exposes a capability profile including supported task classes, tools, model requirements, context constraints, and permissions.
- **PRD-AGENT-005 (P0):** Agents can access relevant prior tasks, artifacts, and projects through scoped retrieval.
- **PRD-AGENT-006 (P1):** Agents can form hierarchical teams and manage subordinate agents within bounded depth and concurrency limits.
- **PRD-AGENT-007 (P1):** Agents can communicate through task-specific rooms with structured messages and attachments.
- **PRD-AGENT-008 (P1):** Agents can hand off work, checkpoint state, and resume later or on another eligible agent.
- **PRD-AGENT-009 (P1):** The system maintains reliability metrics per agent and task category.
- **PRD-AGENT-010 (P0):** Agent configuration changes are versioned and reversible.

### 7.3 Tools and computer access

- **PRD-TOOLS-001 (P0):** Provide Playwright browser automation with isolated contexts, screenshots, navigation, downloads, uploads, and interaction.
- **PRD-TOOLS-002 (P0):** Provide filesystem access scoped to explicitly authorized workspaces/directories.
- **PRD-TOOLS-003 (P0):** Provide shell/terminal execution inside isolated containers with time, memory, CPU, disk, and network limits.
- **PRD-TOOLS-004 (P0):** Provide file artifact ingestion and output management.
- **PRD-TOOLS-005 (P0):** Support MCP-compatible servers and native API adapters through a centralized tool gateway.
- **PRD-TOOLS-006 (P1):** Support a local runner that exposes selected local files, models, processes, and tools over an authenticated outbound channel.
- **PRD-TOOLS-007 (P1):** Support interactive desktop automation through a separate adapter; do not grant it by default.
- **PRD-TOOLS-008 (P0):** Every tool call is authorized and logged before/after execution.

### 7.4 Model and provider management

- **PRD-MODEL-001 (P0):** Settings allows the owner to add many provider connections without a hardcoded provider count.
- **PRD-MODEL-002 (P0):** Providers can be classified as local, cloud, or custom/hybrid.
- **PRD-MODEL-003 (P0):** Support OpenAI-compatible endpoints, Anthropic-compatible APIs, llama.cpp-compatible endpoints, and Ollama; provider adapters remain extensible.
- **PRD-MODEL-004 (P0):** Each provider supports endpoint, credential reference, connection test, model catalog, and capability metadata.
- **PRD-MODEL-005 (P0):** The owner can select a model per agent, set preferences, or allow main-agent routing.
- **PRD-MODEL-006 (P1):** Router can choose models based on task complexity, capability, context window, latency, cost, privacy, and availability.
- **PRD-MODEL-007 (P0):** Provider failure can trigger configured fallback or graceful task pause; fallback must respect locality and privacy policy.
- **PRD-MODEL-008 (P0):** Track provider health, latency, token usage, and estimated cost where provider data allows.

### 7.5 Memory and history

- **PRD-MEM-001 (P0):** Preserve task/run history separately from curated long-term memory.
- **PRD-MEM-002 (P0):** Agents can retrieve their own relevant prior tasks, decisions, artifacts, and projects.
- **PRD-MEM-003 (P0):** Shared and project memory can be accessed according to explicit scope permissions.
- **PRD-MEM-004 (P0):** Memories include source/provenance, timestamp, confidence, scope, and version/status metadata.
- **PRD-MEM-005 (P1):** Support memory proposal, consolidation, duplicate detection, stale-memory review, and owner editing/deletion.
- **PRD-MEM-006 (P0):** Retrieval combines semantic search, keyword search, metadata filters, and recency/relevance ranking.
- **PRD-MEM-007 (P0):** The system must not blindly inject all previous history into every model context; it retrieves relevant excerpts only.

### 7.6 Projects and goals

- **PRD-PROJ-001 (P0):** Owner can create projects with description, goals, instructions, files, repositories, agents, memory, and task history.
- **PRD-PROJ-002 (P0):** Runs can be associated with zero or more authorized projects.
- **PRD-PROJ-003 (P0):** Agents can discover and retrieve relevant prior project context when authorized.
- **PRD-PROJ-004 (P1):** Projects support objectives, milestones, tasks, status, and progress summaries.
- **PRD-PROJ-005 (P1):** Main agent can maintain cross-project priorities and identify dependencies.

### 7.7 Jobs, schedules, events, and workflows

- **PRD-JOB-001 (P0):** Support manual, scheduled, event-triggered, and workflow-invoked jobs.
- **PRD-JOB-002 (P0):** Schedules support one-time, recurring interval, and cron-like calendar expressions with explicit timezone.
- **PRD-JOB-003 (P0):** Support event sources including webhooks, internal events, filesystem watchers through local runner, and polling adapters.
- **PRD-JOB-004 (P0):** Job runs persist state, checkpoints, outputs, errors, and retry history.
- **PRD-JOB-005 (P0):** Jobs support concurrency limits, idempotency keys, timeouts, budgets, retry policy, and cancellation.
- **PRD-JOB-006 (P1):** Workflows support dependencies, conditional branches, parallel steps, waits, and human approval steps.
- **PRD-JOB-007 (P0):** Owner can pause, resume, edit, clone, disable, and inspect jobs.
- **PRD-JOB-008 (P0):** Job completions, failures, and approvals appear in the in-app notification inbox; web push is sent when enabled.

### 7.8 Skills and self-expansion

- **PRD-SKILL-001 (P1):** Skills are versioned reusable procedures with instructions, inputs, outputs, required tools, and tests.
- **PRD-SKILL-002 (P1):** Agents can propose new skills based on repeated work, but activation follows validation and policy.
- **PRD-SKILL-003 (P1):** Skills can be assigned to agents or shared across authorized agents.
- **PRD-SKILL-004 (P1):** Imported skills are treated as untrusted until reviewed and tested.

### 7.9 Observability, search, and artifacts

- **PRD-OBS-001 (P0):** Show live agent and task status with timestamps and progress.
- **PRD-OBS-002 (P0):** Record tool calls, model calls, approvals, configuration changes, and significant agent decisions.
- **PRD-OBS-003 (P1):** Support execution inspection and replay from recorded inputs/tool results where safe and technically possible.
- **PRD-OBS-004 (P0):** Provide a system-wide chronological activity timeline.
- **PRD-OBS-005 (P0):** Provide global search across agents, tasks, jobs, projects, conversations, memories, artifacts, and logs.
- **PRD-OBS-006 (P0):** Store artifacts with metadata, origin run, project/agent links, and version history.
- **PRD-OBS-007 (P1):** Calculate agent reliability by task category and show sample size/confidence; avoid presenting tiny samples as definitive.

### 7.10 PWA and notifications

- **PRD-PWA-001 (P0):** Application is responsive and installable as a PWA on supported desktop and mobile browsers.
- **PRD-PWA-002 (P0):** Provide a unified dashboard experience with mobile-optimized navigation and task actions.
- **PRD-PWA-003 (P0):** Web Push is the only outbound notification delivery channel.
- **PRD-PWA-004 (P0):** In-app notification inbox stores notifications regardless of push permission or support.
- **PRD-PWA-005 (P0):** Notification links open the relevant agent, task, approval, job, project, or artifact.
- **PRD-PWA-006 (P1):** Support notification categories, priority, quiet hours, per-category preferences, and deduplication.
- **PRD-PWA-007 (P0):** If push is unavailable, permission is denied, or subscription expires, the app remains fully usable and shows inbox notifications.

### 7.11 Security and administration

- **PRD-SEC-001 (P0):** Single-user authentication with no public registration.
- **PRD-SEC-002 (P0):** Central authorization layer evaluates every tool/action request.
- **PRD-SEC-003 (P0):** Risk engine scores action context and selects an execution/approval path.
- **PRD-SEC-004 (P0):** Deterministic hard-deny policies and mandatory approvals override model judgment and risk score.
- **PRD-SEC-005 (P0):** Secrets are encrypted at rest and never placed in model-visible prompts unless explicitly transformed into a narrowly scoped token/operation.
- **PRD-SEC-006 (P0):** Local runner authenticates outbound to control plane and only exposes explicitly approved capabilities.
- **PRD-SEC-007 (P0):** Maintain immutable or tamper-evident audit records for sensitive actions.
- **PRD-SEC-008 (P0):** Support backups and tested restoration of database, configuration, memories, jobs, and artifacts.

## 8. Key user journeys

### Journey A — Create a specialized agent

1. Owner asks the main agent to create a specialist or uses the Agents page.
2. Main agent drafts an agent definition and capability profile.
3. System validates required model, tools, permissions, budget, and workspace.
4. Main agent runs a safe test/evaluation if available.
5. Owner approves permissions above the automatic policy threshold.
6. Agent is saved with version 1 and becomes available for delegation.

### Journey B — Delegate complex work

1. Owner describes the desired outcome.
2. Main agent decomposes it into tasks and identifies required capabilities.
3. It selects agents based on capability fit, reliability, availability, project knowledge, model suitability, and budget.
4. Risk engine evaluates each proposed action and tool requirement.
5. Tasks execute in parallel or sequence as appropriate.
6. Main agent reviews results, requests revisions if needed, and synthesizes a final deliverable.
7. Artifacts and relevant memories are stored; activity timeline is updated.

### Journey C — Schedule recurring work

1. Owner describes a recurring outcome in chat or Jobs page.
2. Main agent proposes a job/workflow with schedule, timezone, agents, budgets, and output destination.
3. Owner reviews the generated definition and risk policy.
4. Job is saved and the scheduler registers it.
5. Each run persists state and results, handles retry/pause policy, and creates notifications.

### Journey D — Resume historical project work

1. Agent receives a task associated with a project.
2. Context retrieval searches relevant project decisions, previous runs, artifacts, and agent-specific history.
3. The agent receives a bounded context pack with source links and freshness metadata.
4. It continues work and references prior decisions rather than repeating discovery.

### Journey E — Approve a risky action from phone

1. A job or agent reaches an approval gate.
2. The in-app inbox receives an approval request; web push may alert the owner.
3. Owner opens the deep link in the PWA.
4. UI shows proposed action, target, rationale, risk factors, consequences, and available choices.
5. Owner approves once, denies, or edits constraints.
6. Approval is recorded and execution resumes only if policy still permits it.

## 9. Non-functional requirements

- **Reliability:** Durable tasks/jobs must survive process restarts. Critical state is persisted before external side effects.
- **Security:** Default-deny for unconfigured capabilities; least privilege; no unrestricted host access.
- **Privacy:** Model routing honors local/cloud policy. Sensitive project or memory data cannot be sent to a cloud model if configured as local-only.
- **Performance:** Dashboard common navigation should feel responsive; long-running work must be asynchronous and never block chat/API requests.
- **Scalability:** Single-user scope, but architecture should handle many agents and concurrent runs through quotas and worker scaling.
- **Maintainability:** Modular monolith with explicit interfaces; avoid premature microservices.
- **Portability:** Docker Compose deployment and exportable data/artifacts.
- **Accessibility:** Keyboard navigable, readable contrast, semantic labels, reduced-motion support.
- **Observability:** Structured logs, metrics, traces/correlation IDs, and per-run diagnostics.
- **Recoverability:** Documented backup, restore, and disaster recovery procedure.

## 10. Success metrics

- Owner can create and run a specialist without editing source code.
- Main agent can delegate a multi-agent task and synthesize outputs.
- A scheduled job executes at the intended local time and survives restart.
- A task requiring local files waits safely while local runner is unavailable and resumes when it reconnects.
- Agents retrieve relevant prior project work without indiscriminately loading all history.
- Risky actions are blocked or gated according to policy even if the model asks to proceed.
- The owner can inspect what an agent did and why.
- PWA notifications open the exact related object where supported; the inbox remains complete.
- Backup restore recreates the configured ecosystem and its durable state.

## 11. Release scope

### Release 1 — Useful personal agent OS (P0)

Single-user auth, PWA shell, main agent chat, provider registry, agent definitions, model routing basics, browser/terminal/filesystem tools, local runner, tasks/runs, persistent PostgreSQL storage, basic memory retrieval, risk/policy layer, approval inbox, scheduled jobs, artifacts, activity feed, web push, Docker Compose deployment, backup/restore.

### Release 2 — Mature multi-agent operations (P1)

Agent hierarchy, team rooms, handoff/resume, workflows and event triggers, project goals, skill registry, evaluations/reliability, global search, advanced observability/replay, proactive suggestions, advanced capability routing.

### Release 3 — Advanced self-expansion (P2)

Tool/skill generation and isolated testing, richer desktop automation, agent marketplace/import management, advanced optimization, sophisticated proactive planning, optional multiple local runners.

## 12. Open implementation questions

The product direction is settled. The following are implementation parameters, not unresolved product decisions: hosting provider, domain/TLS setup, backup retention window, model provider adapter library, exact container runtime limits, and the first set of built-in agent templates. These should be recorded in deployment configuration and not hardcoded into agent logic.
