# ADR 0006: Postgres and in-process Turso

## Status

Accepted. Supersedes ADR 0003.

## Decision

Support two storage backends behind one `Store` contract:

- Postgres via `sqlx` for multi-instance/production deployments.
- The in-process `turso` 0.9 engine for a single appliance or local file.

`DATABASE_URL` selects the backend (`postgres://` or `turso:...`/`file:...`);
`INFERENCE_DB_BACKEND` is an optional override. Postgres remains the
recommended production backend.

All persistence goes through `crates/inference-server/src/store/`; SQL does not
leave that module tree. Postgres migrations live in `migrations/postgres/`,
Turso migrations in `migrations/turso/`.

Turso uses SQLite-compatible SQL with integer timestamps, TEXT JSON and BLOB
payloads. Batch claims use `BEGIN IMMEDIATE` instead of `FOR UPDATE SKIP
LOCKED`. Cloud sync and Turso authentication tokens are out of scope; this is
the local in-process engine only.

## Consequences

- Two schemas and two SQL implementations must stay aligned; the store
  conformance suite is the guard.
- Turso is pinned to `=0.9.0-pre.8` because it is a pre-release engine.
- Postgres remains the safer choice for multiple server instances.
