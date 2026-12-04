-- One-time bootstrap links for the first admin or account recovery.
create table if not exists bootstrap_tokens (
    token_hash bytea primary key,
    user_id uuid not null references users(id) on delete cascade,
    created_at timestamptz not null default now(),
    expires_at timestamptz not null,
    used_at timestamptz
);
create index if not exists bootstrap_tokens_user_idx on bootstrap_tokens (user_id);
