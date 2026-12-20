# Agent OS Specification Pack

**Document set:** Product and Engineering Specification  
**Status:** Baseline specification for implementation planning  
**Audience:** Product owner, architect, coding agents, and future maintainers

## Purpose

This pack defines a single-user, hybrid, extensible AI operating system built around one main agent and an expandable workforce of specialized agents. It is intended to be detailed enough to guide implementation without leaving major product behavior to a coding agent's imagination.

The documents are complementary:

| Document | Primary purpose |
|---|---|
| 01 — Master PRD | Product vision, scope, requirements, user journeys, and success criteria |
| 02 — System Architecture | Runtime topology, services, storage, APIs, deployment, and reliability |
| 03 — Agent Runtime and Memory | Agent identity, execution lifecycle, delegation, history, project context, and skills |
| 04 — Jobs, Workflows, and Events | Schedules, triggers, durable execution, retries, and workflow orchestration |
| 05 — Security, Risk, and Permissions | Risk scoring, authorization, sandboxing, secrets, approvals, and recovery |
| 06 — UI and PWA Specification | Navigation, desktop/mobile behavior, screens, and web push |
| 07 — Implementation Roadmap and Acceptance | Build phases, test gates, and handoff instructions for coding agents |

## Product decisions register

The following are confirmed product decisions and should not be silently changed during implementation.

| ID | Decision | Status |
|---|---|---|
| DEC-001 | The product is a personal AI operating system controlled by one primary/main agent. | Confirmed |
| DEC-002 | Specialized agents can be created without a fixed product-defined limit; practical resource limits remain configurable. | Confirmed |
| DEC-003 | The system uses hybrid infrastructure: cloud control plane and local execution runner(s). | Confirmed |
| DEC-004 | Settings supports many model/API provider connections. Each provider/model can be classified and selected for local or cloud use. | Confirmed |
| DEC-005 | The main agent selects autonomy based on a risk assessment for each action, subject to deterministic policy enforcement. | Confirmed |
| DEC-006 | Agents retain identity, experience, task history, and access to relevant prior projects. | Confirmed |
| DEC-007 | Each agent has a persistent logical workspace; task execution can use disposable isolated containers. | Confirmed by product direction; implementation recommendation |
| DEC-008 | The application is single-user. No multi-tenant or team-account features are required. | Confirmed |
| DEC-009 | The application is an installable responsive PWA for desktop and phone. | Confirmed |
| DEC-010 | Web Push from the dashboard/PWA is the only outbound notification channel. No email, Discord, Signal, SMS, or other notification delivery channels. | Confirmed |
| DEC-011 | The following are included: agent capability profiles, handoff/resume, reliability scoring, global search, system-wide activity timeline, and agent communication rooms. | Confirmed |
| DEC-012 | The main agent can create agents, skills, tools, jobs, and workflows, but cannot bypass security policies or grant itself unrestricted access. | Confirmed |
| DEC-013 | Containerized deployment with backups, restore procedures, and disaster recovery is required. | Confirmed direction |

## Architecture recommendations selected for the baseline

These are implementation recommendations made to make the specification actionable. They can be revisited before implementation, but should not be changed casually mid-build.

| Area | Baseline recommendation | Rationale |
|---|---|---|
| Frontend | TanStack Start, React, TypeScript, responsive component system | Strong typed application foundation and route organization |
| Backend | Python + FastAPI modular monolith | Python ecosystem is suitable for agent/tool execution; modular boundaries avoid premature microservices |
| Primary database | PostgreSQL | Transactional source of truth for users, agents, tasks, policies, runs, and configuration |
| Vector retrieval | pgvector | Keeps semantic retrieval near relational data for initial deployment |
| Durable orchestration | Temporal | Supports long-running, restart-safe workflows and schedules |
| Cache/ephemeral coordination | Redis | Caching, rate limits, and transient coordination; not the source of truth |
| Browser automation | Playwright | Browser contexts, screenshots, downloads, and deterministic automation |
| Isolation | Docker containers with resource limits | Isolated task execution and reproducible environments |
| Tool interoperability | MCP-compatible tool gateway plus native adapters | Extensible integrations without coupling every agent to each provider |
| Object/artifact storage | S3-compatible storage; local MinIO for development | Supports generated files and artifact versioning |
| Realtime updates | WebSockets or Server-Sent Events | Live task, agent, and activity updates |
| Push | Web Push API + VAPID | Dashboard/PWA-only push notifications |
| Deployment | Docker Compose initially | Simple single-owner operations; can split services later |

## Operating assumptions

1. The cloud control plane is reachable over HTTPS and is the durable coordinator for jobs, metadata, memory, and notifications.
2. Local execution is provided by a local runner installed on an authorized computer. The runner initiates an outbound authenticated connection; the design does not require exposing an inbound port on the local machine.
3. Cloud-only tasks may continue when the local runner is offline. Tasks requiring local-only models, files, or desktop access remain queued or are reassigned only when policy permits.
4. The first release is for one owner. Authentication, authorization, audit logs, and encrypted secrets are still required.
5. The system can use many providers, but no provider is mandatory beyond at least one configured model endpoint.
6. Browser-based web push varies by browser and operating system. The in-app notification inbox remains the durable source of notifications when push is unavailable or permission is denied.
7. The initial release focuses on browser, filesystem, terminal, model, MCP/API, and container capabilities. Full interactive desktop control can be delivered as a later execution adapter.

## Terminology

- **Main agent:** The privileged orchestrator-facing assistant that plans, delegates, supervises, and manages the ecosystem. It is still subject to the policy engine.
- **Specialized agent:** A reusable agent identity with instructions, capabilities, model preferences, memory, workspace, permissions, and history.
- **Agent run:** One concrete execution of an agent against a task.
- **Task:** A unit of work tracked independently of a chat message.
- **Job:** A reusable instruction/configuration that can be triggered manually, on a schedule, by an event, or as part of a workflow.
- **Workflow:** A durable multi-step process that may use several agents and conditional branches.
- **Local runner:** An authenticated process on an owner-controlled machine that exposes approved local capabilities to the control plane.
- **Capability profile:** Machine-readable description of what an agent can do, what it needs, and what constraints apply.
- **Artifact:** A file or structured output produced by a run.
- **Memory:** Curated, retrievable information intended to improve future work; distinct from raw execution logs.
- **Risk score:** A bounded numerical assessment used to select an autonomy path. It never overrides hard-deny policies.

## How to use this pack

Use the PRD as the product-level source of truth. Use the architecture and subsystem specifications to implement internals. If documents appear to conflict, honor the confirmed decisions in this register, then the Master PRD, then the subsystem-specific detail. Record any approved change in this register and update affected documents.
