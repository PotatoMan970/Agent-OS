#!/usr/bin/env bash
# Install the two Rust tools needed to build the WebAssembly client.
set -euo pipefail

ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
cd "$ROOT"

WASM_BINDGEN_VERSION="${WASM_BINDGEN_VERSION:-0.2.130}"

if ! command -v rustup >/dev/null 2>&1; then
  echo "error: rustup is required. Install Rust from https://rustup.rs first." >&2
  exit 1
fi

if ! rustup target list --installed | grep -qx 'wasm32-unknown-unknown'; then
  echo "==> Adding the wasm32-unknown-unknown target"
  rustup target add wasm32-unknown-unknown
fi

installed_version=""
if command -v wasm-bindgen >/dev/null 2>&1; then
  installed_version="$(wasm-bindgen --version | awk '{print $2}')"
fi

if [ "$installed_version" != "$WASM_BINDGEN_VERSION" ]; then
  echo "==> Installing wasm-bindgen-cli $WASM_BINDGEN_VERSION (this can take a few minutes)"
  cargo install wasm-bindgen-cli --version "$WASM_BINDGEN_VERSION" --locked
fi

echo "Rust web tools are ready."
