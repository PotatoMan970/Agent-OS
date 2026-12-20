SHELL := /usr/bin/env bash
.DEFAULT_GOAL := help

.PHONY: help setup build-web build dev serve migrate seed check smoke fmt clean runner restore

help:
	@echo "Agent OS (Rust, no Docker)"
	@echo
	@echo "  make setup     Install the wasm target and wasm-bindgen, create .env"
	@echo "  make dev       Build the PWA, migrate, seed, and start on AGENT_OS_BIND"
	@echo "  make serve     Start the server (database must already be prepared)"
	@echo "  make migrate   Apply embedded SQLite migrations"
	@echo "  make seed      Insert idempotent baseline rows"
	@echo "  make build-web Build the Rust/WebAssembly client into apps/web/dist"
	@echo "  make check     Format, lint, tests, web build, and live smoke check"
	@echo "  make smoke     Start the real server briefly and probe the boundary"
	@echo "  make build     Build the PWA, server, and local runner binaries"
	@echo "  make runner    Build the Rust local runner binary"
	@echo "  make restore FILE=backup.tar.gz   Offline restore (stop the server first)"
	@echo "  make fmt       Format all Rust code"
	@echo "  make clean     Remove build output and the local database"

setup:
	@./scripts/ensure-tools.sh
	@python3 scripts/gen_icons.py
	@./scripts/init-env.sh

build-web:
	@./scripts/build-web.sh

build: build-web
	@cargo build -p agent-os-server -p agent-os-local-runner

runner:
	@cargo build -p agent-os-local-runner

restore:
	@if [ -z "$(FILE)" ]; then echo "usage: make restore FILE=path/to/backup.tar.gz" >&2; exit 2; fi
	@cargo run -p agent-os-server -- restore "$(FILE)"

dev: setup build-web
	@cargo run -p agent-os-server -- dev

serve:
	@cargo run -p agent-os-server -- serve

migrate:
	@cargo run -p agent-os-server -- migrate

seed:
	@cargo run -p agent-os-server -- seed

check:
	@./scripts/check.sh

smoke:
	@./scripts/smoke.sh

fmt:
	@cargo fmt --all

clean:
	@rm -rf target apps/web/dist data
	@echo "Removed target/, apps/web/dist/, and data/."
