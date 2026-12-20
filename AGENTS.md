# AGENTS.md

Guidance for future agents working in this repository.

## Project

`inference-router` is a Rust workspace with two products that share one contract:

1. A reusable **inference API library** that inference projects embed. A project
   implements one `Engine` adapter and gets OpenAI/OpenRouter, Anthropic Messages,
   native Ollama, SystemOne, embeddings, streaming and async batch wiring.
2. A **gateway and control plane** that hosts those APIs in front of HTTP
   inference providers, with OIDC SSO, per-user API tokens, per-token logging,
   usage statistics, batch jobs and a Topcoat web UI.

The library never depends on the server. Dependencies point:

```text
inference-server -> inference-router -> inference-api
inference-api-axum -> inference-api
```

The server is a pure HTTP gateway. Do not link model runtimes (Burn, NPU,
llama.cpp, etc.) into `inference-server`; those stay in the inference projects
that implement `Engine`.

## Development assumptions

The project is in development and runs as a single instance with immediate
in-place updates. The latest build replaces the previous one; there is no
rolling upgrade and no mixed-version fleet.

- Prefer one-time fixes. Change the code, schema, config or API and update every
  caller in the same change.
- Do not add compatibility shims, legacy aliases, dual-read/write paths,
  deprecation layers or versioned fallbacks for earlier deployments.
- Keep compatibility only where a current contract needs it: the
  OpenAI/OpenRouter, Anthropic and native Ollama wire surfaces, the management
  API/MCP contract, and public `inference-api` items that an active consumer
  compiles against.
- Breaking stored data is acceptable when the deployed instance can be migrated
  or reset in place. Document the required operator step instead of preserving
  the old shape indefinitely.
- Remove obsolete compatibility code when touching it.

## Status

Current implementation status:

- OpenAI/OpenRouter: models, chat completions (SSE/non-stream), embeddings.
- Anthropic Messages: `/v1/messages` (SSE/non-stream).
- Native Ollama: `/api/version`, `/api/tags`, `/api/show`, `/api/chat`,
  `/api/generate`, `/api/embed`, `/api/embeddings`, `/api/ps`.
- SystemOne: `/v1/systemone`.
- Async batches: `/v1/files`, `/v1/batches`, status, cancel, output JSONL.
- Providers: OpenAI-compatible, SystemOne, native Ollama. Anthropic hosting is
  complete, but the router-side Anthropic provider client is not wired.
- Provider media inlining: opt-in per provider, covering chat media, file parts,
  provider file ids, multimodal embeddings and SystemOne decisions.
- Storage: Postgres and the in-process Turso engine, both behind `Store`.
- UI: dashboard (scoped to the signed-in user), read-only model catalog,
  routing (providers, virtual models and deployments with create, edit, toggle
  and delete), users, tokens, requests (live table with in-flight rows),
  batches, settings, login, bootstrap. Create flows use native `<dialog>`
  modals.
- Auth: OIDC authorization code + PKCE, sessions, one-time bootstrap links,
  hashed per-user API tokens.
- Management API: admin-only JSON control plane at `/manage/v1`, authenticated
  by an OIDC access token or a dedicated `sk-mg-` management token.
- MCP: stateless Streamable HTTP management server at `/mcp` (rmcp 3.12), with
  OAuth protected-resource metadata and the same admin credentials.
- Logging: per-token `off` / `metadata` / `bodies`, editable on the Tokens page
  or through `PATCH /manage/v1/tokens/{id}` and MCP; hourly usage buckets, audit
  log and structured request logs.
- License: MIT.

## Layout

```text
crates/inference-api/
  src/types/             canonical request/response/model/usage types
  src/engine.rs          Engine trait, CallContext, Principal
  src/service.rs         InferenceService, ApiObserver, limits, usage
  src/stream.rs          ChatEvent aggregation
  src/dialect/           openai, anthropic, systemone, ollama
  src/batch.rs           batch contract/types
  src/testkit.rs         FakeEngine and test helpers
  src/dialect/ollama.rs  native Ollama DTOs, NDJSON encoders
crates/inference-api-axum/
  src/router.rs          axum routes, SSE/NDJSON, multipart, auth/observer hooks
  tests/                 OpenAI, Anthropic, Ollama, /v1/files body-limit tests
crates/inference-router/
  src/catalog.rs         providers, virtual models, deployments, policies
  src/client/openai.rs   OpenAI-compatible upstream + SSE
  src/client/ollama.rs   native Ollama upstream + NDJSON
  src/client/media.rs    provider media inlining and file-id resolution
  src/engine.rs          RouterEngine, ProviderRegistry, public model rewrite
  src/policy.rs          capability filter/fallback helpers
  tests/media.rs         media inlining and fetch-policy tests
crates/inference-server/
  src/store/mod.rs       Store contract + records (single source of truth)
  src/store/postgres.rs  Postgres implementation (sqlx)
  src/store/turso.rs     in-process Turso implementation
  migrations/postgres/      SQLx migrations
  migrations/turso/         SQLite/Turso schema
  src/app.rs             ReloadableEngine, DbAuthenticator, build_api(_with_live)
  src/batch.rs           Batches service + worker
  src/catalog_loader.rs  Store records -> router Catalog
  src/live.rs            in-flight request registry for the live request log
  src/tokens.rs          token create/list/revoke/authenticate
  src/sessions.rs        Topcoat session helpers
  src/oidc.rs            OIDC discovery, PKCE, ID/access-token verification
  src/bootstrap.rs       one-time admin links
  src/cli.rs             operator management-token commands
  src/manage/            shared control plane, REST API, management tokens, auth
  src/mcp/               rmcp Streamable HTTP server, tools, resource metadata
  src/observer.rs        request logs + usage buckets
  src/ui/                Topcoat pages, layout, audit helper
  src/ui/dashboard.rs    per-user dashboard
  src/ui/models.rs       read-only enabled-model catalog
  src/ui/routing.rs      admin providers, virtual models, deployments
  src/ui/users.rs        admin roles and account status
  src/ui/tokens.rs       API tokens and per-token logging
  src/ui/requests.rs     owner-scoped request history and detail
  src/ui/batches.rs      batch jobs
  src/ui/settings.rs     runtime config and management tokens
  src/ui/login.rs        OIDC and bootstrap login
  src/ui/components.rs   shared cards, buttons, badges, stats, modals, tables
  src/ui/layout.rs       app shell, sidebar/header, theme + copy/confirm scripts
  src/ui/icons.rs        feather icon constants (staged by build.rs)
  src/ui/fonts.rs        bundled Geist font (Fontsource)
docs/                    architecture, compatibility, ADRs
```

