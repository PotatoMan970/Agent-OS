# UI, Dashboard, and Progressive Web App Specification

## 1. Experience goals

The interface should feel like a mission-control environment for a personal AI workforce: approachable for normal conversation, but deep enough to inspect and manage every important system capability. Desktop is optimized for configuration and observation; mobile is optimized for chat, approvals, status, and quick control.

The same web application serves both. It is installable as a PWA. There is no separate native mobile app and no additional notification channel beyond Web Push.

## 2. Navigation and information architecture

Primary navigation:

1. **Home** — system overview, main-agent entry point, active work, approvals, and recent activity.
2. **Chat** — conversation with main agent; supports task creation and natural-language management.
3. **Agents** — directory, creation, hierarchy, profiles, versions, memory/history, permissions, evaluations.
4. **Jobs** — scheduled jobs, event triggers, monitors, workflows, run history.
5. **Tasks** — active/queued/waiting/completed/failed work and task detail.
6. **Projects** — objectives, milestones, resources, agents, memory, files, and project timeline.
7. **Skills** — registry, versions, tests, trust status, agent assignments.
8. **Memory** — search and manage owner/shared/agent/project memories.
9. **Tools** — built-in tools, MCP servers, API integrations, local runner capabilities.
10. **Models** — provider connections, model catalog, routing, health, and usage.
11. **Artifacts** — generated files and version history.
12. **Activity** — system-wide timeline, filters, run traces, and audit inspection.
13. **Settings** — account, security, risk policy, notifications, local runners, storage, backup, and appearance.

Global search must be available from the main navigation/header on desktop and mobile. It searches agents, tasks, jobs, projects, conversations, memories, artifacts, and activity records according to access policy.

## 3. Home dashboard

Home should answer: What is happening? What needs my attention? What did the system finish? What is scheduled next?

Recommended sections:

- Main agent status and prompt box.
- Active agents and current task summaries.
- Approvals requiring owner action.
- Jobs currently running or scheduled next.
- Recent completed work and artifacts.
- System/local-runner/provider health.
- Proactive suggestions, grouped and deduplicated.
- Recent activity timeline.

Avoid decorative metrics with no action. Every status card should deep-link to the underlying entity.

## 4. Main chat

The chat page is the primary control surface. It supports:

- Streaming responses.
- Task cards embedded in conversation.
- Agent delegation summaries.
- Job/workflow draft previews and confirmation.
- Approval cards with risk details.
- Artifact previews/download links.
- Source and memory references.
- Run progress and status.
- Stop/cancel controls for active work.
- Message-to-task conversion and follow-up on an existing task.

The UI must distinguish a conversational answer from a durable job/task that will continue after the conversation ends.

## 5. Agent pages

### Agent directory

Show name, role, status, current run, capabilities, reliability summary, model preference, and last active date. Support search, filters, create, clone, pause, archive, and compare.

### Agent detail tabs

- Overview: purpose, status, active runs, profile, and key metrics.
- Instructions: versioned system/role instructions.
- Capabilities: supported task types, tools, constraints, required model features.
- Models: fixed/preferred/automatic routing policy.
- Tools & skills: allowed capabilities and assigned versions.
- Memory: relevant persistent memories and source history.
- History: prior tasks, decisions, failures, projects, and artifacts.
- Workspace: logical files and recent changes.
- Permissions: explicit grants and inherited constraints.
- Evaluations: test suite, scores, sample sizes, and trends.
- Versions: diffs, restore, and changelog.

## 6. Job and workflow pages

Job list filters: active, paused, upcoming, waiting, failed, completed, and archived. Show schedule/timezone, assigned agent/team, next run, last result, status, and budget.

Job detail includes:

- Natural-language summary and full configuration.
- Trigger and schedule preview.
- Timezone and daylight-saving behavior.
- Workflow graph and step status.
- Run history with attempt details.
- Current checkpoint/wait reason.
- Logs and artifacts.
- Budget consumption.
- Local runner dependency.
- Risk policy and approval gates.

Controls: run now, pause, resume, edit, clone, disable, archive, cancel active run, and inspect failed run. Destructive/side-effecting edits should show the impact before save.

## 7. Project workspace

A project page consolidates instructions, objectives, milestones, task board, assigned agents, repository/file references, artifacts, memories, decisions, and activity. Project-aware search should make it easy to find the last relevant implementation decision or previous agent work.

Project memory and files are not automatically available to every agent. The UI should show which agents have access.

## 8. Settings

### 8.1 Provider management

Allow adding many model/API providers. A provider form includes:

