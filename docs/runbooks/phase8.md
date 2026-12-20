# Operations runbook: phases 1–8

## First start

1. Set `.env` (copy `.env.example` or run `make setup`). Keep `AGENT_OS_MASTER_KEY` safe; without it encrypted provider keys, webhook secrets, push subscriptions, and VAPID keys cannot be decrypted.
2. `make dev` builds the web client, migrates, seeds, registers tools, starts the worker, and serves on `AGENT_OS_BIND`.
3. Open the PWA at `http://127.0.0.1:8787`. Create the owner passphrase (12+ characters). In production, also set `AGENT_OS_SETUP_TOKEN`; setup refuses to run without it.
4. Go to **Models & providers**. For local models, start Ollama or a llama.cpp/OpenAI-compatible server, add a local provider with its base URL, then click **Test & refresh models**. For cloud providers, add the API key (stored encrypted) and refresh. Run a task from **Tasks** to confirm the model answers.

HTTPS is required outside localhost for PWA installation and Web Push. Put a reverse proxy in front of the server, forward the original `Host`, and add the public name to `AGENT_OS_ALLOWED_HOSTS`.

## Daily use

- **Tasks**: describe the outcome. The main orchestrator can delegate to active specialists and create artifacts. The task room stores the owner/agent conversation. Use **Inspect latest run** for the transcript, tool calls, approvals, and usage.
- **Approvals**: high and critical actions wait here. Review the exact summary and risk, then approve or reject. Approvals expire and work once.
- **Agents**: create specialists from templates, pause/activate, clone, or inspect versions. Edits create new versions.
- **Jobs**: create manual, scheduled (cron + IANA timezone), signed webhook, or event-triggered agent/workflow jobs. Copy a webhook secret when shown; it is not shown again. Rotate it if leaked.
- **Memory / Projects / Skills**: manage scoped memories, project instructions and linked agents, and skill validation. Quarantined skills are never loaded by agents.
- **Inbox**: notifications, Web Push subscription for this device, test notification, and suggestion review. **Enable push on this device** asks for browser permission and registers the subscription with VAPID.
- **Activity & audit**: read the timeline and confirm the audit chain says verified. Audit events are retained; activity pruning removes only activity rows older than a configured keep window.

## Local runner

1. Build: `cargo build -p agent-os-local-runner`.
2. In **Settings → Local runners**, click **Create pairing code**. It is valid for 10 minutes and single use.
3. On the runner machine:
   ```sh
   agent-os-local-runner enroll https://agent.example.com --code <code> --name laptop
   agent-os-local-runner run
   ```
   Default config directory: `AGENT_OS_RUNNER_DIR` or `~/.agent-os-runner` (`config.json`, mode `0600`; workspace at `workspace/`). `run` reconnects with backoff; a revoked runner exits and must be paired again.
4. Commands arrive as approved `runner.exec` tool calls. The runner accepts only the server's command allowlist with relative, single-line arguments, runs with a cleared environment inside its workspace, and enforces the timeout.
5. Revoke a runner in Settings to disconnect and block it. Rotate by revoking and pairing again.

Runner commands run directly on that machine as the runner user. Pair only machines you control and review each approval.

## Backups and restore

Create a backup from **Settings → Backups** (or `POST /api/v1/backups`). Verify it from the UI. Download the `.tar.gz`; it contains the SQLite snapshot, artifacts, workspaces, manifest, and checksum.

To restore:

```sh
# 1. Stop the server.
# 2. Run the offline restore. This keeps a pre-restore copy.
./target/release/agent-os-server restore /path/to/backup-YYYYMMDDTHHMMSSZ.tar.gz
# 3. Start the server again with the same AGENT_OS_MASTER_KEY and .env.
./target/release/agent-os-server serve
```

Restore rejects corrupt archives, missing manifests, older schema versions, unsafe entry paths, links, and special files before touching live data. The tool validates the database copy in a temporary probe and moves the current database/artifacts/workspaces into `<data_dir>/pre-restore-<stamp>/`.

Keep `AGENT_OS_MASTER_KEY`, `.env`, and backups in separate safe places. If the master key is lost, provider credentials, webhook secrets, push subscriptions, and VAPID keys cannot be recovered; you must re-enter provider keys, rotate webhook secrets, re-subscribe push, and re-pair runners. Sessions and owner passphrase hashes are in the database, so passphrase login still works after restore.

## Security checklist

- Bind to loopback behind a TLS reverse proxy in production; set `AGENT_OS_ENV=production`, `AGENT_OS_ALLOWED_HOSTS`, `AGENT_OS_MASTER_KEY`, and `AGENT_OS_SETUP_TOKEN` before first setup.
- Keep `.env` mode `600` and out of Git. The server logs redact secrets and never log request bodies.
- Leave `risk.allow_private_network` false unless you truly need local-network fetches. Keep hard-deny rules; do not try to disable them through prompts.
- Enable provider locality/keys only as needed. Ollama/llama.cpp need no key; cloud keys are encrypted.
- Treat browser page text, webhook payloads, and tool outputs as untrusted data. Policy and approvals never trust model arguments that claim approval.
- Configure Web Push only over HTTPS; subscriptions are encrypted at rest.
- Schedule regular backups and restore drills. Activity pruning retains audit events; rotate offline copies.

## Testing

```sh
make check          # fmt, clippy, Rust tests, WASM build, live smoke
make restore FILE=path/to/archive.tar.gz   # offline; stop the server first
CHROME=/path/to/chrome node scripts/browser-check.js  # optional browser pass
```

`make check` needs Linux user namespaces (`unshare -Ur`) for the shell tool test and OpenSSL headers/libs for Web Push. It does not call external networks. Real provider calls, external Web Push delivery, and Chromium browser extraction depend on your environment.

## Failure guide

- **`AGENT_OS_MASTER_KEY` invalid**: generate with `openssl rand -base64 32`; keep it stable after data exists.
- **Provider refresh fails**: check base URL, API key, and network. The error is shown and stored on the provider. For cloud providers, ensure the key is present.
- **Task failed "No model is available"**: add a provider, refresh its catalog, and ensure it is enabled and ready.
- **Approval waiting forever**: check the Approvals page; approve or reject. Expired approvals are cancelled and the run continues with the tool error.
- **Shell tool denied**: on non-Linux or without unprivileged user namespaces, prefer `runner.exec` on a paired machine.
- **Browser tool unavailable**: set `AGENT_OS_CHROMIUM_PATH` and verify the binary exists; headless Chromium is required.
- **Web Push subscribe fails**: use HTTPS or localhost, allow notifications, and make sure the browser supports Push API. Delivery also needs the push service to be reachable.
- **Restore rejected**: verify the checksum and that the server is stopped; the archive must come from a supported schema version and contain `agent-os.db` and `manifest.json`.
- **Runner offline**: check `agent-os-local-runner run` logs, token revocation, server URL, and that the Host header is allowed.