## Rules

- Use English.
- The project is pre-1.0 and single-instance: prefer one-time fixes over
  compatibility code, per the development assumptions above.
- Do not hardcode `$CARGO_TARGET_DIR`; it may be a shared cache.
- Keep the library free of axum, Postgres, users and UI.
- All persistence goes through `Store`. Do not add new raw SQL to server modules
  or UI pages.
- Postgres and Turso are the two supported backends. There is no SQLite fallback.
- Management is UI-first for humans, but `/manage/v1` and `/mcp` are the
  supported automation surfaces. Both are admin-only and require an OIDC access
  token or `sk-mg-` management token. Inference remains `/v1`, `/api/v1`, `/api`
  and the native Ollama routes.
- OpenRouter is the reference for the inference wire surface only.
- Never log provider API keys, bootstrap tokens, API tokens or OIDC client
  secrets. Tokens are hashed; provider keys are encrypted with the master key.
- Run targeted checks while iterating; run the full gates at the end.

## Core contracts

- `Engine::chat` always returns a stream. `InferenceService::chat_complete`
  aggregates it for non-streaming clients. Engines may implement only chat,
  embeddings or decisions; defaults return `unsupported`.
- Canonical chat is OpenAI/OpenRouter-shaped. Anthropic and Ollama are adapters in
  `inference-api/src/dialect/`.
- `InferenceService` is the shared execution path for HTTP handlers and batch
  workers. It owns timeout, observer calls, usage aggregation and response-body
  capture. `Limits.request_timeout = None` disables the service timeout;
  `Limits::default()` is 600 s. `CallContext.deadline` still applies when set.
  `Limits.stream_idle_timeout` is the host-wide default for router provider
  streams; the provider clients enforce it (per-provider override on
  `providers.stream_idle_timeout_ms`). `InferenceService` itself does not apply
  an idle deadline to arbitrary engines.
- A cancelled non-streaming call (client disconnect, aborted task) still reports
  `on_finish` with status 499 through the service's cancellation-safe guard. A
  dropped chat stream already did this through `ObservedStream::drop`.
- `ChatRequest.model` is required and exact-matches a served `ModelCard`. Do not
  add optional-model or arbitrary-alias matching; a host that wants an alias
  registers another card/virtual model.
- `ChatRequest.raw_prompt` is an internal, non-serialized hint set by the native
  Ollama `raw` field. Engines must skip their chat template when it is true; do
  not forward it to upstream providers.
- `ChatRequest.num_ctx` and `EmbeddingRequest.num_ctx` are internal,
  non-serialized hints set by native Ollama `options.num_ctx`. The Ollama
  upstream client forwards them as `options.num_ctx`; providers whose API does
  not define `num_ctx` ignore them. Do not serialize or forward them to
  OpenAI-compatible upstreams.
- `ChatEvent::Metadata` carries final provider metadata that has no per-delta
  wire form. Emit it before `ChatEvent::Done`; `aggregate_chat` moves it into
  `ChatResponse.metadata`. That field is `#[serde(skip)]`, so OpenAI/Anthropic
  responses never leak it. Ollama uses `metadata["ollama"]["context"]`.
- Ollama timing metrics travel in `Usage.extra["ollama"]` (`total_duration`,
  `load_duration`, `prompt_eval_duration`, `eval_duration`) and cached prompt
  tokens in `prompt_tokens_details.cached_tokens`. `Usage::merge` preserves
  `extra` (deep-merging nested objects) and `cost_details`.
- `ApiError.detail` (built with `with_detail`) is the structured detail carrier.
  Only the SystemOne dialect projects it as `{"detail": ...}`; OpenAI, Anthropic
  and Ollama errors keep using `message`.
