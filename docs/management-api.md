# Management API and MCP

The control plane is exposed to automation at `/manage/v1` (JSON) and `/mcp`
(Streamable HTTP MCP). Both are admin-only. They do not replace the inference
surface at `/v1`, `/api/v1`, `/api` and the native Ollama routes.

## Authentication

Send one of these in `Authorization: Bearer ...`:

- `sk-mg-...` management token, created on the Settings page or with
  `inference-server admin management-token create`;
- an OIDC **access token**. ID tokens are rejected. The issuer, signature and
  audience (`INFERENCE_OIDC_AUDIENCE`, default the OIDC client id) are checked.

The local user must have the `admin` role and must not be disabled. Management
tokens also need `manage:read` for reads and `manage:write` for mutations.
Session cookies are not accepted. An OIDC access token resolves to a local user
through `oidc_links`; a first-time API user is resolved via userinfo, so the
token needs the `email` scope or the user must have signed in to the UI once.

`401` responses include `WWW-Authenticate: Bearer`; `/mcp` also points at the
protected-resource metadata.

## Endpoints

All paths are relative to `/manage/v1`.

| Group | Endpoints |
|---|---|
| System | `GET /status`, `POST /catalog/reload` |
| Providers | `GET/POST /providers`, `GET/PATCH/DELETE /providers/{id}` |
| Models | `GET/POST /models`, `GET/PATCH/DELETE /models/{*id}` |
| Deployments | `GET/POST /deployments`, `GET/PATCH/DELETE /deployments/{id}` |
| API tokens | `GET/POST /tokens`, `PATCH /tokens/{id}`, `POST /tokens/{id}/revoke` |
| Management tokens | `GET/POST /management-tokens`, `POST /management-tokens/{id}/revoke` |
| Users | `GET /users`, `PATCH /users/{id}` |
| Observability | `GET /requests`, `GET /usage`, `GET /audit` |
| Batches | `GET /batches`, `GET /batches/{id}`, `POST /batches/{id}/cancel` |

`PATCH /tokens/{id}` currently accepts `log_mode` (`off`, `metadata` or
`bodies`); the change applies to subsequent requests and leaves existing logs
in place.

`GET /tokens` and the MCP `list_api_tokens` tool omit inference tokens revoked
12 hours ago or earlier. The records and their usage history remain stored; the
`/tokens` page offers a "Show revoked" toggle for the user-facing view.

Model ids may contain `/`; percent-encode the id (`rocket%2Fgemma`) or use the
wildcard path as-is. List endpoints accept `limit` and `offset` (maximum 200).

Responses use `{"data": ...}`. A write that committed but could not rebuild the
live catalog adds:

```json
{"data": {...}, "meta": {"catalog_reload": "failed", "error": "..."}}
```

Errors use the OpenAI-shaped envelope:

```json
{"message": "...", "type": "invalid_request_error", "param": null, "code": "invalid_request"}
```

Token creation returns the plaintext once:

```json
{"data": {...}, "token": "sk-mg-...", "warning": "this token is shown once"}
```

## Common calls

```sh
BASE=http://127.0.0.1:8080
TOKEN=sk-mg-...

curl "$BASE/manage/v1/status" -H "Authorization: Bearer $TOKEN"
curl "$BASE/manage/v1/providers" -H "Authorization: Bearer $TOKEN"

curl "$BASE/manage/v1/providers" \
  -H "Authorization: Bearer $TOKEN" \
  -H "Content-Type: application/json" \
  -d '{"name":"rocket","kind":"openai","base_url":"http://127.0.0.1:8383/v1","inline_media":true,"stream_idle_timeout_ms":600000}'

curl "$BASE/manage/v1/models" \
  -H "Authorization: Bearer $TOKEN" \
  -H "Content-Type: application/json" \
  -d '{"id":"rocket/gemma","name":"Gemma","capabilities":{"chat":true,"streaming":true}}'

curl "$BASE/manage/v1/deployments" \
  -H "Authorization: Bearer $TOKEN" \
  -H "Content-Type: application/json" \
  -d '{"model_id":"rocket/gemma","provider_id":"<uuid>","upstream_model":"gemma-2"}'
```

Provider and model deletion returns `409` while deployments still reference the
resource. The last active administrator cannot be demoted or disabled. Provider
API keys are encrypted at rest and are never returned; list responses expose
only `has_api_key`. Providers expose `inline_media`: when true, the gateway
fetches remote media and provider file ids and sends base64 upstream.

Providers also expose `stream_idle_timeout_ms`, the per-provider deadline for a
streaming response that stops sending data. On create, omit it to inherit
`INFERENCE_STREAM_IDLE_TIMEOUT_SECS` (default 300 s). On update, omit it to keep
the current value, send `0` to disable the deadline for that provider, a
positive number of milliseconds to override it, or `clear_stream_idle_timeout:
true` to restore the host default. The same fields are on the `create_provider`
and `update_provider` MCP tools.

## MCP

Endpoint: `POST /mcp` with `Accept: application/json, text/event-stream` and
`Content-Type: application/json`. The transport is stateless.

Protected-resource metadata:

- `GET /.well-known/oauth-protected-resource`
- `GET /.well-known/oauth-protected-resource/mcp`

Tools:

```text
get_status, reload_catalog
list_providers, create_provider, update_provider, delete_provider
list_models, create_model, update_model, delete_model
list_deployments, create_deployment, update_deployment, delete_deployment
list_api_tokens, create_api_token, set_api_token_logging, revoke_api_token
list_management_tokens
list_users, update_user
list_requests, get_usage, list_audit
list_batches, get_batch, cancel_batch
```

Management-token creation is intentionally not an MCP tool. Use the Settings
page, CLI or REST API for that so an agent cannot mint long-lived credentials.

Example client configuration:

```sh
claude mcp add --transport http inference-router "$BASE/mcp" \
  --header "Authorization: Bearer $TOKEN"
```

HomeID does not implement dynamic client registration or client-id metadata
documents. MCP clients that require automatic OAuth registration must be given a
manually registered HomeID client, or use a management token. A local OAuth
proxy is future work.
