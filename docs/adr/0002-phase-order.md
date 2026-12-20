# ADR 0002: Policy before live tools; durable runs from Phase 2

- **Status:** Accepted and implemented (phases 1–8 completed in this order)
- **Date:** 2026-12-18
- **Related:** Specification roadmap, documents 07 and 05.

## Context

The specification roadmap puts browser, filesystem, terminal, and runner work in Phase 3 and the risk and policy engine in Phase 4. It also puts Temporal in Phase 5 while the Phase 2 exit gate requires durable runs.

Both orders conflict with other requirements:

- Security document 05 and the README say every tool call must pass through policy and audit. Live computer access cannot precede that layer.
- Phase 2 runs must survive a restart. A process-local loop cannot meet that gate.

## Decision

1. **Swap the old Phase 3 and Phase 4 work.**
   - Phase 3 is risk scoring, deterministic hard denies, approvals, permissions, and policy tests.
   - Phase 4 is browser, workspace files, isolated shell, native executor, and the local runner.
   - Phase 2 registers no privileged live tools. Tool-calling is proven with low-risk internal actions and fixtures under a default-deny gateway.
2. **Make durable agent runs part of Phase 2.** Phase 5 adds jobs, schedules, triggers, and workflow graphs on top of the same durable execution layer.
3. **Move the "frontend can authenticate" gate to Phase 1.** Phase 0 proves the real server boundary with a typed client, health checks, and live metadata. It adds no development login or fake session to production code.
4. **Phase 0 ships the installable shell only.** Phase 7 adds Web Push, subscription management, notification clicks, and deeper mobile views.

## Engine choice (settled)

A Rust-native durable run engine over SQLite was chosen instead of Temporal (ADR 0003). It covers restart recovery, idempotency, retries, delays, cancellation, approvals, child-task waits, and observable state for a single-owner local deployment. It does not provide Temporal's full SDK, timers, or multi-worker history replication.

## Consequences

- No live tool can run before a deterministic policy path exists.
- Phase 5 is smaller because durable execution already exists.
- The Phase 0 exit gate is narrower and honest: typed access to public runtime metadata, not authentication.
- The phase numbers in the original roadmap no longer describe the same work for Phases 3 and 4. This ADR is the record of that change.
