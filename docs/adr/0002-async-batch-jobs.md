# ADR 0002: Async batch jobs

## Status

Accepted.

## Decision

Batch is a first-class subsystem, not request coalescing.

- Primary wire contract: OpenAI-compatible file batches: `/v1/files`,
  `/v1/batches`, JSONL items `{custom_id, method, url, body}`.
- One batch may contain chat, messages, embeddings and SystemOne items; the
  item's `url` selects the dialect.
- Postgres is the queue. Workers claim with `FOR UPDATE SKIP LOCKED`.
- Input and output payloads are stored in Postgres `bytea` with a configurable
  size cap (default 64 MB per file).
- Items execute through `InferenceService` so routing, fallback, usage and
  per-token logging behave exactly like live requests.
- Anthropic Message Batches is a later adapter, not part of the first contract.

## Consequences

- The server needs a worker loop and file retention.
- A batch job survives process restarts.
- Large batches are bounded by the file cap until an object store is added.
