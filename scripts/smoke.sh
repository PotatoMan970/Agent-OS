#!/usr/bin/env bash
# Start the real server on a temporary loopback port and probe the live
# boundary, owner setup, CSRF gate, and a real memory round trip. No mocks.
set -euo pipefail

ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
cd "$ROOT"

if [ ! -f apps/web/dist/index.html ]; then
  echo "error: web build is missing. Run 'make build-web' first." >&2
  exit 1
fi

TMP_DATA="$(mktemp -d)"
PORT="$(
  python3 - <<'PY'
import socket
sock = socket.socket()
sock.bind(("127.0.0.1", 0))
print(sock.getsockname()[1])
sock.close()
PY
)"
LOG="$TMP_DATA/server.log"
SERVER_PID=""
COOKIE_JAR="$TMP_DATA/cookies.txt"

cleanup() {
  if [ -n "$SERVER_PID" ] && kill -0 "$SERVER_PID" 2>/dev/null; then
    kill -TERM "$SERVER_PID" 2>/dev/null || true
    wait "$SERVER_PID" 2>/dev/null || true
  fi
  rm -rf "$TMP_DATA"
}
trap cleanup EXIT

export AGENT_OS_ENV=development
export AGENT_OS_BIND="127.0.0.1:${PORT}"
export AGENT_OS_DATA_DIR="$TMP_DATA/data"
export AGENT_OS_WEB_DIR="$ROOT/apps/web/dist"
export AGENT_OS_LOG="agent_os_server=info"
export AGENT_OS_MASTER_KEY="$(python3 -c 'import base64; print(base64.b64encode(b"0123456789abcdef0123456789abcdef").decode())')"

echo "==> Building the server binary"
cargo build -p agent-os-server >/dev/null

BIN="target/debug/agent-os-server"
"$BIN" dev >"$LOG" 2>&1 &
SERVER_PID=$!

for _ in $(seq 1 80); do
  if curl -fsS "http://127.0.0.1:${PORT}/health/live" >/dev/null 2>&1; then
    break
  fi
  if ! kill -0 "$SERVER_PID" 2>/dev/null; then
    echo "error: server exited during startup" >&2
    cat "$LOG" >&2
    exit 1
  fi
  sleep 0.25
done

base="http://127.0.0.1:${PORT}"
check() {
  local name="$1"
  shift
  if "$@" >/dev/null; then
    echo "ok   $name"
  else
    echo "FAIL $name" >&2
    exit 1
  fi
}

check "GET /health/live" curl -fsS "$base/health/live"
check "GET /health/ready" curl -fsS "$base/health/ready"
check "GET /api/v1/meta" curl -fsS "$base/api/v1/meta"
check "GET / (PWA shell)" curl -fsS "$base/"
check "GET /sw.js" curl -fsS "$base/sw.js"
check "GET /manifest.webmanifest" curl -fsS "$base/manifest.webmanifest"
check "GET /offline.html" curl -fsS "$base/offline.html"
check "GET /agent_os_web_bg.wasm" curl -fsS "$base/agent_os_web_bg.wasm"
check "GET /api/v1/unknown returns 404" bash -c "[ \"\$(curl -s -o /dev/null -w '%{http_code}' '$base/api/v1/unknown')\" = 404 ]"
check "Host allowlist rejects evil.example" bash -c "[ \"\$(curl -s -o /dev/null -w '%{http_code}' -H 'Host: evil.example' '$base/api/v1/meta')\" = 400 ]"
check "Private API is closed before login" bash -c "[ \"\$(curl -s -o /dev/null -w '%{http_code}' '$base/api/v1/dashboard')\" = 401 ]"

echo "==> Owner setup and CSRF"
curl -fsS -c "$COOKIE_JAR" -H 'content-type: application/json' \
  -d '{"password":"correct horse battery staple"}' \
  "$base/api/v1/auth/setup" > "$TMP_DATA/setup.json"
CSRF="$(python3 -c 'import json,sys; print(json.load(open(sys.argv[1]))["csrf_token"])' "$TMP_DATA/setup.json")"

check "GET /api/v1/dashboard with session" curl -fsS -b "$COOKIE_JAR" "$base/api/v1/dashboard"
check "POST without CSRF is rejected" bash -c "[ \"\$(curl -s -o /dev/null -w '%{http_code}' -b '$COOKIE_JAR' -H 'content-type: application/json' -d '{\"title\":\"x\",\"content\":\"y\",\"scope_type\":\"shared\"}' '$base/api/v1/memory')\" = 403 ]"
check "POST /api/v1/memory with CSRF" bash -c "curl -fsS -b '$COOKIE_JAR' -H 'content-type: application/json' -H 'x-csrf-token: $CSRF' -d '{\"title\":\"Smoke note\",\"content\":\"pineapple smoke memory\",\"scope_type\":\"shared\"}' '$base/api/v1/memory' >/dev/null"
check "GET /api/v1/memory/search finds it" bash -c "curl -fsS -b '$COOKIE_JAR' '$base/api/v1/memory/search?q=pineapple' | grep -q 'Smoke note'"
check "GET /api/v1/dashboard shows verified audit chain" bash -c "curl -fsS -b '$COOKIE_JAR' '$base/api/v1/dashboard' | grep -q '\"chain_ok\":true'"

echo
echo "Health:"
curl -fsS "$base/health/ready"
echo
echo "Metadata:"
curl -fsS "$base/api/v1/meta"
echo
echo "Smoke checks passed on port ${PORT}."
