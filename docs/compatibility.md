# Compatibility matrix

The inference surface follows OpenAI/OpenRouter where those APIs exist. Anthropic
Messages is a first-class adapter. Management is a separate admin-only JSON API
and MCP surface; it does not follow OpenRouter.

This matrix is the compatibility promise. Everything not listed here may change
between releases; the project is pre-1.0 and single-instance, so it prefers
one-time fixes over compatibility code. See
[ADR 0007](adr/0007-development-and-single-instance-deployment.md).

| Surface | Route | Status | Notes |
|---|---|---|---|
| OpenAI models | `GET /v1/models` | Done | Minimal OpenAI projection |
| OpenRouter models | `GET /api/v1/models` | Done | Rich model cards |
| OpenAI chat | `POST /v1/chat/completions` | Done | Non-stream and SSE |
| OpenRouter chat | `POST /api/v1/chat/completions` | Done | Aliases, provider preferences parsed |
| OpenAI embeddings | `POST /v1/embeddings` | Done | String, list and token inputs |
| Anthropic Messages | `POST /v1/messages` | Done | Non-stream and SSE; `x-api-key` or bearer |
| SystemOne decisions | `POST /v1/systemone` | Done | Envelope, structured `{"detail"}` errors, `{input_tokens, output_tokens}` usage |
| Batch files | `POST /v1/files` | Done | Multipart `file` + `purpose` |
| Batch jobs | `POST /v1/batches` | Done | OpenAI JSONL items; `/v1/chat/completions`, `/v1/messages`, `/v1/embeddings`, `/v1/systemone` |
| Batch status/cancel | `GET/POST /v1/batches/...` | Done | Postgres queue |
| Batch output | `GET /v1/files/{id}/content` | Done | Materialized JSONL |
| Image attachments | Chat/messages | Done | OpenAI `image_url`, Anthropic image blocks |
| Video attachments | Chat | Extension | Canonical `video_url`; only video-capable deployments |
| Tools | Chat/messages | Done | Request/response mapping; streaming tool calls basic |
| OpenAI Responses | `/v1/responses` | Not implemented | Future |
| OpenAI audio/images | — | Not implemented | Out of scope |
| Native Ollama server | `/api/version`, `/api/tags`, `/api/show`, `/api/chat`, `/api/generate`, `/api/embed`, `/api/embeddings` | Done | NDJSON streaming; `raw`, `num_ctx`, `context` and metrics when the engine supplies them; same API-token auth |
| Ollama upstream provider | `ProviderKind::Ollama` | Done | `/api/chat`, `/api/embed`, `/api/tags`; images base64 only; `options.num_ctx` forwarded; final metrics preserved |
| Provider media inlining | `providers.inline_media` | Done | Opt-in URL-to-base64 conversion for chat, embeddings and decisions; `file_id` via the provider files API |
| Provider stream idle timeout | `providers.stream_idle_timeout_ms` | Done | Per-provider silent-stream deadline; `NULL` inherits `INFERENCE_STREAM_IDLE_TIMEOUT_SECS`, `0` disables |
| Ollama management | `pull`, `create`, `delete`, `push`, `blobs` | Not implemented | 501 by design |
| Management API | `/manage/v1/*` | Done | Admin-only; OIDC access token or `sk-mg-` token |
| Management MCP | `/mcp` | Done | Stateless Streamable HTTP; same admin credentials |
| OpenRouter credits/key | — | Not exposed | Management UI/API only |
| OpenRouter generation | `/api/v1/generation` | Not implemented | Future |

## Known fidelity limits

- Ollama `context` and timing metrics are only returned when the engine reports
  them; the gateway does not fabricate them. `template` and `suffix` are still
  accepted and ignored. `options.num_ctx` is forwarded only to native Ollama
  deployments; providers whose API does not define it ignore it.
- Streaming response body logs store the aggregated canonical response
  (content, reasoning, tool calls, finish reason and usage). Provider reasoning
  aliases such as `reasoning_content` normalize to canonical `reasoning`, and
  vendor delta extras such as `reasoning_details` are forwarded and preserved
  in `Message.extra`.
- Anthropic `/v1/messages` responses do not project reasoning/thinking blocks,
  and native Ollama requests still ignore the top-level `think` field.
- Anthropic `stop_sequence` is not carried in the canonical response.
- Tool-call streaming is sequential; interleaved indices are not reopened.
- The server does not implement OpenAI Batch file expiry or object storage; files
  live in the selected database. Postgres cap is 64 MB; Turso is lower in
  practice because of remote/row limits.
- Turso is the pre-release in-process engine, not Turso Cloud sync.
- Batch workers are at-least-once with bounded retries; there is no item lease
  reaper yet.
