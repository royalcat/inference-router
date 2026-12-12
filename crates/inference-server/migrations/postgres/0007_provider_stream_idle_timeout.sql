-- Per-provider stream idle deadline. NULL inherits INFERENCE_STREAM_IDLE_TIMEOUT_SECS,
-- 0 disables the deadline for this provider and a positive value is milliseconds.
alter table providers
    add column if not exists stream_idle_timeout_ms integer;
