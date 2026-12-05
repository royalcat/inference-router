-- Management API and MCP credentials. Separate from inference API tokens.
create table if not exists management_tokens (
    id uuid primary key,
    user_id uuid not null references users(id) on delete cascade,
    name text not null,
    prefix text not null unique,
    hash bytea not null unique,
    scopes text[] not null default '{}',
    expires_at timestamptz,
    last_used_at timestamptz,
    created_at timestamptz not null default now(),
    revoked_at timestamptz
);
create index if not exists management_tokens_user_idx on management_tokens (user_id);
create index if not exists management_tokens_hash_idx on management_tokens (hash);
