# ADR 0003: Postgres only

## Status

Superseded by [ADR 0006](0006-turso-backend.md). Kept as historical context.

## Decision

Use Postgres as the only persistence backend. No SQLite fallback.

- `sqlx` with runtime queries and embedded migrations.
- JSONB for flexible metadata, `bytea` for batch files, `FOR UPDATE SKIP LOCKED`
  for the batch queue.
- Development and CI use the Postgres service from `docker-compose.yml`.
- Sessions, token hashes, request logs and usage rollups live in Postgres.

## Consequences

- The server is not a zero-dependency single binary; it needs a database.
- Tests that touch persistence need `DATABASE_URL`.
- The schema is portable to a managed Postgres deployment.