- `ApiObserver` receives `on_start` once a validated request is about to reach
  the engine, and `on_finish` for every finished request. The server writes
  request logs and hourly usage buckets in `on_finish` and tracks in-flight
  requests in `live.rs` through `on_start`. `log_mode` and `sample_rate` live in
  `CallContext.attributes`. Authentication reads `log_mode` from `api_tokens` on
  every request, so token logging changes take effect immediately; `off` still
  records usage buckets, skips the live row, and existing logs are never
  rewritten. Streaming logs store the aggregated canonical `ChatResponse` from
  `ResponseAccumulator` (content, reasoning, tool calls, finish reason, usage);
  `aggregate_chat` shares that accumulator. Body redaction caps strings at
  64 KiB.
- Provider reasoning fields are normalized at the OpenAI-compatible upstream
  boundary: `reasoning_content` becomes canonical `reasoning`, while other
  vendor delta extras (such as `reasoning_details`) stay in `delta.extra`,
  forward in `delta_json`, and merge into `Message.extra` in the accumulator.
- Capabilities are filtered before policy. A video request only reaches a
  deployment that declares `video`; a tools request only reaches a deployment
  that declares `tools`.
- `EmbeddingObject.embedding` is an `EmbeddingVector` (float array or base64
  string). OpenAI SDK clients request `encoding_format: "base64"` by default, so
  the gateway must preserve the upstream shape; `as_floats()` decodes it when a
  native adapter (Ollama) needs numbers. Multimodal embedding inputs
  (`{"content": [...]}`) pass through as `EmbeddingInput::Content`.
- `RouterEngine` rewrites the upstream Start event to the public model alias and
  provider id. Same-dialect passthrough is not implemented yet; canonical
  translation is the current path.
- The server reloads the routing catalog after provider/model/deployment changes.
  `ControlPlane` owns validation, encryption, audit and reload for UI/REST/MCP.
  Reload is best-effort; a write response reports `meta.catalog_reload=failed`
  when the live graph could not be rebuilt.
- Management authorization happens at the transport boundary. The service layer
  does not check roles; every REST/MCP handler requires an admin `AuthContext`
  and `manage:write` for mutations. Management tokens may be read-only.

## Storage

`Store` in `src/store/mod.rs` is the only persistence boundary. It groups:

- users, OIDC state/links, sessions, bootstrap tokens
- API tokens and token auth/effective records
- management tokens and their auth records
- providers, virtual models, deployments
- request logs, usage buckets, audit log
- batch files, jobs, items, claim/complete/retry/finalize

### Adding a Store method

1. Add the method and its record type to `store/mod.rs`.
2. Implement it in `store/postgres.rs` with `sqlx` (`query_as` + `FromRow` where
   useful) and in `store/turso.rs` with the Turso row helpers.
3. Use it from server modules/UI; never query a database directly there.
4. Add a test that runs against both backends when behavior differs.

### Postgres

- `sqlx` runtime queries, no compile-time DB macros.
- `sqlx::migrate!("./migrations/postgres")`.
- Timestamps `timestamptz`, JSON `jsonb`, blobs `bytea`, arrays `text[]`.
- Batch claim: `SELECT ... FOR UPDATE SKIP LOCKED`.
- Records derive `sqlx::FromRow` where the column names match.

### Turso

- Pin `turso = "=0.9.0-pre.8"`, default features off, features
  `["mimalloc", "fts", "simd"]`. It is pre-release; do not float it.
- Local file only (`turso:./data/router.db` or `file:...`); no cloud sync or
  auth token.
- Timestamps are integer Unix seconds; JSON is TEXT; blobs are BLOB; booleans
  are INTEGER 0/1; arrays are JSON TEXT.
- Batch claim: `BEGIN IMMEDIATE` + select/update in one transaction.
- The engine takes an exclusive file lock. Run the `admin bootstrap` CLI before
  starting the server, or stop the server first. Two processes cannot open the
  same file.
- UI/stat SQL must use `SUM(CASE ...)` rather than Postgres `FILTER`.
- `migrate()` re-runs 0001 and 0002 on every start, then version-checks later
  files through `schema_migrations`. A new Turso migration must be replay-safe:
  guard it with `migration_applied(...)` (see 0003) instead of running a bare
  `ALTER TABLE` every time.

### Configuration

```
DATABASE_URL=postgres://...                  # Postgres
DATABASE_URL=turso:./data/router.db          # Turso
DATABASE_URL=file:./data/router.db           # Turso
INFERENCE_DB_BACKEND=postgres|turso          # optional override
INFERENCE_BIND=127.0.0.1:8080
INFERENCE_PUBLIC_URL=http://127.0.0.1:8080
INFERENCE_MASTER_KEY=<base64 32 bytes>       # provider-key encryption
INFERENCE_ADMIN_EMAILS=a@b,c@d
INFERENCE_OIDC_ISSUER=...
INFERENCE_OIDC_CLIENT_ID=...
INFERENCE_OIDC_CLIENT_SECRET=...
INFERENCE_OIDC_REDIRECT_URL=...
INFERENCE_OIDC_AUDIENCE=...                  # optional, defaults to client id
INFERENCE_MANAGE_ENABLED=true
INFERENCE_MCP_ENABLED=true
INFERENCE_MCP_ALLOWED_HOSTS=host:port,...    # optional Host allowlist
INFERENCE_MCP_ALLOWED_ORIGINS=https://...    # optional browser origins
INFERENCE_REQUEST_TIMEOUT_SECS=600           # 0 disables
INFERENCE_STREAM_IDLE_TIMEOUT_SECS=300       # provider stream idle default; 0 disables
INFERENCE_MAX_BODY_BYTES=33554432
INFERENCE_FILES_MAX_BODY_BYTES=...           # optional /v1/files cap, 0 disables
INFERENCE_MEDIA_FETCH_ALLOW_PRIVATE=false    # provider media inlining
RUST_LOG=info,sqlx=warn
```

