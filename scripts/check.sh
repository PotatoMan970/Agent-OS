#!/usr/bin/env bash
# Full local quality gate for Agent OS phases 0-8. Every step must pass.
set -euo pipefail

ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
cd "$ROOT"

step() {
  echo
  echo "==> $1"
}

step "Formatting check"
cargo fmt --all -- --check

step "Rust lint for contracts, server, and local runner (warnings are errors)"
cargo clippy -p agent-os-contracts -p agent-os-server -p agent-os-local-runner --all-targets -- -D warnings

step "Rust tests (contracts, server, SQLite migrations, HTTP boundary, features)"
cargo test -p agent-os-contracts -p agent-os-server

step "Web lint for wasm32 (warnings are errors)"
cargo clippy -p agent-os-web --target wasm32-unknown-unknown -- -D warnings

step "Web build and PWA staging"
./scripts/build-web.sh

step "Real-server smoke check"
./scripts/smoke.sh

echo
echo "All Agent OS phase checks passed."
