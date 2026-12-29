SET LOCAL lock_timeout TO '5s';
ALTER TABLE core.dev_access_grants
    ADD COLUMN IF NOT EXISTS link_uncertain_request_id BIGINT REFERENCES core.dev_access_requests (id) ON DELETE SET NULL;