`INFERENCE_MASTER_KEY` is required for stable provider credentials; if unset the
server warns and uses an ephemeral key. Generate with `openssl rand -base64 32`.

## HTTP body limits

- `Limits.max_body_bytes` is the global adapter cap. `Limits.files_max_body_bytes`
  is applied only to `POST /v1/files` with a route-level `DefaultBodyLimit`; the
  route override wins over the router-wide layer.
- `INFERENCE_FILES_MAX_BODY_BYTES` inherits the effective
  `INFERENCE_MAX_BODY_BYTES` when unset. `0` disables only the files route cap.
- `create_file` preserves `MultipartError::status()`, so an oversized multipart
  body returns 413 instead of collapsing to 400. `Batches::create_file` also
  returns 413 for the 64 MiB store cap.
- The store cap is `batch::MAX_FILE_BYTES` (64 MiB) and is intentionally not
  configurable. Startup warns when the HTTP cap is wider than it.
- SystemOne intentionally uses the global 32 MiB cap. Ollama's `/v1/systemone`
  OpenAPI also specifies 32 MiB; the old d3 96 MiB figure is a d3-specific media
  extension. Do not add a per-route SystemOne cap just to match it.
- Test: `crates/inference-api-axum/tests/files_limit.rs`.

## Ollama

### Server

The axum adapter owns native Ollama routes under `/api/*`; the server mounts the
axum router through Topcoat at `/api/{*rest}` in addition to `/v1` and
`/api/v1`. The same API-token auth applies (bearer or `x-api-key`).

- Chat/generate streaming is NDJSON (`application/x-ndjson`), not SSE.
- Images are base64 without a `data:` prefix; remote image URLs are rejected for
  Ollama.
- `raw` is carried to the engine as `ChatRequest::raw_prompt` (the engine must
  skip its chat template); `raw` with `template`, `system` or `context` is a
  400, and raw replies omit `context`. `keep_alive`, `template`, `suffix` and
  `think` are accepted and ignored.
- `options.num_ctx` is carried to the engine as `ChatRequest::num_ctx` for
  `/api/chat` and `/api/generate`, and as `EmbeddingRequest::num_ctx` for
  `/api/embed` and `/api/embeddings`. The native Ollama upstream client forwards
  it as `options.num_ctx`; OpenAI-compatible deployments ignore it. Non-positive
  and out-of-range values are ignored like `num_predict`.
- `context` and the Ollama metrics (`total_duration`, `load_duration`,
  `prompt_eval_duration`, `eval_duration`, `prompt_eval_cached_count`) are
  projected when the engine supplies them through `ChatEvent::Metadata` and
  `Usage`; native Ollama omits them when unknown.
- `pull`, `create`, `copy`, `delete`, `push` and `/api/blobs/*` return `501`.
- `GET /` is not served by the gateway; Topcoat owns `/`. Use `/api/version` for
  an Ollama identity check.
- Tool calls have no IDs in Ollama. Canonical IDs are synthesized; multi-turn
  tool loops are best-effort.

### Client

`ProviderKind::Ollama` uses `OLLAMA` root URLs (`http://host:11434`, not `/v1`).
The client implements `/api/chat` (streaming NDJSON), `/api/embed` and
`/api/tags` discovery. Images must be base64 data URLs. Ollama tool calls become
canonical `ToolCall`s with synthesized IDs. The final metrics and cached prompt
count are preserved in canonical `Usage`. `ChatRequest::num_ctx` and
`EmbeddingRequest::num_ctx` are forwarded as `options.num_ctx` when set. A 200
response containing an `{"error": ...}` NDJSON line is not currently surfaced as
an error.

Known native-Ollama fidelity limits:

- A model name without a tag (`llama3.2`) is not resolved to `:latest`.
- An empty prompt/messages list means "load the model" in native Ollama; the
  gateway rejects it because it does not load models.
- Embed responses do not yet project the Ollama timing metrics.

## SystemOne

- `/v1/systemone` targets the TypeSafe/Jev envelope:
  `{"model", "answers", "usage": {"input_tokens", "output_tokens"}}`.
  `systemone::response_json` owns this projection; never put a raw
  `DecisionResponse` on the wire (including batch output).
- Errors are `{"detail": ...}`. An engine returns a structured detail through
  `ApiError::invalid_request(...).with_status(422).with_detail(json!({...}))`; for
  example `{"invalid_questions": {qid: message}}`. `systemone::error_body`
  preserves string or object detail. The router's `systemone_api_error` helper is
  the only error path; do not wrap `error.message` again.
- `InferenceService::decide` backfills `DecisionResponse.model` from the resolved
  model when the engine leaves it empty.
- The OpenAI-compatible provider client parses SystemOne usage from
  `input_tokens`/`output_tokens` and preserves object error detail when proxying
  an upstream SystemOne deployment.
