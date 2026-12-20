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

The management surface is the web UI plus an admin-only JSON API at `/manage/v1`
and a Model Context Protocol server at `/mcp`. Only the inference surface
follows the OpenRouter API reference; management is not shaped after OpenRouter.

## Project status

The project is in active development and currently runs as a **single instance
that is updated in place**. A new version replaces the previous one; there is no
rolling upgrade, no mixed-version fleet and no migration window.

Compatibility is kept only where a current client or contract needs it (the
OpenAI/OpenRouter, Anthropic and native Ollama wire surfaces, and the management
API). Database schemas, configuration keys, internal types and undocumented
behavior may change without notice. When a change breaks something, fix it once
and update the callers in the same change instead of carrying compatibility
shims, legacy aliases or dual-read/write paths for deployments that no longer
exist. See [ADR 0007](docs/adr/0007-development-and-single-instance-deployment.md).

## Architecture

```text
inference-server  (Topcoat UI, management API/MCP, Postgres/Turso, OIDC, tokens, logs/stats, batch worker)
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
- Optional per-provider media inlining: remote image/video/file URLs and
  provider file ids are fetched and sent upstream as base64.
- Async batch jobs: `POST /v1/files`, `POST /v1/batches`, status, cancel and
  output download.
- Postgres or in-process Turso control plane: users, OIDC sessions, API tokens,
  providers, virtual models, deployments, request logs, hourly usage buckets,
  audit log.
- Ollama upstream provider kind with native `/api/chat`, `/api/embed` and
  `/api/tags` discovery; `options.num_ctx` is forwarded.
- Per-token logging modes: `off`, `metadata`, `bodies` (data URLs and long
  strings are redacted).
- Per-token requests/tokens/cost columns and a dashboard scoped to the signed-in
  user.
- Topcoat pages: workspace dashboard and read-only model catalog; admin routing
  for providers, virtual models and deployments; users, tokens, requests, batch
  jobs, settings, login and bootstrap. Create flows are modal dialogs.
- Admin-only management API at `/manage/v1`: providers, models, deployments,
  API tokens, management tokens, users, requests, usage, audit and batches.
- MCP server at `/mcp` exposing the same control plane to agent clients.
- Management auth: OIDC access tokens (JWKS-verified) or dedicated
  `sk-mg-` management tokens with `manage:read` / `manage:write` scopes.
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

1. Open **Routing** under Configuration and add a provider (for example
   `http://127.0.0.1:8383/v1`).
2. Add a virtual model and a deployment on the same page.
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

### Management API and MCP

The control plane is admin-only. Create a management token on the Settings page
or from the CLI:

```sh
cargo run -p inference-server -- admin management-token create \
  --email you@example.com --name laptop --expires-days 90
```

The token is printed once and starts with `sk-mg-`. Use it against the JSON API:

```sh
curl http://127.0.0.1:8080/manage/v1/providers \
  -H "Authorization: Bearer sk-mg-..."

curl http://127.0.0.1:8080/manage/v1/providers \
  -H "Authorization: Bearer sk-mg-..." \
  -H "Content-Type: application/json" \
  -d '{"name":"rocket","kind":"openai","base_url":"http://127.0.0.1:8383/v1"}'
```

An OIDC access token from HomeID works in the same `Authorization: Bearer`
header. ID tokens are rejected. The server caches the issuer JWKS and uses
`INFERENCE_OIDC_AUDIENCE` (default: the OIDC client id) for the audience check.

MCP clients connect to `http://127.0.0.1:8080/mcp` over Streamable HTTP. The
transport is stateless; each request must carry the bearer token. Protected
resource metadata is published at
`/.well-known/oauth-protected-resource/mcp`. HomeID does not support dynamic
client registration, so use a manually registered client or a management token.

```sh
claude mcp add --transport http inference-router http://127.0.0.1:8080/mcp \
  --header "Authorization: Bearer sk-mg-..."
```

See [docs/management-api.md](docs/management-api.md) for the endpoint list and
tool names.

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
- `INFERENCE_REQUEST_TIMEOUT_SECS` — request timeout (default 600, `0` disables).
- `INFERENCE_STREAM_IDLE_TIMEOUT_SECS` — stream idle timeout (default 300,
  `0` disables).
- `INFERENCE_MAX_BODY_BYTES` — request body cap (default 32 MiB).
- `INFERENCE_FILES_MAX_BODY_BYTES` — `POST /v1/files` body cap. Unset inherits
  `INFERENCE_MAX_BODY_BYTES`; `0` disables the HTTP cap, while batch storage
  still enforces its 64 MiB file limit.
- `INFERENCE_MEDIA_FETCH_ALLOW_PRIVATE` — allow provider media inlining to fetch
  loopback and private addresses (default `false`).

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

## Docker

Multi-arch images (`linux/amd64`, `linux/arm64`) are published to GitHub
Container Registry by `.github/workflows/docker-image.yaml` on pushes to
`master` and version tags (`v*.*.*`). Pull requests build the image without
publishing it.

```sh
docker pull ghcr.io/royalcat/inference-router:latest
docker run --rm -p 8080:8080 \
  -e DATABASE_URL=turso:/data/router.db \
  -e INFERENCE_MASTER_KEY=... \
  -v inference-data:/data \
  ghcr.io/royalcat/inference-router:latest
```

The image stages the Topcoat bundle next to the binary and runs as non-root
(UID 10001). `docker compose up --build` still builds the image from source.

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
- Request bodies and response bodies are logged only when the token uses
  `bodies` logging. Streaming responses are logged as the aggregated canonical
  response, including content, reasoning, tool calls, finish reason and usage.
  Long body strings are capped at 64 KiB per string before storage.
- HomeID has no dynamic client registration, so MCP clients that require
  automatic OAuth client registration must use a manually registered client or
  an `sk-mg-` management token.
- MCP `tools/list` shows write tools to read-only management tokens; the calls
  themselves are rejected.

## License

MIT. See `LICENSE`.
