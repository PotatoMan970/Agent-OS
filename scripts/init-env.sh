#!/usr/bin/env bash
# Create a local .env once. Never overwrite an existing file.
set -euo pipefail

ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
cd "$ROOT"

if [ -f .env ]; then
  exit 0
fi

if ! command -v openssl >/dev/null 2>&1; then
  echo "error: openssl is required to generate AGENT_OS_MASTER_KEY." >&2
  exit 1
fi

umask 077
key="$(openssl rand -base64 32)"
python3 - "$key" <<'PY'
import sys
from pathlib import Path

key = sys.argv[1]
source = Path(".env.example").read_text(encoding="utf-8")
replaced = []
found = False
for line in source.splitlines():
    if line.startswith("AGENT_OS_MASTER_KEY="):
        replaced.append(f"AGENT_OS_MASTER_KEY={key}")
        found = True
    else:
        replaced.append(line)
if not found:
    replaced.append(f"AGENT_OS_MASTER_KEY={key}")
Path(".env").write_text("\n".join(replaced) + "\n", encoding="utf-8")
PY
chmod 600 .env

echo "Created .env with a local master key. It is ignored by Git."