- The request envelope is intentionally permissive (`model` optional, engine owns
  question validation). The transport validates JSON and status only.
- Ollama also exposes `/v1/systemone`, but its OpenAPI uses `{"error": ...}` and
  400/413. This endpoint currently follows TypeSafe/Jev `{"detail": ...}`; do not
  silently switch one envelope for the other without a compatibility decision.

## Provider media inlining

- `providers.inline_media` (default false) makes the gateway fetch remote media
  before calling that provider. It applies to chat `image_url`, `video_url` and
  `file_data` URLs, provider-side `file_id` references, multimodal embedding
  input and SystemOne decision images/videos. Image/video values become data
  URLs; file values become bare base64.
- Conversion happens in the provider client, after the request body was captured
  for logging. Request logs keep the original URLs.
- Provider file ids are resolved against that provider's `/files/{id}/content`;
  there is no provider file upload proxy. Native Ollama has no files API, so
  provider-side `file_id` values stay untouched there (URL-valued ids are still
  fetched as remote files).
- Fetch policy: http/https only, no credentials in the URL, 30 s timeout, 20 MiB
  per asset, 5 manually validated redirects, and 2xx responses only. MIME comes
  from `Content-Type`, magic bytes or the URL extension.
- Loopback, private, link-local and similar addresses are blocked by default.
  `INFERENCE_MEDIA_FETCH_ALLOW_PRIVATE=true` opts internal object storage back
  in. The media fetch client never receives provider headers or API keys.
- Conversion failures fail the request: 400 for bad, blocked, oversized or
  wrong-MIME input; retryable upstream errors for network and 5xx failures.
- The setting is exposed in the Routing page, `/manage/v1/providers` and MCP.
  `INFERENCE_FILES_MAX_BODY_BYTES` only changes the `/v1/files` HTTP cap; the
  batch store still enforces its 64 MiB file limit, and startup warns when the
  configured HTTP cap is wider than that.
- Implementation: `client/media.rs` owns `MediaInliner`, `MediaFetchOptions`
  and the `ProviderFiles` resolver. `OpenAiCompatibleClient` implements the
  provider files API and calls the chat, embeddings and decision inliners;
  `OllamaClient` calls the chat inliner with no file resolver. A client builds
  the inliner only when `ProviderConfig.inline_media` is true.
- `MediaFetchOptions` is host-level, not per provider. It is threaded through
  `build_api_with_options` -> `ReloadableEngine` -> `ProviderRegistry::with_media`;
  `RouterEngine::new` and `ProviderRegistry::from_catalog` keep the secure
  defaults for library hosts. `INFERENCE_MEDIA_FETCH_ALLOW_PRIVATE` is read once
  at startup.
- `file_data` values that are `data:` URLs are normalized to bare base64. File
  parts whose `file_id` is an http(s) URL are treated as remote files: this is
  how Anthropic URL document sources arrive after decoding. Other `file_id`
  values are looked up through the provider files API and must already exist on
  that provider; there is no upload proxy.
- Media and file-id caches are per request only. A routing fallback attempt may
  fetch the same asset again. Request logs keep the original URL, never the
  fetched bytes.
- Tests: `crates/inference-router/tests/media.rs` covers conversion, dedupe,
  disabled passthrough, private-address blocking, size limits and MIME checks.

## Provider stream idle timeout

- `providers.stream_idle_timeout_ms` bounds a streaming response that stops
  sending bytes. `NULL` inherits `INFERENCE_STREAM_IDLE_TIMEOUT_SECS` (default
  300 s), `0` disables the deadline for that provider and a positive value is
  milliseconds. The REST/MCP field is `stream_idle_timeout_ms`;
  `clear_stream_idle_timeout` resets it to the host default.
- Enforcement lives in the provider clients (`client/idle.rs` wraps
  `response.bytes_stream()` in `OpenAiSseStream` and `NdjsonStream`). The timer
  resets on any received chunk, including SSE comments, so provider keepalives
  do not trip it. Expiry returns `ApiError::timeout` (504) and finalizes the
  request.
- The reqwest total `timeout_ms` still caps the whole response body; a long
  generation with continuous tokens needs that raised separately.
- `ProviderConfig.stream_idle_timeout_ms` is the resolved value: library hosts
  get `None` from `ProviderConfig::new` and can opt in with
  `with_stream_idle_timeout_ms`. `load_catalog` resolves the database NULL
  against the host default, and `ReloadableEngine` keeps the default across
  catalog reloads.
- Tests: `crates/inference-router/tests/stream_idle.rs` covers an OpenAI SSE
  stall, an Ollama NDJSON stall and chunks resetting the deadline.

## Batch

- Wire contract is OpenAI file batches. JSONL item:
  `{custom_id, method, url, body}`.
- Supported `url`: `/v1/chat/completions`, `/v1/messages`, `/v1/embeddings`,
  `/v1/systemone` (and `/api/v1/*` aliases).
- A SystemOne batch item's `response.body` goes through
  `systemone::response_json`, not raw `DecisionResponse` serialization, so the
  `{input_tokens, output_tokens}` usage shape is preserved.
- Files and output are DB BLOBs. Both backends use the 64 MB cap; no object
  store yet. `INFERENCE_FILES_MAX_BODY_BYTES` controls only the HTTP upload cap
  and does not raise the store cap.
