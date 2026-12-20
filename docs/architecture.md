# Architecture

## Goals

1. One Rust library that any inference project embeds to expose standard APIs.
2. One router application that hosts those APIs in front of multiple upstreams,
   with users, tokens, logging and usage accounting.
3. No vendor-specific request types leaking into every project.

## Development and deployment model

The project is in development and deployed as a single instance that is updated
in place. There is no rolling upgrade or mixed-version operation, so the codebase
does not carry compatibility shims, legacy aliases or dual-write paths for older
deployments. Compatibility is kept only for the wire contracts clients depend on
(OpenAI/OpenRouter, Anthropic, native Ollama and the management API). See
[ADR 0007](adr/0007-development-and-single-instance-deployment.md).

## Components

### `inference-api`

Canonical contract, including the native Ollama wire dialect:

- `ChatRequest` / `ChatResponse` / `ChatEvent`
- `EmbeddingRequest` / `EmbeddingResponse`
- `DecisionRequest` / `DecisionResponse` (SystemOne)
- `ModelCard` (OpenRouter-shaped) and `Capabilities`
- `ApiError`
- `Engine` trait
- `InferenceService` (transport-free execution, usage aggregation, observer hooks)
- `BatchService` contract and OpenAI-compatible batch types
- dialect modules (`openai`, `anthropic`, `systemone`, `ollama`)

`Engine::chat` always returns a stream. A non-streaming client gets the same
stream aggregated by `InferenceService::chat_complete`. This keeps cancellation,
usage extraction and error handling on one path.

`InferenceService` is also the batch execution path: HTTP handlers and batch
workers call the same methods, so routing, fallback, usage and per-token logging
behave identically.

### `inference-api-axum`

The first HTTP adapter. It owns:

- route registration for OpenAI, Anthropic Messages, SystemOne, native Ollama
  and batch files
- multipart file upload
- body limits
- `Authenticator` and `ApiObserver` hooks
- OpenAI/OpenRouter and Anthropic SSE encoding
- error projections per dialect
- batch file/batch routes when a `BatchService` is present

The core crate never depends on axum. Another adapter can be added later.

### `inference-router`

Implements `Engine` over deployments:

- `Catalog`: providers, virtual models, deployments
- capability filtering before policy
- priority / weighted / round-robin policy
- fallback and retry on retryable upstream errors
- OpenAI-compatible upstream client with SSE parsing
- native Ollama upstream client with NDJSON parsing
- optional provider media inlining and provider file-id resolution
- room for Anthropic and SystemOne clients

### `inference-server`

The application:

- Postgres and in-process Turso repositories behind `Store`
- OIDC login and server-side sessions
- optional one-time bootstrap links for the first admin
- per-user API tokens, scopes and model allowlists
- request logging and hourly usage rollups
- in-memory in-flight requests surfaced live on `/requests`
- provider/model/deployment management
- shared `ControlPlane` used by the UI, `/manage/v1` and `/mcp`
- admin-only management API and management tokens
- stateless MCP Streamable HTTP server with protected-resource metadata
- async batch worker
- Topcoat UI
- axum inference router mounted through Topcoat's `TowerRoute`

The server is a pure HTTP gateway. It does not link model runtimes.

## Request flow

```text
client
  -> Topcoat tower router
  -> axum inference router
  -> auth middleware (Postgres token lookup)
  -> dialect decode
  -> InferenceService
  -> ReloadableEngine snapshot
  -> RouterEngine
  -> deployment policy
  -> upstream provider (HTTP)
  -> SSE parser
  -> dialect encoder
  -> client
  -> ApiObserver (request log, usage, cost)
```

Management actions in the UI, `/manage/v1` and `/mcp` call `ControlPlane`. It
validates inputs, encrypts provider keys, writes audit entries and asks
`ReloadableEngine` to rebuild the catalog. The inference path is unchanged.

```text
management client
  -> Topcoat tower router
  -> management auth (OIDC access token or sk-mg- token, local admin role)
  -> ControlPlane
  -> Store
  -> audit + ReloadableEngine::reload()
```

MCP uses rmcp's stateless Streamable HTTP transport. Every HTTP request carries
its bearer token; the auth middleware injects `AuthContext` into the request
parts and tool handlers read it from `RequestContext`.

## Storage

Postgres is the recommended production backend; the in-process Turso engine is
the local/single-appliance backend. Both implement `Store`. Tables:

- `users`, `sessions`, `oidc_links`, `oidc_states`, `bootstrap_tokens`
- `api_tokens`
- `management_tokens`
- `providers`, `virtual_models`, `deployments`
- `request_logs`, `usage_buckets`
- `batch_files`, `batch_jobs`, `batch_items`
- `settings`, `audit_log`

