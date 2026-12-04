# ADR 0005: Topcoat UI with an axum inference router

## Status

Accepted.

## Decision

Use Topcoat 0.12 for the web UI and mount the `inference-api-axum` router inside
it using Topcoat's `tower` feature and `TowerRoute`.

- One listener, one auth boundary.
- Topcoat owns pages, sessions, CSRF and assets.
- axum owns the inference API and its SSE transport.
- Compression is disabled for SSE routes; proxy buffering must be off.

## Consequences

- The UI and API share a process and a database.
- The axum router remains independently usable by inference projects.
- The Topcoat asset bundle must be staged next to the binary.
