# Phase 0 runbook (foundation)

> Phase 0 is the foundation only. For the full operating guide covering all phases
> (owner login, providers, agents, approvals, jobs, memory, tools, runner, push,
> backups and restore), see [phase8.md](phase8.md). The [README](../../README.md)
> lists every implemented phase and its limits.

## Start

```sh
make dev
```

`make dev` installs the WebAssembly target and `wasm-bindgen-cli 0.2.130` if needed. It generates icons and `.env` if missing. It then builds the Leptos client, applies migrations, seeds baseline rows, and starts the server on `AGENT_OS_BIND` (default `127.0.0.1:8787`).

Open `http://127.0.0.1:8787`.

## Stop

Press `Ctrl+C` in the terminal. The server handles SIGINT and SIGTERM, stops accepting requests, and leaves the database file intact.

## Check the server

```sh
curl -i http://127.0.0.1:8787/health/live
curl -i http://127.0.0.1:8787/health/ready
curl -i http://127.0.0.1:8787/api/v1/meta
```

- `/health/live` checks only the process.
- `/health/ready` checks SQLite and the schema version. It returns `503` when storage is closed or unreachable.
- `/api/v1/meta` returns public runtime metadata. It never returns a key or connection string.

## Database operations

Data is stored in `./data/agent-os.db` (WAL mode).

```sh
make migrate   # apply embedded migrations; safe to repeat
make seed      # insert baseline rows; safe to repeat, keeps the instance ID
```

`dev` runs both automatically. `serve` requires both to be complete and fails with a clear message otherwise.

To reset local data:

```sh
# Stop the server first.
rm -rf data
make dev
```

This deletes all local data. There is no production data in Phase 0.

## Rebuild the web client

```sh
make build-web
```

Output goes to `apps/web/dist/`. The script stamps a content ID into `sw.js`. After a rebuild, the browser detects a new worker and shows a refresh banner when one is waiting. Clicking it sends `SKIP_WAITING`; the page reloads after the new worker takes control.

If the page is blank, check the browser console and run `make build-web` again. The server refuses to start when `apps/web/dist/index.html` is missing.

## Environment

| Variable | Default | Notes |
|---|---|---|
| `AGENT_OS_ENV` | `development` | `production` adds HSTS and stricter config checks |
| `AGENT_OS_BIND` | `127.0.0.1:8787` | A non-loopback bind requires `AGENT_OS_ALLOWED_HOSTS` |
| `AGENT_OS_DATA_DIR` | `./data` | Database is `<dir>/agent-os.db` |
| `AGENT_OS_WEB_DIR` | `./apps/web/dist` | Built PWA directory |
| `AGENT_OS_ALLOWED_HOSTS` | localhost names in development | Required in production |
| `AGENT_OS_LOG` | `agent_os_server=info` | JSON logs to stdout with secret redaction |
| `AGENT_OS_MASTER_KEY` | none | Required; 32 random bytes in base64, held outside the database |

`.env` is read if present. Real environment variables take priority. The file is ignored by Git and has mode `600` when created by `make setup`.

## Production notes

This was true for Phase 0 only. The full system has owner login, CSRF protection, and a production setup token; see [phase8.md](phase8.md).

For a later native deployment:

1. Build with `make build-web`.
2. Set `AGENT_OS_ENV=production`, `AGENT_OS_ALLOWED_HOSTS`, `AGENT_OS_MASTER_KEY`, `AGENT_OS_BIND`, and `AGENT_OS_DATA_DIR`.
3. Run `target/release/agent-os-server migrate` once and `seed` once.
4. Run `target/release/agent-os-server serve` under a process supervisor.
5. Put an HTTPS reverse proxy in front of it. Forward the original `Host` header. Do not expose the database file.
6. Back up with the built-in backup endpoint/UI and restore offline with `agent-os-server restore`; see [phase8.md](phase8.md).

## Failure guide

- **`AGENT_OS_MASTER_KEY` invalid**: run `openssl rand -base64 32` and put it in `.env`.
- **`web assets are missing`**: run `make build-web`.
- **`database is not migrated` / `not seeded`**: run `make migrate` and `make seed`, or use `make dev`.
- **Readiness returns 503**: check that the data directory is writable and the disk is not full. Inspect JSON logs by `request_id`.
- **Install button absent**: the browser did not offer an install prompt. Use its own install control. Installation outside localhost requires HTTPS.
- **Offline page shows instead of the shell**: the service worker had no cached shell. Load the app online once, then reload offline.
