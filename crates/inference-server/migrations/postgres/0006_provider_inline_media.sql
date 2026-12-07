-- Per-provider media conversion: fetch remote media and send base64 upstream.
alter table providers add column if not exists inline_media boolean not null default false;
