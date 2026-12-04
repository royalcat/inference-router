# AGENTS.md

Guidance for future agents working in this repository.

## Rules

- Use English.
- Do not hardcode `$CARGO_TARGET_DIR`; it may be shared.
- Run targeted checks while iterating. Run the full gates at milestone ends.
- Keep the library free of axum, Postgres, users and UI. Dependencies point
  `inference-server -> inference-router -> inference-api` and
  `inference-api-axum -> inference-api`.
- The server is a pure HTTP gateway. Do not link model runtimes (Burn, NPU,
  llama.cpp, etc.) into `inference-server`.
- Postgres and the in-process Turso engine are the two supported backends.
  There is no SQLite fallback. All persistence goes through `server/src/store/`.
- Management is UI-first. Do not add public management JSON APIs unless the
  task explicitly asks for them.
- OpenRouter is the reference for the inference wire surface only.
- Never log provider API keys, bootstrap tokens, API tokens, or OIDC client
  secrets. The DB stores token hashes and encrypted provider keys.

## Layout

```text
crates/inference-api/        canonical types, Engine, dialects, service, batch
crates/inference-api-axum/   axum Router builder and HTTP encoding
crates/inference-router/     catalog, provider clients, fallback policy
crates/inference-server/     Topcoat UI, Postgres/Turso, OIDC, tokens, logs/stats, batch
crates/inference-server/src/store/  Store contract + Postgres/Turso backends
crates/inference-server/migrations/ postgres/ and turso/
docs/                        architecture and ADRs
```

## Current contracts

- `Engine::chat` always returns a stream. Non-stream responses are aggregated by
  `InferenceService::chat_complete`.
- `ChatRequest` and `ChatResponse` follow the OpenAI/OpenRouter wire shape;
  Anthropic is an adapter in `inference_api::dialect::anthropic`.
- Capabilities are checked before routing. A request with video must only reach a
  deployment that declares video support.
- `InferenceService` is the shared path for HTTP handlers and batch workers. It
  owns timeout, observer and usage aggregation.
- `ApiObserver` runs for every request; the server writes request logs and hourly
  usage buckets there. `log_mode` comes from the token and lives in
  `CallContext.attributes`.
- Batch jobs live in the selected database. Postgres claims with
  `FOR UPDATE SKIP LOCKED`; Turso claims with `BEGIN IMMEDIATE`.
  `inference-server/src/batch.rs` owns retries, cancellation and output
  materialization.
- Ollama is a first-class wire surface and upstream provider kind. The server
  exposes native `/api/*` inference endpoints and the router can target Ollama
  deployments.
- The server builds a reloadable routing catalog after provider/model/deployment
  changes; the UI calls `WebApp::reload()`.

## Topcoat notes

- Topcoat 0.12 pages use `#[page]`; module-derived pages get their path from the
  module. A page at `/` needs `#[page("/")]` and manual `.page(...)` registration.
- Explicit `#[route(...)]`/`#[page("/...")]` paths are **not** discovered by
  `module_router!()`; register them explicitly in `ui::router_with_assets`.
- `#[route]` handlers return `IntoResponse`, not `View`. Use `render_html` for a
  view response, or return `Result<()>` with a redirect error.
- Assets must be staged next to the binary:
  `topcoat asset bundle --package inference-server`.
- `styles.css` is the Tailwind input; `build.rs` renders it.

## Build and test

```sh
make db-up
make check
make test        # uses DATABASE_URL default local Postgres
make clippy
make fmt
```

Turso backend: `cargo test -p inference-server --test turso` (the test opens a
temp Turso file). The engine locks the file exclusively; run the
`admin bootstrap` CLI before starting the server or stop it first.

Postgres tests create throwaway schemas; they need the dev database. Start it
with `docker compose up -d postgres` on port 55432.

Bootstrap the first admin:

```sh
cargo run -p inference-server -- admin bootstrap --email admin@example.com
```

## Known gaps

- Worker crash while an item is `running` leaves it stuck; a lease/reaper is
  still to be added.
- Request body logging stores the aggregated text for streams, not tool-call,
  reasoning or media deltas.
- Anthropic provider client (router side) is not wired yet; the Anthropic
  **hosting** dialect is complete. Adding an Anthropic provider currently fails
  catalog reload with an unsupported error.
- Turso is the pre-release `turso` 0.9 engine, pinned exactly. Local file only;
  cloud sync is not included.
- Ollama tool calls have no native IDs; canonical IDs are synthesized. Ollama
  management endpoints (`pull`, `create`, `delete`) return 501.
- OIDC discovery/authorization-URL generation has a test; token exchange and ID
  token verification need an integration pass against HomeID or Keycloak.
- OpenAI Responses API is not implemented.
