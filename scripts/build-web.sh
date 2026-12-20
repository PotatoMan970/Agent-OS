#!/usr/bin/env bash
# Build the Leptos client to WebAssembly and stage the complete PWA shell.
set -euo pipefail

ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
cd "$ROOT"

if ! rustup target list --installed 2>/dev/null | grep -qx 'wasm32-unknown-unknown'; then
  echo "error: wasm32 target is missing. Run 'make setup' first." >&2
  exit 1
fi

if ! command -v wasm-bindgen >/dev/null 2>&1; then
  echo "error: wasm-bindgen is missing. Run 'make setup' first." >&2
  exit 1
fi

PROFILE="${AGENT_OS_WEB_PROFILE:-release}"
if [ "$PROFILE" = "debug" ]; then
  cargo_flags=()
  target_profile="debug"
else
  cargo_flags=(--release)
  target_profile="release"
fi

DIST="apps/web/dist"
WASM_IN="target/wasm32-unknown-unknown/${target_profile}/agent_os_web.wasm"

echo "==> Building the Rust web client ($target_profile)"
cargo build -p agent-os-web --target wasm32-unknown-unknown "${cargo_flags[@]}"

echo "==> Binding WebAssembly"
rm -rf "$DIST"
mkdir -p "$DIST/icons"
# Remove the symbol name and producer sections in the binding step instead of
# stripping the Rust artifact. This keeps wasm-bindgen feature detection intact
# and cuts the delivered module from about 2.6 MB to about 390 KB.
wasm-bindgen --target web --no-typescript --remove-name-section --remove-producers-section \
  --out-dir "$DIST" --out-name agent_os_web "$WASM_IN"

echo "==> Staging PWA assets"
cp apps/web/index.html "$DIST/index.html"
cp apps/web/public/boot.js "$DIST/boot.js"
cp apps/web/public/offline.html "$DIST/offline.html"
cp apps/web/public/styles.css "$DIST/styles.css"
cp apps/web/public/manifest.webmanifest "$DIST/manifest.webmanifest"
cp apps/web/public/icons/icon.svg "$DIST/icons/icon.svg"

for icon in icon-192.png icon-512.png apple-touch-icon.png; do
  if [ ! -f "apps/web/public/icons/$icon" ]; then
    echo "error: missing apps/web/public/icons/$icon. Run 'python3 scripts/gen_icons.py'." >&2
    exit 1
  fi
  cp "apps/web/public/icons/$icon" "$DIST/icons/$icon"
done

# Stamp a content ID into the service worker. A new build therefore installs a
# new worker and a new cache; unchanged builds keep the same ID.
BUILD_ID="$(
  python3 - "$DIST" <<'PY'
import hashlib
import sys
from pathlib import Path

dist = Path(sys.argv[1])
digest = hashlib.sha256()
for path in sorted(p for p in dist.rglob("*") if p.is_file()):
    digest.update(path.relative_to(dist).as_posix().encode())
    digest.update(b"\0")
    digest.update(path.read_bytes())
print(digest.hexdigest()[:16])
PY
)"
python3 - "$DIST/sw.js" "$BUILD_ID" <<'PY'
import sys
from pathlib import Path

source = Path("apps/web/public/sw.js").read_text(encoding="utf-8")
target = Path(sys.argv[1])
target.write_text(source.replace("__BUILD_ID__", sys.argv[2]), encoding="utf-8")
PY

printf '%s\n' "$BUILD_ID" > "$DIST/.build-id"

echo "Web build ready: $DIST"
echo "  build id: $BUILD_ID"
ls -lh "$DIST/agent_os_web_bg.wasm" "$DIST/sw.js"
