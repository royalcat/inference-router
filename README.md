# inference-router

One Rust workspace for two things:

- **`inference-api`** — a reusable library that hosts standard inference APIs
  over plain Rust engines. An inference project implements one `Engine` adapter
  and gets OpenAI-compatible chat, embeddings, model listing, Anthropic Messages,
  SystemOne decisions, streaming, images, video attachments and async batches
  without writing HTTP handlers.
- **`inference-router`** — a gateway and control plane that hosts the same API
  in front of one or more HTTP inference providers, with OIDC SSO, per-user API
  tokens, per-token request logging, usage statistics, async batch jobs and a
  Topcoat web UI.

The management surface is the web UI for now. Only the inference surface follows
the OpenRouter API reference. A management JSON API is a later task and is not
shaped after OpenRouter.

## Architecture

```text
inference-server  (Topcoat UI, Postgres/Turso, OIDC, tokens, logs/stats, batch worker)
        |
        v
inference-router  (catalog, deployments, provider clients, fallback policy)
        |
        v
inference-api     (canonical types, Engine trait, dialects, streaming, batch contract)
        ^
        |
inference-api-axum (axum Router builder; the only axum-aware crate)
```

The library is transport-agnostic at the core. `inference-api-axum` is the first
HTTP adapter; another framework can be added without changing the canonical
model. The server mounts the axum router inside Topcoat through `TowerRoute`, so
there is one listener and one auth boundary.

## What works

- OpenAI-compatible `GET /v1/models`, `POST /v1/chat/completions` (stream and
  non-stream), `POST /v1/embeddings`.
- Anthropic `POST /v1/messages` (stream and non-stream).
- Native Ollama `GET /api/version`, `/api/tags`, `POST /api/show`, `/api/chat`,
  `/api/generate`, `/api/embed`, `/api/embeddings` (NDJSON streaming).
- SystemOne `POST /v1/systemone`.
- OpenRouter-style `/api/v1/*` aliases and rich model cards.
- Image and video content parts; capabilities gate vision/video deployments.
- Async batch jobs: `POST /v1/files`, `POST /v1/batches`, status, cancel and
  output download.
- Postgres or in-process Turso control plane: users, OIDC sessions, API tokens,
  providers, virtual models, deployments, request logs, hourly usage buckets,
  audit log.
- Ollama upstream provider kind with native `/api/chat`, `/api/embed` and
  `/api/tags` discovery.
- Per-token logging modes: `off`, `metadata`, `bodies` (data URLs and long
  strings are redacted).
- Per-token requests/tokens/cost columns in the UI.
- Topcoat pages: dashboard, models, providers, tokens, requests, batch jobs,
  settings, login and bootstrap.
- OIDC authorization code + PKCE; one-time CLI bootstrap for the first admin.
- Router policy: capability filtering, priority order, fallback on retryable
  upstream errors, timeout and per-deployment OpenAI-compatible SSE + native
  Ollama NDJSON parsing.

## Quick start

```sh
cp .env.example .env
# put a fixed key in .env: openssl rand -base64 32
make db-up
make bundle
cargo run -p inference-server
```

Bootstrap an admin:

```sh
cargo run -p inference-server -- admin bootstrap --email you@example.com
```

Open the printed URL, then:

1. Add a provider under **Providers** (for example `http://127.0.0.1:8383/v1`).
2. Add a virtual model and a deployment under **Models**.
3. Create an API token under **API tokens**.

The token is shown once. Use it as a bearer token:

```sh
curl http://127.0.0.1:8080/v1/models \
  -H "Authorization: Bearer sk-ir-..."

curl http://127.0.0.1:8080/v1/chat/completions \
  -H "Authorization: Bearer sk-ir-..." \
  -H "Content-Type: application/json" \
  -d '{"model":"gemma-2","messages":[{"role":"user","content":"hello"}]}'
```

Anthropic clients use the same token through `x-api-key`:

```sh
curl http://127.0.0.1:8080/v1/messages \
  -H "x-api-key: sk-ir-..." \
  -H "anthropic-version: 2023-06-01" \
  -H "Content-Type: application/json" \
  -d '{"model":"gemma-2","max_tokens":64,"messages":[{"role":"user","content":"hello"}]}'
```

