# ADR 0007: Development-stage, single-instance deployment

## Status

Accepted.

## Context

The project is still changing quickly and runs as a single instance that is
updated in place: the new binary replaces the old one, and the database,
configuration and wire surface move with it. There is no rolling upgrade, no
mixed-version fleet, and no external consumer that must keep working against an
older contract.

Carrying compatibility code for every past shape slows down exactly the changes
this stage needs. Most of that "compatibility" would protect deployments that do
not exist.

## Decision

- Treat the project as pre-1.0 development software running on one instance with
  immediate in-place updates.
- Keep backward compatibility only where a current contract needs it: the
  OpenAI/OpenRouter, Anthropic and native Ollama wire surfaces, the management
  API/MCP contract, and public `inference-api` items that an active consumer
  compiles against.
- Prefer one-time fixes: change the code, storage schema, configuration or API
  and update every caller in the same change.
- Do not add compatibility shims, legacy aliases, dual-read/write paths,
  deprecation layers or versioned fallbacks for earlier deployments.
- Breaking stored data is acceptable when the instance can be migrated or reset
  in place. Document the required operator step instead of preserving the old
  shape indefinitely.
- Remove obsolete compatibility code when touching it.

## Consequences

- The codebase stays smaller and changes land in one step.
- Upgrades are "stop, replace, start"; a schema or configuration change may need
  a one-off operator action.
- Anything that must stay stable for clients is an explicit promise in
  `docs/compatibility.md`, not an accident of leftover code.
- Revisit this ADR when the project runs multiple instances, needs rolling
  upgrades, or gains external consumers that cannot update in step.
