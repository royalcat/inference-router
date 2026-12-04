# Compatibility matrix

The inference surface follows OpenAI/OpenRouter where those APIs exist. Anthropic
Messages is a first-class adapter. Management is UI-only in this scope.

| Surface | Route | Status | Notes |
|---|---|---|---|
| OpenAI models | `GET /v1/models` | Done | Minimal OpenAI projection |
| OpenRouter models | `GET /api/v1/models` | Done | Rich model cards |
| OpenAI chat | `POST /v1/chat/completions` | Done | Non-stream and SSE |
| OpenRouter chat | `POST /api/v1/chat/completions` | Done | Aliases, provider preferences parsed |
| OpenAI embeddings | `POST /v1/embeddings` | Done | String, list and token inputs |
| Anthropic Messages | `POST /v1/messages` | Done | Non-stream and SSE; `x-api-key` or bearer |
| SystemOne decisions | `POST /v1/systemone` | Done | Envelope and `{"detail"}` errors |
| Batch files | `POST /v1/files` | Done | Multipart `file` + `purpose` |
| Batch jobs | `POST /v1/batches` | Done | OpenAI JSONL items; `/v1/chat/completions`, `/v1/messages`, `/v1/embeddings`, `/v1/systemone` |
| Batch status/cancel | `GET/POST /v1/batches/...` | Done | Postgres queue |
| Batch output | `GET /v1/files/{id}/content` | Done | Materialized JSONL |
| Image attachments | Chat/messages | Done | OpenAI `image_url`, Anthropic image blocks |
| Video attachments | Chat | Extension | Canonical `video_url`; only video-capable deployments |
| Tools | Chat/messages | Done | Request/response mapping; streaming tool calls basic |
| OpenAI Responses | `/v1/responses` | Not implemented | Future |
| OpenAI audio/images | — | Not implemented | Out of scope |
| Native Ollama | `/api/*` | Not implemented | Use Ollama's OpenAI-compatible `/v1` |
| Management API | — | Not exposed | Topcoat UI only |
| OpenRouter credits/key | — | Not exposed | Management UI only |
| OpenRouter generation | `/api/v1/generation` | Not implemented | Future |

## Known fidelity limits

- Streaming request body logs reconstruct text only; tool-call and reasoning
  deltas are not reassembled.
- Anthropic `stop_sequence` is not carried in the canonical response.
- Tool-call streaming is sequential; interleaved indices are not reopened.
- The server does not implement OpenAI Batch file expiry or object storage; files
  live in Postgres with a 64 MB cap.
- Batch workers are at-least-once with bounded retries; there is no item lease
  reaper yet.