### Async batch

```sh
curl http://127.0.0.1:8080/v1/files \
  -H "Authorization: Bearer sk-ir-..." \
  -F purpose=batch \
  -F file=@requests.jsonl

curl http://127.0.0.1:8080/v1/batches \
  -H "Authorization: Bearer sk-ir-..." \
  -H "Content-Type: application/json" \
  -d '{"input_file_id":"file-...","endpoint":"/v1/chat/completions","completion_window":"24h"}'
```

JSONL lines have the OpenAI shape:

```json
{"custom_id":"one","method":"POST","url":"/v1/chat/completions","body":{"model":"gemma-2","messages":[{"role":"user","content":"hello"}]}}
```

`url` may be `/v1/chat/completions`, `/v1/messages`, `/v1/embeddings` or
`/v1/systemone`. Results are written to an output JSONL file downloadable from
the batch page or `GET /v1/files/{id}/content`.

## Embedding the library

```rust
use inference_api::service::InferenceService;
use inference_api::testkit::FakeEngine;
use inference_api_axum::router::{ApiState, router};

#[tokio::main]
async fn main() {
    let app = router(ApiState::new(InferenceService::from_engine(
        FakeEngine::new("demo"),
    )));
    let listener = tokio::net::TcpListener::bind("127.0.0.1:8080").await.unwrap();
    axum::serve(listener, app).await.unwrap();
}
```

A real project implements `inference_api::Engine` for its model family and
passes it to `InferenceService`. The library owns the wire formats; the project
owns inference.

## Configuration

See `.env.example`. Important variables:

- `DATABASE_URL` — required. `postgres://...` selects Postgres;
  `turso:./data/router.db` or `file:./data/router.db` selects the in-process
  Turso engine.
- `INFERENCE_DB_BACKEND` — optional `postgres` or `turso` override when the URL
  is ambiguous.
- `INFERENCE_BIND` — listen address (default `127.0.0.1:8080`).
- `INFERENCE_MASTER_KEY` — base64 32-byte key for provider credentials.
- `INFERENCE_PUBLIC_URL` — base URL used by bootstrap links.
- `INFERENCE_ADMIN_EMAILS` — comma-separated bootstrap admins.
- `INFERENCE_OIDC_*` — issuer, client id, client secret and callback URL.

Topcoat assets must be staged next to the binary:

```sh
topcoat asset bundle --package inference-server
```

The Docker image does this in the builder stage.

## Turso

Turso runs in-process against a local file. No server or auth token is needed:

```sh
DATABASE_URL=turso:./data/router.db \
INFERENCE_MASTER_KEY=... \
cargo run -p inference-server
```

The same `Store` contract backs both Postgres and Turso. Postgres remains the
recommended multi-instance backend; Turso is the single-appliance option.

The in-process engine takes an exclusive file lock. Run the bootstrap command
before starting the Turso server (or stop the server first); it cannot open the
same file from a second process while the server is running.

## Development

```sh
make db-up
make check
make test
make clippy
make fmt
```

`$CARGO_TARGET_DIR` may point at a shared cache; never assume `./target`.

Postgres-backed tests use the schema `DATABASE_URL`; the defaults match
`docker-compose.yml` (`postgres://inference:inference@localhost:55432/inference`).

## Limitations

- No OpenAI Responses API, audio generation or image generation routes yet.
- Ollama tool calls have no native IDs; canonical IDs are synthesized and
  multi-turn tool loops are best-effort. Management endpoints (`pull`, `create`,
  `delete`) are not implemented.
- Turso is the pre-release `turso` 0.9 in-process engine, pinned exactly. Turso
  cloud sync is not included.
- Batch workers are at-least-once per claimed item with bounded retries; a
  worker crash while an item is `running` needs a future lease/reaper.
- Request bodies are logged only for non-streaming responses plus streamed text;
  tool-call and reasoning deltas are not reconstructed in body logs.
- A public management JSON API is not part of this scope. The UI calls the same
  service/repository layer a future API would use.

## License

MIT. See `LICENSE`.
