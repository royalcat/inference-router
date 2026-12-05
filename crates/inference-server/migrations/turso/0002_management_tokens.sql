-- Management API and MCP credentials. Separate from inference API tokens.
create table if not exists management_tokens (
    id text primary key,
    user_id text not null,
    name text not null,
    prefix text not null unique,
    hash blob not null unique,
    scopes text not null default '[]',
    expires_at integer,
    last_used_at integer,
    created_at integer not null,
    revoked_at integer
);
create index if not exists management_tokens_user_idx on management_tokens (user_id);
create index if not exists management_tokens_hash_idx on management_tokens (hash);