- Worker claims 8 items, runs them through `InferenceService`, retries retryable
  errors twice with backoff, then fails the item.
- Output JSONL is materialized on completion; errors are inline.
- Cancellation flips `cancel_requested`; pending items are not claimed and the
  job finalizes as cancelled.
- **Gap:** there is no lease/reaper. A process crash while an item is `running`
  leaves it stuck until manually reset. Do not describe the queue as
  exactly-once.

## UI and auth

- Topcoat 0.12 owns pages, sessions, cookies and assets. The axum inference
  router is mounted with `TowerRoute`.
- UI route map: `/` dashboard, `/models` catalog, `/routing` admin
  providers/models/deployments, `/routing/models/edit`, `/routing/deployments/edit`,
  `/users`, `/tokens`, `/requests`, `/requests/{id}`, `/batches`, `/settings`,
  plus login/bootstrap routes. The old `/providers` and `/models/edit` routes do
  not exist; there are no compatibility redirects.
- UI style: `styles.css` holds a neutral, refinery-inspired token set (light
  `:root`, dark `.dark`). Dark is the default; `layout.rs` applies the stored
  choice before first paint and the sidebar/mobile menu toggle persists it under
  `inference-router-theme`. Use tokens (`bg-card`, `text-muted-foreground`,
  `border-border`, `bg-sidebar`, ...), never raw colors, in markup.
- Shared UI pieces live in `src/ui/components.rs` (`card`, `page_header`,
  `stat_card`, `badge`, `button`, `modal`, `table*`, `empty_state`, `progress`).
  Pages should use these instead of the old `oc-table`/`btn btn-*`/`page-title`
  classes. `src/ui/layout.rs` owns the sidebar, header, theme toggle and auth
  shell; admin-only nav entries are hidden for non-admins. The sidebar splits
  the user workspace from the admin Administration/Configuration groups.
- Icons come from the staged feather set (`src/ui/icons.rs`); the `<script>`
  block in `layout.rs` provides delegated `data-copy`, `data-confirm`, `data-open`
  (opens a target `<dialog>` or `<details>`), `data-dialog-close`,
  `data-dialog-auto-open`, mobile-menu outside-click and toast behaviour. Do not
  add inline `onclick` handlers for those.
- Topcoat features `icon-iconify` and `font-fontsource` are enabled. `build.rs`
  stages feather; `topcoat asset bundle` also downloads the bundled Geist faces.
  The first build therefore needs network access.
- Explicit `#[route(GET "/...")]` and `#[page("/")]` paths are **not** discovered
  by `module_router!()`; register them in `ui::router_with_assets`.
- A `#[layout("/")]` declared in a submodule resolves to that module's URL
  prefix (for example `/layout`), not `/`. `ui::router_with_assets` registers
  `layout::shell` explicitly with `.layout(layout::shell)`.
- `topcoat::font::link` needs the font route and resolver registered on the
  router; `router_with_assets` calls `.font(GEIST)` for that. Adding a second
  font means adding another `.font(...)` call.
- Layouts wrap pages only. A `#[route]` handler bypasses the shell, so it must
  never render page markup: answer with `#[page(METHOD "path")]` (registered
  with `.page(...)`) whenever the response is HTML, and use `#[route]` only for
  redirects, downloads and JSON. There is no `render_html` helper.
- A form POST that must display its result — a one-time token secret or a
  validation error — rewrites to the GET page instead of redirecting:
  `Err(rewrite(path, Body::empty()).method(Method::GET).with(FlashValue).into())`,
  then the page reads `try_context::<FlashValue>(cx)`. This keeps the layout,
  avoids the POST-resubmit prompt and cannot mint a duplicate token on reload.
- Create flows render a native `<dialog>` through `components::modal`. A create
  handler that must show an error rewrites to its page with a flash error
  struct; the page passes `auto_open: true` for the matching modal and renders
  the message inside it. In `view!`, boolean data attributes still need a value
  (`data-dialog-close="true"`); bare attributes fail to parse.
- Browser form POST handlers must finish with `see_other` (HTTP 303) or an
  internal `rewrite`, never `topcoat::router::error::redirect`. `redirect` is a
  307: browsers replay the POST body against the target, which yields bogus
  `invalid form value: missing field ...` errors and can duplicate writes when
  the target is another create handler. `SeeOther` also works for GET
  navigation, so use it for every UI redirect.
- Router errors do not inherit a layout. `layout::shell` wraps the page slot in
  `error_boundary` for page failures, the `ui::error::branded` layer rewrites
  route failures to `/error`, and `not_found!("/")` routes unknown URLs through
  the shell. Both use `ui::error::error_details`, which brands
  400/401/403/404/405/413/429/503/500 responses and rethrows redirect/rewrite
  errors. Client-safe validation uses `page_error` (400), management errors use
  `manage_error` so their status survives, and 5xx details stay out of the
  response.
- Topcoat assets must be staged next to the binary:
  `topcoat asset bundle --package inference-server`.
- The dashboard is scoped to the signed-in user, admins included, matching
  `/requests`. Its top-model bars use `usage_summary` with a user filter; there
  is no charting dependency. The Catalog card is admin-only and gateway-wide.
  `ui/mod.rs` holds `relative`, `thousands`, `compact` and `money` formatting
  helpers.
