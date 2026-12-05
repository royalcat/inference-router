# ADR 0004: HTTP gateway scope and OpenRouter reference

## Status

Accepted. The management-API clause is superseded by
[ADR 0005](0005-management-api-and-mcp.md); the inference scope is unchanged.

## Decision

- `inference-server` is a pure HTTP gateway. It does not link model runtimes.
- The library still supports in-process engines for inference projects; that is
  a library capability, not a server feature.
- OpenRouter is the reference for the inference wire surface: chat, models,
  embeddings, usage/cost, provider preferences, error shape and `/api/v1`
  aliases.
- Management is UI-first. No public management JSON API in the first scope.
  Management actions call the same service layer a future API will wrap.
- OpenRouter management endpoints (`/credits`, `/key`, etc.) are out of scope.

## Consequences

- The server image is small and architecture-independent.
- A deployment is always an HTTP provider (OpenAI-compatible, Anthropic,
  SystemOne).
- A later management API is additive, not a rewrite.
