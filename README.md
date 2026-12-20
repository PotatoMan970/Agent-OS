# Agent OS

Agent OS is a single-owner control plane for a governed workforce of AI agents. One main agent plans and delegates work. Specialist agents keep persistent identities, memory, workspaces, and history. Every computer action passes through a deterministic policy layer with action-bound approvals.

**All phases 0–8 are implemented** in Rust with no Docker. This repository contains the running control plane, the PWA, the local runner, and the tests. Known deviations from the original stack baseline are recorded below and in the ADRs.

## Quick start

Requirements:

- Linux or macOS
- Rust through `rustup` (Rust 1.88 or newer; tested with 1.100.1)
- Python 3 (scripts and icon generation)
- OpenSSL development headers and libraries (`libssl-dev`) for Web Push encryption. If `pkg-config` is missing, `.cargo/config.toml` points `openssl-sys` at `/usr/include` and `/usr/lib/x86_64-linux-gnu`; override `OPENSSL_INCLUDE_DIR` and `OPENSSL_LIB_DIR` for another prefix.
- `curl` and `openssl` for setup and smoke checks
- Optional for live tools: stable Google Chrome (preferred) or another Chromium-family browser for the browser tools (Xvfb is optional and gives the browser a visible window on a virtual display, which helps with sign-in pages; without it the browser runs headless) (`browser.open`, `browser.click`, `browser.type`, `browser.press`, `browser.scroll`, `browser.screenshot`, `browser.video`, `browser.close`; `AGENT_OS_CHROMIUM_PATH` overrides discovery; the Playwright Chrome for Testing build is the fallback), ffmpeg for `browser.video` (`AGENT_OS_FFMPEG_PATH` overrides discovery), and `unshare` (util-linux) for the shell sandbox. Browser tools download uBlock Origin Lite into `data/extensions/` on first use (`AGENT_OS_UBLOCK_EXTENSION` overrides it); classic uBlock Origin is Manifest V2 and no longer runs in current Chromium. `browser.use` (the main browser tool) runs browser-use on the same live Chrome page; install it with `uv venv data/browser-use-venv && uv pip install --python data/browser-use-venv/bin/python browser-use`.

Docker, PostgreSQL, Redis, and Node are not required.

```sh
make dev
```

The first run adds the `wasm32` target and `wasm-bindgen-cli 0.2.130` if missing, generates icons and a local `.env`, builds the web client into `apps/web/dist/`, applies SQLite migrations, registers the built-in tools, starts the durable worker, and serves on `http://127.0.0.1:8787`.

Open `http://127.0.0.1:8787` and create the owner passphrase (12+ characters). In production, set `AGENT_OS_SETUP_TOKEN` before first-run setup; the setup form then asks for that token.

## What works

| Phase | Delivered |
|---|---|
| 0 Foundation | Axum control plane, shared Rust contracts, SQLite + SQLx migrations/seed, Leptos/WASM PWA shell, health/readiness, Host allowlist, CSP and security headers, request IDs, service worker shell cache |
| 1 Owner and providers | First-run owner setup, Argon2id passphrase login, hashed server sessions, HttpOnly/SameSite cookies, CSRF gate, logout, encrypted provider credentials (AES-256-GCM keyed from `AGENT_OS_MASTER_KEY`), five built-in providers, model catalog discovery and manual model entry, connection tests and usage records |
| 2 Agents and runs | Main orchestrator and seven specialist templates, versioned agent configuration, owner task creation, durable queued/running/waiting/completed/failed/cancelled runs in SQLite, restart recovery, bounded retries, budget and step limits, delegated child tasks with parent wake-up, task rooms, run inspector |
| 3 Risk, policy, permissions | Eight-axis deterministic risk scoring, configurable bands and weights, hard-deny rules that model arguments cannot override, permission intersection for delegation and self-expansion, action-hash-bound single-use expiring approvals, tool enable/disable, policy audit records |
| 4 Computer and runner | Workspace file tools with path/size guards, bounded HTTP fetch with DNS pinning and private-network blocks, headless Chromium page extraction and screenshots with fresh profiles and blocked non-proxied subresources, allowlisted argv shell inside `/usr/bin/unshare -Urn` with cleared environment and timeouts, and the Rust local runner (`agent-os-local-runner`) that pairs with a one-time code and connects outbound over WebSocket |
| 5 Jobs, workflows, events | Durable manual/schedule/webhook/event jobs, five-field cron with IANA timezones and DST handling, signed webhook HMAC verification and dedupe, event ingest with subscriptions, agent jobs and DAG workflow jobs with dependencies, conditions, delays, bounded retries and checkpoints |
| 6 Memory, projects, skills | Scoped memories with confidence, sensitivity, verification and FTS5 search, scoped context packs with sources, projects with instructions/objectives/milestones/repository refs and linked agents, versioned skills that stay quarantined until owner validation or revocation |
| 7 Observability, push, search | Activity timeline, tamper-evident hash-chained audit log verified on read, global owner search, execution inspector, notification inbox with read state, Web Push (VAPID keys encrypted at rest, subscriptions encrypted, payloads sent through `web-push`/AES128GCM), Proactive read-only suggestion scan |
| 8 Self-expansion and hardening | Agents can propose specialist agents, updated instructions, skills, jobs and artifacts only through policy-scored gateway tools; agent-created skills stay quarantined; main agent cannot rewrite itself; suggestion review; encrypted consistent backup archives with checksums, offline validated restore that keeps a pre-restore copy; per-owner settings |

