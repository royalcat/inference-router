# ADR 0005: Management JSON API and MCP

## Status

Accepted.

## Context

ADR 0004 made the server UI-first and left a management JSON API out of scope.
Automation and agent clients now need the same control-plane operations without
sharing browser sessions or scraping the UI.

## Decision

- Add an admin-only JSON API at `/manage/v1` and a stateless MCP server at
  `/mcp` in `inference-server`.
- Keep the inference wire surface unchanged. Management is not shaped after
  OpenRouter and is not mounted under `/v1`.
- Put validation, encryption, audit and catalog reload in one `ControlPlane`
  service used by the UI, REST and MCP.
- Authenticate with an OIDC **access token** or a dedicated `sk-mg-` management
  token. Management tokens are hashed at rest, scoped `manage:read` /
  `manage:write`, expirable and revocable.
- Require the local `admin` role for every management endpoint and tool.
  Session cookies are not accepted.
- Use rmcp 3.12 Streamable HTTP in stateless mode. Publish RFC 9728
  protected-resource metadata so MCP clients can discover the HomeID issuer.
- Do not expose management-token creation through MCP. It stays in the UI, CLI
  and REST API.

## Consequences

- The UI and automation share one write path, so audit and reload behavior
  cannot drift.
- Inference tokens (`sk-ir-`) and management tokens (`sk-mg-`) are isolated.
- HomeID has no dynamic client registration, so automatic MCP OAuth onboarding
  is incomplete. Manual client registration or a management token is required
  until an OAuth proxy is added.
- A read-only management token can still see write tools in `tools/list`; calls
  are rejected by the server.