- User scoping lives in the `Store` contract: `dashboard_stats(Some(user_id))`,
  `recent_requests(Some(user_id), limit)` and
  `usage_summary(..., Some(user_id))`. The management API status and usage
  endpoints pass `None` for gateway-wide totals; keep that distinction when
  adding callers. Both Postgres and Turso implement the filters.
- UI management actions audit to `audit_log`; provider/model/token/user writes
  go through `ControlPlane`, the same path as REST and MCP. This includes
  changing an existing token's logging mode from the Tokens page.
- The Tokens page renders a per-row logging selector for active tokens and a
  badge for revoked/expired ones. `POST /tokens/logging` calls
  `ControlPlane::update_api_token_logging` and audits `token.logging_updated`.
- `/models` is the read-only catalog for every signed-in user and lists enabled
  virtual models only. Providers, models and deployments are managed on the
  admin-only `/routing` page. The admin page has provider, virtual-model and
  deployment sections with their create modals; editing stays on dedicated
  pages. The provider table has an inline stream-idle field
  (`POST /routing/providers/stream-idle-timeout`): blank restores the host
  default, `0` disables and a positive value is milliseconds. The add-provider
  modal carries the same field.
- Models and deployments are edited on dedicated pages:
  `/routing/models/edit?model=...` and
  `/routing/deployments/edit?id=...`. The model id is a query parameter because
  ids may contain `/`. Both are explicit `#[page]` paths and must stay
  registered in `ui::router_with_assets`. The pages host delete as well; a model
  with deployments cannot be deleted. Model and deployment tables have per-row
  enable/disable toggles. The edit forms cover name, context/completion limits,
  capabilities, status and the model routing policy; description, pricing,
  supported parameters and deployment pricing remain REST/MCP-only so the UI
  never silently rewrites them.
- `/users` is the admin user manager. It lists local accounts, changes roles and
  enables/disables accounts through `ControlPlane::update_user`; the last active
  administrator cannot be demoted or disabled, and self-changes are rejected in
  the UI. Accounts are created by OIDC sign-in or bootstrap links, not from this
  page.
- `/requests` always filters by the signed-in user, admins included. Rows link
  to `GET /requests/{request_id}`, which is owner-only (404 otherwise) and shows
  metadata plus captured request/response bodies. Global request metadata stays
  available to admins through `GET /manage/v1/requests`. Do not add an
  admin-wide request browser to the UI without revisiting this rule.
- The requests table is a Topcoat `live!` region: it emits the current snapshot
  on the HTTP render, then re-renders over the runtime WebSocket after every
  `LiveRequests` start/finish event. Running rows come from `LiveRequests`; the
  finished rows are the same 200-row `request_logs` window. The elapsed timer is
  client-side (`data-elapsed-since` in `layout.rs`), so no per-second server
  render; the script replaces that element's text, so keep such elements empty
  inside. `live.rs` drops tokens with `log_mode=off` and keeps the registry in
  memory only, which is why live rows only reflect requests handled by this
  process (the project is single-instance). A restart starts with an empty
  registry; the service's cancellation guard reports a 499 finish when a
  handler or task is dropped, so abandoned calls do not leave rows behind.
- Live updates depend on `RuntimeLayer` in `ui::router_with_assets` and
  `topcoat::runtime::script()` in the layout. Removing the script leaves
  `/requests` as a static snapshot with a `connecting` badge; `RuntimeLayer`
  must stay registered because the script panics without its `RuntimeSetup`.
  `ApiObserver::on_start` fires after validation and before the engine call, so
  authentication and protocol failures never appear as running rows; they still
  show as finished errors when `on_finish` writes the log. Keep `on_start` cheap
  because the service awaits it.
- Management tokens are created on the Settings page or with
  `inference-server admin management-token create|list|revoke`. With Turso,
  stop the server before running a write CLI command (exclusive file lock).
- Sessions are opaque server-side hashes stored in the selected database.
- OIDC is authorization code + PKCE. Access-token verification uses a cached
  JWKS, issuer and `aud` (client id by default). The interactive token
  exchange/ID-token path still needs an integration test against HomeID or
  Keycloak.
- Bootstrap links are single-use, expire in 30 minutes and are printed by
  `inference-server admin bootstrap --email ...`.
- MCP is stateless (`legacy_session_mode=false`). Every request authenticates;
  auth is injected into `Parts` and read by tool handlers. Protected-resource
  metadata is public at `/.well-known/oauth-protected-resource[/mcp]`.
- HomeID has no dynamic client registration or client-id metadata documents.
  MCP clients that require automatic OAuth registration will not complete the
  flow; use a manually registered client or a management token. A local OAuth
  proxy is future work.

## Build, test, deploy

```sh
make db-up          # Postgres on 127.0.0.1:55432
make check
make test           # full workspace; needs Postgres
make test-turso     # library tests + Turso server tests; no Postgres
make clippy
make fmt
make bundle         # topcoat asset bundle
make run            # bundle + Postgres server
make run-turso      # bundle + Turso server
make bootstrap      # one-time admin link
```

Equivalent direct commands:

```sh
DATABASE_URL=postgres://inference:inference@localhost:55432/inference cargo test --workspace
cargo test -p inference-server --test manage   # management API + MCP
cargo test -p inference-server --test turso
cargo clippy --workspace --all-targets -- -D warnings
cargo fmt --all --check
topcoat asset bundle --package inference-server
```

Docker:

```sh
docker compose up --build                 # Postgres + server on 18080
docker compose --profile turso up --build # server-turso on 18081 + volume
```

The Docker image stages the Topcoat bundle next to the binary and runs as
non-root. Turso data is `/data/router.db` in the `server-turso` profile.

- `.github/workflows/docker-image.yaml` builds `linux/amd64` and `linux/arm64`
  and publishes `ghcr.io/royalcat/inference-router` on `master` and `v*.*.*`
  tags. Pull requests build with `push: false`; `latest` follows `master`.
- The builder always runs on `$BUILDPLATFORM`; `tonistiigi/xx` cross-compiles
  the Rust and C code for `$TARGETPLATFORM`. QEMU only runs the runtime stage's
  `apt-get`, never the build. The target triple, linker and `CC`/`CXX`/`AR` are
  pinned in `.cargo/config.toml` because `topcoat asset bundle` runs its own
  `cargo build`.
- Keep `topcoat-cli` in the Dockerfile at the `topcoat` crate version (0.12.1).
  The CLI builds the binary and writes the bundle; do not add a second
  `cargo build` afterwards or the embedded asset IDs can stop matching.
- The dependency warm layer copies only manifests and stub sources. Add any new
  workspace member to that COPY/stub list, or its dependencies rebuild on every
  source change. `COPY` preserves host mtimes, so the `touch` step after the
  real source copy is required; without it Cargo can reuse the empty stub rlibs.
- `PKG_CONFIG_LIBDIR` contains only the target multiarch directory so host `.pc`
  files cannot leak into the cross link.
- amd64 and arm64 are the supported image platforms. riscv64 is not built:
  `aws-lc-sys` has no pregenerated bindings there (it would need `bindgen`) and
  `ring` support is unverified.
- `docker build .` remains supported and builds the host platform.

## Security

- API tokens: `sk-ir-...`, SHA-256 hash at rest, prefix displayed, shown once.
- Management tokens: `sk-mg-...`, SHA-256 hash at rest, `manage:read` /
  `manage:write`, expiry and revocation, shown once. They are separate from
  inference tokens and only work on `/manage/v1` and `/mcp`.
- OIDC bearer access tokens: issuer/JWKS/audience validation; ID tokens are
  rejected. A user without an `oidc_link` is resolved through userinfo and must
  already be an administrator to use management surfaces.
- Provider credentials: ChaCha20-Poly1305 envelope with a master key.
- Log modes: `off`, `metadata`, `bodies`; data URLs and strings over 64 KiB are
  redacted before storage. Streaming bodies are stored as the canonical
  aggregated response, including reasoning and tool calls.
- Request body limits: `INFERENCE_MAX_BODY_BYTES` (32 MiB default) globally,
  `INFERENCE_FILES_MAX_BODY_BYTES` for `/v1/files`; management API 2 MiB; MCP
  4 MiB (rmcp default). Do not reintroduce the old SystemOne 96 MiB claim; the
  SystemOne route uses the global cap today.
- Provider media inlining fetches caller-supplied URLs. The fetch client has no
  provider credentials, blocks loopback/private/link-local addresses unless
  `INFERENCE_MEDIA_FETCH_ALLOW_PRIVATE=true`, and validates every redirect hop.
  Provider credentials are used only for `/files/{id}/content` on that
  provider's own base URL.
- Do not log raw tokens, provider keys, OIDC secrets or full media bodies.

## Known gaps / next work

- Batch worker lease/reaper for crashed `running` items.
- Anthropic router-side provider client (hosting dialect is done).
- OIDC full-flow integration test against a real IdP.
- OpenAI Responses API.
- Native Ollama tool-call ID fidelity and mid-stream error surfacing.
- A downstream that stops reading is never polled, so neither the provider idle
  deadline nor the reqwest total timeout can fire; only a disconnect or restart
  clears such a live entry. This is the remaining live-row leak path.
- Native Ollama: default `:latest` tag resolution, prompt-less "load model"
  semantics, and embed timing metrics are not implemented.
- SystemOne request-envelope validation (required `model`/`state`, nonempty
  `questions`) is left to the engine; the transport is permissive.
- Ollama's `/v1/systemone` error envelope (`{"error": ...}`) and TypeSafe's
  `{"detail": ...}` are not both supported; the current endpoint follows TypeSafe.
- Media fetch DNS rebinding: the pre-fetch resolution check is not pinned to the
  connection; a filtering DNS resolver would make the SSRF guard airtight.
- Persistent media cache for provider inlining (currently per request only) and a
  provider file upload proxy for `file_id` references.
- Turso cloud sync and object storage for large batches.
- Adoption of `inference-api` in `rocket-inference` (replace duplicated server
  route plumbing and verify OpenAI/Ollama/SystemOne parity).
- MCP OAuth proxy / dynamic client registration so browser MCP clients can
  authenticate with HomeID without manual client setup.
- Per-scope hiding of MCP write tools for read-only tokens (calls are already
  rejected; `tools/list` currently shows all tools).
- License: MIT.
