-- Initial inference-router schema. Postgres only.

create table if not exists users (
    id uuid primary key,
    email text not null unique,
    name text not null default '',
    role text not null default 'user' check (role in ('admin', 'user')),
    disabled boolean not null default false,
    created_at timestamptz not null default now(),
    last_login_at timestamptz
);

create table if not exists sessions (
    id text primary key,
    user_id uuid not null references users(id) on delete cascade,
    created_at timestamptz not null default now(),
    expires_at timestamptz not null,
    last_seen_at timestamptz not null default now(),
    user_agent text,
    ip text
);
create index if not exists sessions_user_idx on sessions (user_id);
create index if not exists sessions_expires_idx on sessions (expires_at);

create table if not exists oidc_links (
    issuer text not null,
    subject text not null,
    user_id uuid not null references users(id) on delete cascade,
    email text,
    created_at timestamptz not null default now(),
    primary key (issuer, subject)
);
create index if not exists oidc_links_user_idx on oidc_links (user_id);

create table if not exists api_tokens (
    id uuid primary key,
    user_id uuid not null references users(id) on delete cascade,
    name text not null,
    prefix text not null unique,
    hash bytea not null unique,
    scopes text[] not null default '{}',
    allowed_models text[],
    log_mode text not null default 'metadata'
        check (log_mode in ('off', 'metadata', 'bodies')),
    sample_rate double precision not null default 1.0
        check (sample_rate >= 0.0 and sample_rate <= 1.0),
    expires_at timestamptz,
    last_used_at timestamptz,
    created_at timestamptz not null default now(),
    revoked_at timestamptz
);
create index if not exists api_tokens_user_idx on api_tokens (user_id);
create index if not exists api_tokens_hash_idx on api_tokens (hash);

create table if not exists providers (
    id uuid primary key,
    name text not null,
    kind text not null check (kind in ('openai', 'anthropic', 'systemone')),
    base_url text not null,
    api_key_ciphertext bytea,
    headers jsonb not null default '{}'::jsonb,
    timeout_ms integer,
    enabled boolean not null default true,
    created_at timestamptz not null default now(),
    updated_at timestamptz not null default now()
);

create table if not exists virtual_models (
    id text primary key,
    name text not null,
    description text,
    context_length integer,
    max_completion_tokens integer,
    pricing jsonb,
    capabilities jsonb not null default '{}'::jsonb,
    supported_parameters text[] not null default '{}',
    policy jsonb not null default '{}'::jsonb,
    enabled boolean not null default true,
    created_at timestamptz not null default now(),
    updated_at timestamptz not null default now()
);

create table if not exists deployments (
    id uuid primary key,
    model_id text not null references virtual_models(id) on delete cascade,
    provider_id uuid not null references providers(id) on delete cascade,
    upstream_model text not null,
    weight integer not null default 1,
    priority integer not null default 0,
    capabilities jsonb not null default '{}'::jsonb,
    pricing jsonb,
    timeout_ms integer,
    enabled boolean not null default true,
    created_at timestamptz not null default now(),
    updated_at timestamptz not null default now()
);
create index if not exists deployments_model_idx on deployments (model_id);
create index if not exists deployments_provider_idx on deployments (provider_id);

create table if not exists request_logs (
    id uuid primary key,
    request_id text not null,
    user_id uuid,
    token_id uuid,
    model text not null,
    provider text,
    deployment_id uuid,
    operation text not null,
    status integer not null,
    error_kind text,
    error_message text,
    latency_ms integer not null default 0,
    first_token_ms integer,
    prompt_tokens integer not null default 0,
    completion_tokens integer not null default 0,
    total_tokens integer not null default 0,
    cost numeric(18, 8),
    cancelled boolean not null default false,
    request_body jsonb,
    response_body jsonb,
    created_at timestamptz not null default now()
);
create index if not exists request_logs_token_idx on request_logs (token_id, created_at desc);
create index if not exists request_logs_user_idx on request_logs (user_id, created_at desc);
create index if not exists request_logs_created_idx on request_logs (created_at);

create table if not exists usage_buckets (
    bucket timestamptz not null,
    token_id uuid not null,
    user_id uuid not null,
    model text not null,
    requests bigint not null default 0,
    errors bigint not null default 0,
    prompt_tokens bigint not null default 0,
    completion_tokens bigint not null default 0,
    cost numeric(18, 8) not null default 0,
    latency_sum_ms bigint not null default 0,
    first_token_sum_ms bigint not null default 0,
    primary key (token_id, model, bucket)
);
create index if not exists usage_buckets_user_idx on usage_buckets (user_id, bucket desc);

create table if not exists batch_files (
    id uuid primary key,
    user_id uuid not null,
    token_id uuid not null,
    filename text not null,
    purpose text not null default 'batch',
    bytes bigint not null,
    content bytea not null,
    created_at timestamptz not null default now(),
    expires_at timestamptz
);
create index if not exists batch_files_user_idx on batch_files (user_id, created_at desc);

create table if not exists batch_jobs (
    id uuid primary key,
    user_id uuid not null,
    token_id uuid not null,
    input_file_id uuid not null references batch_files(id),
    endpoint text not null,
    completion_window text not null default '24h',
    status text not null default 'validating'
        check (status in ('validating', 'failed', 'in_progress', 'finalizing', 'completed', 'expired', 'cancelling', 'cancelled')),
    output_file_id uuid references batch_files(id),
    error_file_id uuid references batch_files(id),
    request_counts jsonb not null default '{"total":0,"completed":0,"failed":0}'::jsonb,
    metadata jsonb,
    cancel_requested boolean not null default false,
    created_at timestamptz not null default now(),
    started_at timestamptz,
    completed_at timestamptz
);
create index if not exists batch_jobs_user_idx on batch_jobs (user_id, created_at desc);
create index if not exists batch_jobs_status_idx on batch_jobs (status);

create table if not exists batch_items (
    id uuid primary key,
    batch_id uuid not null references batch_jobs(id) on delete cascade,
    custom_id text not null,
    method text not null default 'POST',
    url text not null,
    body jsonb not null,
    state text not null default 'pending'
        check (state in ('pending', 'running', 'completed', 'failed', 'cancelled')),
    attempts integer not null default 0,
    next_attempt_at timestamptz not null default now(),
    response jsonb,
    error jsonb,
    usage jsonb,
    created_at timestamptz not null default now(),
    updated_at timestamptz not null default now(),
    unique (batch_id, custom_id)
);
create index if not exists batch_items_claim_idx on batch_items (state, next_attempt_at);
create index if not exists batch_items_batch_idx on batch_items (batch_id, state);

create table if not exists settings (
    key text primary key,
    value jsonb not null,
    updated_at timestamptz not null default now()
);

create table if not exists audit_log (
    id uuid primary key,
    actor_user_id uuid,
    action text not null,
    target text,
    detail jsonb,
    created_at timestamptz not null default now()
);
create index if not exists audit_log_created_idx on audit_log (created_at desc);
