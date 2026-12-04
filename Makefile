.PHONY: check test fmt clippy db-up db-down bundle run dev bootstrap

DATABASE_URL ?= postgres://inference:inference@localhost:55432/inference

check:
	cargo check --workspace

test:
	DATABASE_URL=$(DATABASE_URL) cargo test --workspace

fmt:
	cargo fmt --all

clippy:
	cargo clippy --workspace --all-targets -- -D warnings

db-up:
	docker compose up -d postgres

db-down:
	docker compose down

bundle:
	topcoat asset bundle --package inference-server

run: bundle
	DATABASE_URL=$(DATABASE_URL) cargo run -p inference-server

dev:
	topcoat dev

bootstrap: bundle
	DATABASE_URL=$(DATABASE_URL) cargo run -p inference-server -- admin bootstrap --email admin@example.com

test-turso:
	cargo test -p inference-api -p inference-api-axum -p inference-router
	cargo test -p inference-server --test turso

run-turso: bundle
	DATABASE_URL=turso:./data/router.db cargo run -p inference-server
