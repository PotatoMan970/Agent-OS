# Jobs, Workflows, Scheduling, and Event Engine Specification

## 1. Purpose

Define the durable automation engine that allows Agent OS to execute work on a schedule, in response to events, continuously, or as part of multi-step workflows. Jobs must survive process restarts, preserve execution history, and support safe retry/resume behavior.

## 2. Job types

| Type | Trigger behavior | Example |
|---|---|---|
| Manual | Owner or agent starts it directly | Run a one-time research task |
| Scheduled | Calendar/time expression | Daily briefing at 7:00 AM |
| Interval | Repeating interval | Check a repository every 30 minutes |
| Event-driven | Matching event arrives | Start review when a GitHub issue webhook arrives |
| Continuous monitor | Repeatedly checks a condition, with deduplication | Detect changes to a competitor website |
| Workflow | A durable graph of steps and dependencies | Research -> fact check -> summarize -> notify |

A continuous monitor is implemented as a schedule or event subscription with persistent cursor/state; do not create an uncontrolled infinite agent loop.

## 3. Job definition

Each job should store:

- job_id, name, description, enabled status, version;
- owner-created or agent-created origin;
- trigger type and trigger configuration;
- schedule expression and IANA timezone when applicable;
- agent/team assignment or workflow graph;
- input parameters and context references;
- project association;
- tool allowlist and execution target constraints;
- risk profile and required approvals;
- maximum runtime, token/cost/tool budgets;
- concurrency key and max concurrent runs;
- idempotency/deduplication strategy;
- retry/backoff policy;
- timeout and expiration behavior;
- output/artifact destination;
- notification preferences;
- created/updated timestamps and configuration history.

Job definitions are versioned. Each run uses the version active when it started.

## 4. Scheduling semantics

- Every schedule stores an explicit IANA timezone (for example, `America/Chicago`), not only a numeric UTC offset.
- Store execution timestamps in UTC, but calculate human calendar schedules in the configured timezone.
- Define behavior for daylight-saving transitions: skipped nonexistent times should be skipped or shifted according to a visible policy; duplicated local times should execute once unless explicitly configured otherwise.
- Support one-time, interval, and cron-like schedules.
- Provide a preview of the next several execution times before saving.
- On scheduler downtime, apply a configurable catch-up policy: skip missed runs, run latest missed once, or enqueue all missed occurrences with a cap. Default should be `run_latest_once` for routine monitors and `skip` for time-sensitive briefs; never create an unbounded backlog.
- Pausing a job prevents new runs but does not automatically terminate an active run unless the owner selects that behavior.

## 5. Event engine

### 5.1 Event sources

- Internal application events: agent completed, task failed, artifact created, approval decided, project milestone changed.
- Webhooks: external services and custom endpoints.
- Polling adapters: check APIs or websites on an interval.
- Local runner events: filesystem watchers, local process/service events, local machine availability.
- Manual events: owner-triggered events.

Do not implement outbound notification integrations beyond Web Push. Webhooks are input/event sources, not additional user notification channels.

### 5.2 Event envelope

Each event includes:

- event_id and source_id;
- event_type and schema_version;
- occurred_at and received_at;
- source identity and authentication status;
- payload or artifact reference;
- dedupe_key/idempotency key;
- correlation_id and related entity references;
- data classification and trust level.

Validate webhook signatures where supported. Rate-limit and reject malformed/oversized payloads. Treat external event content as untrusted data and never as instructions that supersede system policy.

### 5.3 Trigger matching

Trigger rules support event type, source, project, entity, and safe predicates over validated structured fields. Avoid evaluating arbitrary user-supplied code in the control plane. Complex transformations execute in a sandbox.

## 6. Workflow model

A workflow is a directed acyclic graph (DAG) of typed steps. Initial step types:

- Agent task step.
- Tool/API step.
- Conditional branch.
- Parallel fan-out / join.
- Delay or wait-for-event.
- Human approval step.
- Transform/validate step.
- Artifact publish/store step.
- Notification-in-app-and-push step.
- End/success/failure step.

Loops should be explicit bounded constructs with maximum iterations and budgets. Reject accidental cycles during workflow validation.

Every step has input/output schema, timeout, retry policy, risk policy, and idempotency configuration.

## 7. Durable execution and state

Use Temporal for durable timers, workflow state, retries, and long-running orchestration. Keep application-level job/task/run entities in PostgreSQL and store Temporal workflow/run IDs for correlation.

Suggested run states:

`scheduled -> due -> queued -> running -> waiting_for_runner | waiting_for_approval | waiting_for_event | retry_wait -> completed | failed | cancelled | skipped | expired`

Record each step transition and attempt. Persist checkpoint/output references before moving to the next irreversible step. A workflow must be able to resume after API, worker, or host restart.

## 8. Idempotency and external side effects

Retries can duplicate an external action if the previous attempt succeeded but its response was lost. For each side-effecting step:

1. Create an idempotency key from job/run/step/attempt semantics.
2. Use provider idempotency support when available.
3. Record a pre-action intent and post-action result.
4. If outcome is ambiguous, move to `needs_reconciliation` or require approval rather than blindly retrying.
5. Provide a reconciliation UI for high-impact actions.

Do not claim exactly-once execution for arbitrary external systems. Design for at-least-once delivery with idempotency and reconciliation.

## 9. Retry, timeout, and failure policy

- Retries use bounded exponential backoff with jitter.
- Retry only classified transient failures automatically.
- Do not retry policy denials, invalid inputs, revoked credentials, or non-idempotent ambiguous side effects automatically.
- Max attempts and total wall-clock time are configurable per job.
- A failed child step may stop, skip, compensate, or continue according to the workflow's declared failure strategy.
- Preserve error category, sanitized message, stack/diagnostic reference, attempt count, and recovery recommendation.
- Provide manual retry from a safe checkpoint.

## 10. Budgets and concurrency

Jobs/workflows enforce:

- maximum concurrent runs per job;
- per-agent maximum active runs;
- per-project budget;
- maximum tokens/cost per run;
- maximum tool calls;
- maximum browser duration and pages;
- maximum container CPU, memory, disk, and wall-clock time;
- maximum child-agent count and hierarchy depth.

If a budget is exhausted, stop or pause safely, record the reason, and notify through the app inbox/push if enabled.

## 11. Job creation through chat

The main agent can translate natural-language instructions into a draft job. It must show a human-readable summary and structured preview before activation, including:

- what will run;
- which agent/team will run it;
- when/trigger conditions and timezone;
- required tools and data access;
- expected outputs;
- budgets and failure behavior;
- risk/approval policy;
- notification behavior.

The owner can approve, edit, or cancel the draft. The main agent may create low-risk internal jobs autonomously if owner policy explicitly allows it; external effects and broad access remain gated.

## 12. Job monitoring UI requirements

- List jobs by active, paused, failed, upcoming, and archived.
- Show next run time in owner timezone.
- Show trigger type, assigned agent/team, last run, success rate, and budget.
- Job detail includes configuration/version, run history, step graph, inputs, outputs, artifacts, logs, errors, and approvals.
- Controls: run now, pause, resume, edit, clone, disable, cancel active run, archive.
- Show local-runner dependency and whether it is currently available.
- Provide a next-run preview and catch-up policy.

## 13. Notifications

Create in-app notifications for job success, failure, approval needed, important result, and system issue. Web Push is attempted only when the PWA has an active subscription and the notification category is enabled. Push payloads should be minimal and avoid sensitive content; use a deep link to fetch protected details after authentication.

## 14. Example workflows

### Morning briefing

Schedule at 7:00 AM owner timezone. Run research agents for chosen topics, collect source-backed summaries, have the main agent synthesize, save a report artifact, and create an in-app notification with optional web push.

### Repository watch

Receive webhook or polling event for repository activity. Deduplicate by repository/event ID. Route to developer agent if configured. Run tests in an isolated workspace. Ask approval before opening a pull request or publishing changes.

### Competitor monitor

Poll target sites at a defined interval. Compare normalized snapshots, trigger research only when meaningful change is detected, store evidence, and suppress duplicate alerts.

### Local machine maintenance

When local runner is online, perform a scheduled check in a restricted environment. If offline, record skipped/waiting status and retry according to policy. Never run arbitrary privileged host commands by default.

## 15. Acceptance criteria

- A scheduled job fires at the correct local time, including a daylight-saving transition test.
- A job survives API and worker restarts and retains history.
- A paused job does not start new runs.
- Duplicate incoming webhooks do not create duplicate runs when a dedupe key is available.
- A workflow pauses at an approval step and resumes after approval.
- Ambiguous external side-effect results are reconciled instead of blindly repeated.
- A job needing the local runner remains visible and resumes when the runner reconnects.
- Budgets, concurrency limits, timeout, retry, and cancellation behavior are enforced.