Provider API keys are encrypted with a master key from the environment. API
tokens are stored as SHA-256 hashes; only a prefix is kept for display. Bootstrap
tokens are single-use and expire after 30 minutes.

Turso uses integer second timestamps, TEXT JSON, BLOB payloads and
`BEGIN IMMEDIATE` for the batch claim. Postgres uses `FOR UPDATE SKIP LOCKED`.
Batch files are BLOBs; the Turso cap is lower than the Postgres cap until an
object store is added.

## Batch execution

OpenAI-compatible file batches are the primary contract:

1. `POST /v1/files` stores a JSONL file in Postgres (`bytea`, 64 MB cap). The
   route has its own HTTP body cap (`INFERENCE_FILES_MAX_BODY_BYTES`, inheriting
   `INFERENCE_MAX_BODY_BYTES` by default).
2. `POST /v1/batches` validates and enqueues items.
3. Workers claim items with `FOR UPDATE SKIP LOCKED` on Postgres or
   `BEGIN IMMEDIATE` on Turso.
4. Each item executes through `InferenceService` with the submitting token's
   context and logging policy.
5. Results are materialized as an output JSONL file and exposed as a batch file.

Cancellation flips `cancel_requested`; pending items are not claimed and the job
is finalized as cancelled. Revoking a token makes pending items fail with an
authentication error.

## Provider media inlining

A provider can set `inline_media` when its upstream cannot fetch remote URLs.
The provider client then rewrites the request before sending it:

- chat `image_url` and `video_url` values become data URLs;
- chat `file_data` URLs become bare base64;
- provider `file_id` references are downloaded from
  `GET {base_url}/files/{id}/content` and inlined as base64;
- multimodal embedding input and SystemOne decision media get the same
  URL-to-data-URL treatment.

The inliner uses a separate HTTP client with no provider credentials, blocks
loopback and private destinations unless `INFERENCE_MEDIA_FETCH_ALLOW_PRIVATE`
is set, validates every redirect hop, and caps each asset at 20 MiB. Request
logs keep the original URLs because the body is captured before routing.

## Provider stream idle timeout

The OpenAI-compatible and native Ollama clients wrap the upstream response body
in an idle deadline (`client/idle.rs`). Every received chunk resets it, so SSE
comments and other keepalives count as activity. When no chunk arrives within
the deadline the stream fails with a 504.

The deadline comes from `providers.stream_idle_timeout_ms`. `NULL` inherits
`INFERENCE_STREAM_IDLE_TIMEOUT_SECS` (default 300 s), `0` disables it for that
provider, and a positive value is milliseconds. The catalog loader resolves the
value before building the provider client, and a catalog reload applies changes
immediately. The reqwest total `timeout_ms` remains a separate hard cap on the
whole response body.

## Topcoat and axum

Topcoat 0.12 owns pages, sessions, CSRF cookie behavior, assets and the outer
router. The axum inference router is mounted with `TowerRoute` under `/v1`,
`/api/v1` and `/health`. SSE routes must not be compressed or buffered; disable
proxy buffering in front of the server.

Explicit Topcoat paths (`#[route(GET "/...")]`, `#[page("/")]`) are not
discovered by `module_router!()`; they are registered in `ui::router_with_assets`.

## Security

- OIDC authorization code + PKCE; server-side sessions; `SameSite` cookies.
- API tokens are hashed at rest and shown once.
- Provider secrets encrypted at rest; never rendered back.
- Per-token logging modes: `off`, `metadata`, `bodies`; they can be changed on
  the Tokens page or through the management API/MCP and apply to new requests.
  The UI request explorer is owner-scoped and links to a metadata/body detail
  page when the token captured bodies.
- Data URLs and body strings over 64 KiB are redacted from stored bodies;
  streaming responses are stored as the aggregated canonical response.
- Body limits, timeouts, capability filtering and token model allowlists.
- Audit log for admin actions and token lifecycle.

## Known gaps

- No worker lease/reaper; a crash while an item is `running` needs manual repair.
- Anthropic provider client is not wired on the routing side; hosting the
  Anthropic wire format is complete.
- Turso is the pre-release `turso` 0.9 in-process engine, pinned exactly; cloud
  sync is not included.
- Ollama tool calls have no native IDs; canonical IDs are synthesized.
  Ollama management endpoints return 501.
- No OpenAI Responses API.
- HomeID has no dynamic client registration, so MCP OAuth onboarding requires a
  manually registered client or a management token.
