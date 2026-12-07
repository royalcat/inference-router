-- Per-provider media conversion: fetch remote media and send base64 upstream.
alter table providers add column inline_media integer not null default 0;
