-- OIDC authorization state. Rows are short-lived and single-use.
create table if not exists oidc_states (
    state text primary key,
    nonce text not null,
    pkce_verifier text not null,
    redirect_to text,
    created_at timestamptz not null default now(),
    expires_at timestamptz not null
);
create index if not exists oidc_states_expires_idx on oidc_states (expires_at);
