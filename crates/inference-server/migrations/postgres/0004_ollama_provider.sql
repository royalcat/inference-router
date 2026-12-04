alter table providers drop constraint if exists providers_kind_check;
alter table providers add constraint providers_kind_check
    check (kind in ('openai', 'anthropic', 'systemone', 'ollama'));
