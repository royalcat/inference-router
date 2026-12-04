# ADR 0001: Workspace split and canonical contract

## Status

Accepted.

## Decision

Use four crates:

- `inference-api`: canonical types, `Engine`, dialects, service, batch contract.
- `inference-api-axum`: axum adapter.
- `inference-router`: deployments and provider clients.
- `inference-server`: Postgres control plane, Topcoat UI, OIDC, tokens, logs.

Dependencies point only downward. The library never depends on the server.

The canonical request model follows the OpenAI/OpenRouter wire shape because
OpenRouter is the inference API reference. Anthropic and other protocols are
implemented as adapters.

## Consequences

- Inference projects implement one `Engine` adapter instead of HTTP handlers.
- Adding another HTTP framework only requires a new adapter crate.
- Same-dialect passthrough remains possible for unknown vendor fields.
