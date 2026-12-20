# ADR 0001: Rust-first native stack, no Docker, embedded store for local mode

- **Status:** Accepted and implemented (see ADR 0003 for the final engine, auth, and storage decisions)
- **Date:** 2026-12-18
- **Owner direction:** Do not use Docker. Write as much as possible in Rust.
- **Supersedes for local deployment:** The Compose, FastAPI, TanStack Start, and PostgreSQL baselines in the specification pack.

## Context

The specification pack recommends a FastAPI control plane, a TanStack Start frontend, PostgreSQL with pgvector, Temporal, and Docker Compose. The owner then set two constraints:

1. No Docker.
2. Use Rust wherever practical.

This workspace has Rust 1.100.1 and Node 20, but no Docker, PostgreSQL, or Redis. A design that still requires those services would not run here and would not meet the owner's direction.

The confirmed product decisions in the specification still apply: single owner, one main agent, specialist agents, hybrid execution, durable work, risk-based autonomy under deterministic policy, scoped memory, PWA with Web Push only, and secure recovery.

## Decision

### Rust workspace

- **Control plane:** Rust with Axum and Tokio.
- **API contracts:** One Rust crate, `agent-os-contracts`, used by both server and web client. A wire shape cannot drift without a build failure.
- **Web client:** Leptos compiled to WebAssembly. Browser control, API calls, page state, service worker registration, update handling, and install prompt are Rust.
- **Storage API:** SQLx with embedded SQLite. Migrations are embedded in the binary. The database is a local file with WAL enabled and foreign keys on.
- **Rust services:** The local runner is implemented as a Rust binary (`services/local-runner`). A cloud executor is not built.
- **JavaScript boundary:** The service worker (`sw.js`) and the small module loader (`boot.js`) stay JavaScript because the browser requires a JavaScript service worker. CSS, HTML, manifest, and offline page are static assets.

### Native development, no Docker

- One local server process serves the API, health checks, and the built PWA from the same origin.
- `Makefile` and `scripts/*.sh` replace Compose.
- No container runtime is required for development or at runtime.
- Tool isolation: shell execution runs allowlisted argv under unprivileged user+network namespaces (`unshare -Urn`) with a cleared environment and timeout. The browser uses temporary profiles and a host resolver lock. The local runner executes directly on its paired machine's workspace by design. Limits are recorded in ADR 0003 and the README.

### SQLite instead of PostgreSQL and pgvector in Phase 0

This is a deliberate deviation from the specification baseline. Phase 0 needs durable storage, migrations, and a seed path. A single-owner local system gets those without a database service from SQLite.

The cost is real:

- SQLite has one writer at a time. It suits a single-owner local control plane, not a multi-worker cloud database.
- pgvector is not available. Phase 6 must either add semantic retrieval through another store or use the PostgreSQL adapter in the cloud deployment.
- PostgreSQL-specific types, concurrent writers, row-level controls, and point-in-time recovery are not tested by Phase 0.

Mitigations:

- All SQL lives in `crates/server/src/db.rs`; handlers use typed functions, not queries.
- HTTP tests exercise the same router that production uses.
- PostgreSQL remains the intended store for the cloud control plane. A later ADR will define the adapter boundary and dual-store migration before any multi-worker deployment.

### Durable workflow engine

A Rust-native SQLite durable engine is implemented instead of Temporal. Runs, jobs, and workflow graphs survive restarts, retries, approvals, child tasks, delays, and checkpoints. The engine is a single-process worker over SQLite; Temporal's full SDK, timers, and multi-worker history replication are not implemented (see ADR 0003).

## Consequences

### Positive

- The full local stack starts without containers or external services.
- Server, shared contracts, and browser logic are Rust.
- One binary and one database file make backup and recovery easy to test early.
- Compile-time contract checks replace generated TypeScript types.

### Negative and follow-up

- The product departs from the specification's local deployment baseline. The owner must approve the PostgreSQL migration plan before a cloud deployment.
- WebAssembly adds a build tool (`wasm-bindgen-cli`) and a larger initial download than a small hand-written page. The service worker caches the shell after first load.
- Backup and restore are implemented in Phase 8: consistent SQLite snapshots, checksums, verified archives, offline validated restore with a pre-restore copy. Backups are not encrypted and exclude secrets on purpose; keep `AGENT_OS_MASTER_KEY` separate.
- Tool isolation has documented limits: no mount namespace for shell, browser subresources can bypass the resolver lock, and the local runner is a trust boundary on its paired machine.
- Temporal is not used. The SQLite worker is single-writer and single-process per database.