### Capability expansion (current)

- **Specialist catalog:** 60+ built-in templates in `agents.rs` cover research,
  engineering, business operations, personal productivity, creative and social
  work, and Agent OS maintenance. Agents are still created on demand; there are
  no always-running agents.
- **Model routing and fallback:** automatic model policy honors allowed
  providers, locality, preferred model names, and catalog order. If a provider
  connection, HTTP, or response fails, the worker tries the next eligible model
  in the same step. Requests stay serialized per provider and run in parallel
  across different providers. Fixed model policies stay fixed.
- **Web research:** `web.search` returns public search results with titles,
  URLs, and snippets marked as untrusted. `http.fetch` reads text pages and the
  browser handles JavaScript pages. Results need owner-side checking because
  search engines can rate-limit or change markup.
- **Capability gaps:** `capability.gaps` reports failed-run causes, missing
  provider credentials or models, disabled tools, quarantined skills, and MCP
  errors. The proactive scan also raises suggestions for repeated failed runs.
- **Context compression:** Agent OS uses the
  [billion-context](https://github.com/ranxianglei/billion-context) proxy when
  the `bili` command is installed (`npm install -g billion-context --prefix=~/.local`).
  The server starts it on a loopback port and sends model calls through
  `/bili/`. The proxy adds its own context tools and compression, so built-in
  compaction is off while it runs. If the proxy is missing or fails to start,
  built-in compaction stays active. Set `AGENT_OS_CONTEXT_COMPRESSION=off` to
  turn it off. `AGENT_OS_CONTEXT_LIMIT` sets the context window; the default is
  the largest known model window, or 100000 tokens when none is known. Proxy
  config, logs, and sessions stay under `data/billion-context/`.
- **Integration status:** see [docs/CAPABILITY_MATRIX.md](docs/CAPABILITY_MATRIX.md)
  for platform support, evaluated tools, costs, and manual setup steps. External
  accounts are never claimed as connected without owner authorization.

## Commands

| Command | Purpose |
|---|---|
| `make setup` | Install web build tools, generate icons and `.env` |
| `make dev` | Build web client, migrate, seed, and serve |
| `make serve` | Serve with an already prepared database |
| `make migrate` / `make seed` | Apply migrations / insert idempotent baseline rows |
| `make build-web` | Build the Leptos/WASM client and stage the PWA |
| `make check` | Format, clippy for contracts/server/runner/web, Rust tests, WASM build, live smoke check |
| `make smoke` | Start the real server and probe health, auth, CSRF, memory search and audit chain |
| `make build` | Build PWA, server, and local runner binaries |
| `make restore FILE=...` | Stop the server first; run offline restore of a backup archive |
| `make fmt` / `make clean` | Format Rust / remove build output, database and runner data |

## Local runner

```sh
# On the server PWA: Settings -> Local runners -> Create pairing code.
cargo build -p agent-os-local-runner
./target/debug/agent-os-local-runner enroll http://127.0.0.1:8787 --code <code> --name my-laptop
./target/debug/agent-os-local-runner run
```

The runner stores its config in `AGENT_OS_RUNNER_DIR` or `~/.agent-os-runner` (mode `0600`), connects outbound to `/api/v1/runner/ws` with its bearer token, advertises `runner.exec`, and executes only allowlisted argv commands in its workspace with a cleared environment and timeout. Command tools (including `runner.exec`) always require owner approval. Revoke a runner in the PWA to disconnect it.

## Backup and restore

- `POST /api/v1/backups` (Settings button) creates a consistent SQLite snapshot with `VACUUM INTO`, copies artifacts and workspaces, writes a manifest and SHA-256 checksum, and stores a `.tar.gz` in `<data_dir>/backups/`.
- `POST /api/v1/backups/verify` checks archive structure, checksum, database and schema.
- Offline restore: stop the server and run `agent-os-server restore /path/to/backup.tar.gz`. The command validates the archive before touching live data, rejects unsafe paths and links, keeps `pre-restore-<stamp>/`, and swaps in the database, artifacts, and workspaces.
- **Secrets are not in backups.** Keep `AGENT_OS_MASTER_KEY` and `.env` separately. Provider credentials decrypt only with the same master key. Session cookies, in-flight jobs, and runner registrations are database rows, but runner tokens/keys should be re-paired if the master key changes.

## HTTP API summary

Public: `GET /health/live`, `GET /health/ready`, `GET /api/v1/meta`, `GET /api/v1/auth/status`, `POST /api/v1/auth/setup`, `POST /api/v1/auth/login`, `POST /api/v1/hooks/{job_id}` (HMAC), `POST /api/v1/runners/enroll`, `GET /api/v1/runner/ws` (bearer).

Protected owner routes (session cookie + `x-csrf-token` for non-GET): `/api/v1/auth/logout`, `/dashboard`, `/system`, `/agents` (+ templates, status, clone, versions, restore), `/providers` (+ refresh, models), `/tasks` (+ cancel, retry, room), `/runs/{id}`, `/approvals` (+ approve, reject), `/jobs` (+ run, rotate-secret, runs), `/job-runs`, `/events`, `/memory` (+ search, verify), `/projects` (+ agents), `/skills` (+ versions, validate, revoke), `/artifacts` (+ download), `/tools`, `/notifications` (+ read, read-all, test), `/push` (+ key, subscribe, unsubscribe, subscriptions), `/runners` (+ pairing, revoke), `/settings`, `/audit`, `/activity`, `/search`, `/suggestions` (+ scan), `/backups` (+ verify, download).

Every API response gets a request ID, `Cache-Control: no-store`, and strict security headers. Errors use one JSON envelope with a request ID. An inbound `x-request-id` is accepted only when short and safe.

## Configuration

Copy `.env.example` to `.env`, or let `make setup` create it. Never commit `.env`.

| Variable | Default | Notes |
|---|---|---|
| `AGENT_OS_ENV` | `development` | `development` or `production` |
| `AGENT_OS_BIND` | `127.0.0.1:8787` | Non-loopback binds need explicit allowed hosts |
| `AGENT_OS_DATA_DIR` | `./data` | Database, artifacts, workspaces, backups |
| `AGENT_OS_WEB_DIR` | `./apps/web/dist` | Built PWA directory |
| `AGENT_OS_ALLOWED_HOSTS` | localhost names in development | Comma-separated; required in production |
| `AGENT_OS_LOG` | `agent_os_server=info` | JSON logs with secret redaction |
| `AGENT_OS_MASTER_KEY` | none | Required; 32 random bytes in base64, held outside the database |
| `AGENT_OS_SETUP_TOKEN` | none | Production first-run setup token |
| `AGENT_OS_CHROMIUM_PATH` | auto-detect | Chrome/Chromium binary for the browser tools |
| `AGENT_OS_BROWSER_HEADLESS` | off | Set to `1` to force headless browser mode instead of an Xvfb window |
| `AGENT_OS_FFMPEG_PATH` | auto-detect | ffmpeg binary for `browser.video` recording |
| `AGENT_OS_UBLOCK_EXTENSION` | auto-download | unpacked Manifest V3 extension folder for the browser tools |

## Architecture and deviations

- **Rust-first:** Axum/Tokio server, shared contracts crate, Leptos/WASM PWA, Rust local runner. JavaScript is limited to the service worker and the module loader because the browser requires them for a PWA.
- **SQLite replaces PostgreSQL + pgvector locally.** This is a real deviation for the no-Docker, single-owner mode: one writer at a time, no row-level security, and no vector index. Memory uses SQLite FTS5 full-text search; semantic embeddings are not implemented. A cloud multi-worker deployment needs a PostgreSQL/pgvector adapter, which is not built.
- **Rust-native SQLite durable engine replaces Temporal.** Runs, jobs, and workflow graphs survive restarts, retry, wait on approvals/children/timers, and reconcile. The engine implements the required subset (agent steps, DAG dependencies, conditions, delays, bounded retries, checkpoints) but not Temporal's full SDK, timers, or multi-worker history replication.
- **Passphrase login replaces passkeys.** The owner authenticates with Argon2id and a server session. WebAuthn/passkeys and recovery codes are not implemented.
- **Tool isolation limits.** Shell execution runs allowlisted argv under unprivileged user+network namespaces (`unshare -Urn`) with a cleared environment, workspace cwd, and timeout; no host-filesystem mount namespace is added, so a process can still read world-readable host files. The browser tools give each agent its own persistent Chromium profile under `<data_dir>/browser-profiles/<agent_id>` so cookies and signed-in sessions survive between runs, and every browser loads uBlock Origin Lite. Profiles hold live session cookies on disk, so protect the data folder. Browsers open one validated host at a time and lock the resolver to that host and its subdomains, plus public CAPTCHA provider hosts (such as reCAPTCHA, hCaptcha, and Cloudflare Turnstile) so a human can see and solve a CAPTCHA (`MAP * ~NOTFOUND, EXCLUDE <host>, EXCLUDE *.<host>, EXCLUDE <captcha hosts>`), but JavaScript fetch/XHR can load subresources that bypass the browser's proxy. A new `browser.open` on a different host closes the old session and starts a new one. An open browser page stays alive for 24 hours so a waiting CAPTCHA can be solved by the owner. Local runner commands run directly on that paired machine's workspace without the namespace wrapper; pair only machines you trust and review commands. Browser screenshots/fetch/video require a configured Chromium; video also needs ffmpeg.
- **Web Push delivery limits.** VAPID signing, payload encryption, subscription storage, and send logic are implemented with `web-push` and the server's HTTP client. Real browser push delivery needs HTTPS (or localhost) and a reachable push service; it could not be tested against an external push service in this offline environment.
- **Agent "self-expansion" is owner-gated.** Agents can propose tools/skills/agents through the gateway, but policy permission intersection and approval prevent privilege escalation, agent-created skills stay quarantined until owner validation, and the main agent cannot rewrite itself.
- **Schema/auth tests have no dev bypass.** `make check` requires `unshare` and Linux user namespaces for the shell tool test.

See [ADR 0001](docs/adr/0001-rust-native-stack.md), [ADR 0002](docs/adr/0002-phase-order.md), and [ADR 0003](docs/adr/0003-phase-1-8-implementation.md).

## Verification

`make check` runs `cargo fmt --check`, clippy with `-D warnings` for contracts/server/runner and web (wasm32), all Rust unit/integration tests, the real WASM build, and the live smoke script. Feature tests use a real router, real SQLite worker, and a local mock OpenAI-compatible provider. They cover owner setup/login/logout, CSRF rejection, memory FTS, provider discovery, a full task run, shell tool approval and single-use rejection, webhook HMAC and job run, backup verify, WebSocket runner approval/dispatch/result, and offline backup restore including corrupt-archive rejection. The runner binary was also paired to a real server and observed online. A browser pass (`scripts/browser-check.js`) covers setup, dashboard, all module views, memory save, offline shell reload, and mobile drawer navigation when Chromium/Playwright are available; it is not part of `make check`.

## Repository map

```text
apps/web/                 Leptos WASM client, CSS, manifest, service worker, icons
crates/contracts/         Shared Rust API types
crates/server/
  migrations/             Embedded SQL migrations (0001 foundation, 0002 domain schema)
  src/                    Config, DB, auth, providers, LLM adapters, agents, policy, tools,
                          computer/browser runners, tasks, jobs, memory, skills, projects,
                          artifacts, notifications, push, backups, ops, worker, routes
  tests/                  HTTP boundary and end-to-end feature tests
services/local-runner/    Rust local runner binary
docs/adr/                 Architecture decisions
docs/runbooks/            Operations, recovery, setup notes
docs/spec/                Source-of-truth specification markdown
scripts/                  Native build, env, check, smoke, icon, and browser scripts
```