- Display name and provider type.
- Local/cloud/custom classification.
- Base URL/endpoint.
- Credential input or secret reference.
- API compatibility type/adapter.
- Connection test.
- Model discovery or manual model entry.
- Default headers/options where supported.
- Locality/privacy labels.
- Enabled/disabled status.

Model detail includes capabilities, context window, supported modalities, pricing metadata, latency/availability observations, and routing eligibility. Never reveal a saved secret after initial entry; offer rotate/replace/revoke.

### 8.2 Risk and autonomy

Provide editable weights, autonomy bands, hard-deny rules (read-only display for non-removable rules), approval policies, and action-category defaults. Include a sandboxed “what would happen?” risk simulator that evaluates a sample action without executing it.

### 8.3 Local runner

Show paired devices, heartbeat, version, advertised capabilities, local models, workspace root grants, status, last seen, and revoke/re-pair controls.

### 8.4 Notifications

Web Push is the sole outbound channel. Settings include permission/subscription status, test push, categories, priority thresholds, quiet hours, and revoke subscription. In-app inbox is always available even when push is disabled.

### 8.5 Security and backups

Owner authentication, active sessions, runner identities, credential vault status, backup schedule, last successful backup, restore point list, and restore instructions.

## 9. Activity, global search, and communication rooms

### Activity timeline

Chronological feed of important system events with filters for actor, project, agent, job, task, event type, and date. Clicking an event opens the related run/approval/artifact/configuration version.

### Global search

One search field with grouped results. Filters include entity type, project, agent, date range, status, and source. Show why a result matched and preserve access boundaries. Search should support semantic and exact keyword modes.

### Agent communication rooms

Task-specific room view shows agents involved, message thread, shared artifacts, decisions, task dependencies, and handoff state. Distinguish ordinary messages from canonical task decisions.

## 10. Notifications and PWA behavior

### PWA requirements

- Web app manifest with name, icons, theme colors, start URL, and standalone display mode.
- Service worker for app shell caching and Web Push reception.
- Install affordance when browser supports installation.
- Responsive layouts and touch-friendly controls.
- Offline fallback page and cached shell; do not pretend agent execution or fresh data is available offline.
- Version/update notice when a new service worker is ready; safe refresh behavior.

### Web Push

- Ask permission only after the owner enables notifications or performs an explicit action; do not prompt on first page load.
- Register VAPID subscription and associate it with the single owner/device.
- Push payload contains minimal text and a deep link, not private report contents or secrets.
- On click, open the exact related entity after authentication.
- Handle expired/rejected subscriptions and offer re-enable controls.
- In-app notification inbox persists all notifications even if push cannot be delivered.
- No email/SMS/Discord/Signal/mobile push gateway integrations.

Push availability and installation behavior vary by browser and OS. The UI must gracefully explain unsupported environments and retain inbox functionality.

## 11. Mobile-specific behavior

Mobile priority surfaces:

- Main chat.
- Agent/task status.
- Approval review.
- Job run detail.
- Notifications inbox.
- Quick pause/resume/cancel.
- Artifact preview/download.

Use bottom navigation or a compact drawer for primary areas. Avoid exposing every advanced configuration field in dense mobile forms; provide readable summaries and dedicated detail screens. Advanced agent editing can remain available on mobile but should not be optimized ahead of desktop.

## 12. Visual and interaction guidelines

- Use a restrained, consistent visual system with clear hierarchy.
- Dense operational tables should support filters and column hiding.
- Status must always include text/icon, not color alone.
- Risk scores show score, factors, and plain-language explanation.
- Approval UI must make target, impact, and reversibility obvious.
- Destructive actions require clear confirmation and contextual consequence.
- Use skeletons for loading and explicit empty/error/offline states.
- Support keyboard navigation, visible focus, semantic labels, and reduced motion.
- Preserve user text and unsaved form state where possible.

## 13. UI state and realtime contracts

The client uses durable API reads as the source of truth. WebSocket/SSE events update the view optimistically, but after reconnect or event gaps the client refetches current task/agent/job state. Show connection state. A dropped realtime channel must not imply that work stopped.

## 14. UI acceptance criteria

- Owner can use the PWA on desktop and phone with the same account and data.
- The PWA is installable on supported browsers and opens in standalone mode.
- Main chat can create a task and show its ongoing run state.
- Owner can create/edit an agent without touching source code.
- Provider settings support multiple independent local/cloud endpoints.
- Owner can inspect agent history and retrieve previous project work.
- Job UI previews schedules in the configured timezone.
- Approval screen displays exact action scope and risk explanation.
- Push notification deep-links to the correct protected detail view.
- Notification inbox remains complete when push is disabled or unsupported.
- Global search returns authorized results across all supported entity types.
- Activity timeline links every important event to its source object.
