-- Turso (SQLite-compatible) schema.

create table if not exists schema_migrations (
    version integer primary key,
    applied_at integer not null
);

create table if not exists users (
    id text primary key,
    email text not null unique,
    name text not null default '',
    role text not null default 'user' check (role in ('admin', 'user')),
    disabled integer not null default 0,
    created_at integer not null,
    last_login_at integer
);

create table if not exists sessions (
    id text primary key,
    user_id text not null,
    created_at integer not null,
    expires_at integer not null,
    last_seen_at integer not null,
    user_agent text,
    ip text
);
create index if not exists sessions_user_idx on sessions (user_id);
create index if not exists sessions_expires_idx on sessions (expires_at);

create table if not exists oidc_links (
    issuer text not null,
    subject text not null,
    user_id text not null,
    email text,
    created_at integer not null,
    primary key (issuer, subject)
);
create index if not exists oidc_links_user_idx on oidc_links (user_id);

create table if not exists oidc_states (
    state text primary key,
    nonce text not null,
    pkce_verifier text not null,
    redirect_to text,
    created_at integer not null,
    expires_at integer not null
);
create index if not exists oidc_states_expires_idx on oidc_states (expires_at);

create table if not exists bootstrap_tokens (
    token_hash blob primary key,
    user_id text not null,
    created_at integer not null,
    expires_at integer not null,
    used_at integer
);
create index if not exists bootstrap_tokens_user_idx on bootstrap_tokens (user_id);

create table if not exists api_tokens (
    id text primary key,
    user_id text not null,
    name text not null,
    prefix text not null unique,
    hash blob not null unique,
    scopes text not null default '[]',
    allowed_models text,
    log_mode text not null default 'metadata' check (log_mode in ('off', 'metadata', 'bodies')),
    sample_rate real not null default 1.0,
    expires_at integer,
    last_used_at integer,
    created_at integer not null,
    revoked_at integer
);
create index if not exists api_tokens_user_idx on api_tokens (user_id);
create index if not exists api_tokens_hash_idx on api_tokens (hash);

create table if not exists providers (
    id text primary key,
    name text not null,
    kind text not null check (kind in ('openai', 'anthropic', 'systemone', 'ollama')),
    base_url text not null,
    api_key_ciphertext blob,
    headers text not null default '{}',
    timeout_ms integer,
    enabled integer not null default 1,
    created_at integer not null,
    updated_at integer not null
);

create table if not exists virtual_models (
    id text primary key,
    name text not null,
    description text,
    context_length integer,
    max_completion_tokens integer,
    pricing text,
    capabilities text not null default '{}',
    supported_parameters text not null default '[]',
    policy text not null default '{}',
    enabled integer not null default 1,
    created_at integer not null,
    updated_at integer not null
);

create table if not exists deployments (
    id text primary key,
    model_id text not null,
    provider_id text not null,
    upstream_model text not null,
    weight integer not null default 1,
    priority integer not null default 0,
    capabilities text not null default '{}',
    pricing text,
    timeout_ms integer,
    enabled integer not null default 1,
    created_at integer not null,
    updated_at integer not null
);
create index if not exists deployments_model_idx on deployments (model_id);
create index if not exists deployments_provider_idx on deployments (provider_id);

create table if not exists request_logs (
    id text primary key,
    request_id text not null,
    user_id text,
    token_id text,
    model text not null,
    provider text,
    deployment_id text,
    operation text not null,
    status integer not null,
    error_kind text,
    error_message text,
    latency_ms integer not null default 0,
    first_token_ms integer,
    prompt_tokens integer not null default 0,
    completion_tokens integer not null default 0,
    total_tokens integer not null default 0,
    cost real,
    cancelled integer not null default 0,
    request_body text,
    response_body text,
    created_at integer not null
);
create index if not exists request_logs_token_idx on request_logs (token_id, created_at desc);
create index if not exists request_logs_user_idx on request_logs (user_id, created_at desc);
create index if not exists request_logs_created_idx on request_logs (created_at);

create table if not exists usage_buckets (
    bucket integer not null,
    token_id text not null,
    user_id text not null,
    model text not null,
    requests integer not null default 0,
    errors integer not null default 0,
    prompt_tokens integer not null default 0,
    completion_tokens integer not null default 0,
    cost real not null default 0,
    latency_sum_ms integer not null default 0,
    first_token_sum_ms integer not null default 0,
    primary key (token_id, model, bucket)
);
create index if not exists usage_buckets_user_idx on usage_buckets (user_id, bucket desc);

create table if not exists batch_files (
    id text primary key,
    user_id text not null,
    token_id text not null,
    filename text not null,
    purpose text not null default 'batch',
    bytes integer not null,
    content blob not null,
    created_at integer not null,
    expires_at integer
);
create index if not exists batch_files_user_idx on batch_files (user_id, created_at desc);

create table if not exists batch_jobs (
    id text primary key,
    user_id text not null,
    token_id text not null,
    input_file_id text not null,
    endpoint text not null,
    completion_window text not null default '24h',
    status text not null default 'validating'
        check (status in ('validating', 'failed', 'in_progress', 'finalizing', 'completed', 'expired', 'cancelling', 'cancelled')),
    output_file_id text,
    error_file_id text,
    request_counts text not null default '{"total":0,"completed":0,"failed":0}',
    metadata text,
    cancel_requested integer not null default 0,
    created_at integer not null,
    started_at integer,
    completed_at integer
);
create index if not exists batch_jobs_user_idx on batch_jobs (user_id, created_at desc);
create index if not exists batch_jobs_status_idx on batch_jobs (status);

create table if not exists batch_items (
    id text primary key,
    batch_id text not null,
    custom_id text not null,
    method text not null default 'POST',
    url text not null,
    body text not null,
    state text not null default 'pending'
        check (state in ('pending', 'running', 'completed', 'failed', 'cancelled')),
    attempts integer not null default 0,
    next_attempt_at integer not null,
    response text,
    error text,
    usage text,
    created_at integer not null,
    updated_at integer not null,
    unique (batch_id, custom_id)
);
create index if not exists batch_items_claim_idx on batch_items (state, next_attempt_at);
create index if not exists batch_items_batch_idx on batch_items (batch_id, state);

create table if not exists settings (
    key text primary key,
    value text not null,
    updated_at integer not null
);

create table if not exists audit_log (
    id text primary key,
    actor_user_id text,
    action text not null,
    target text,
    detail text,
    created_at integer not null
);
create index if not exists audit_log_created_idx on audit_log (created_at desc);
