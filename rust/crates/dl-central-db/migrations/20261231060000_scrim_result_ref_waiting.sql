SET lock_timeout TO '2s';

ALTER TABLE scrim.match_result_refs
    ADD COLUMN IF NOT EXISTS waiting_since TIMESTAMPTZ,
    ADD COLUMN IF NOT EXISTS wait_timed_out_at TIMESTAMPTZ;

ALTER TABLE scrim.matches
    ADD COLUMN IF NOT EXISTS result_waiting_since TIMESTAMPTZ,
    ADD COLUMN IF NOT EXISTS result_wait_timed_out_at TIMESTAMPTZ;

ALTER TABLE scrim.match_result_refs
    DROP CONSTRAINT IF EXISTS match_result_refs_fetch_status_check;

ALTER TABLE scrim.match_result_refs
    ADD CONSTRAINT match_result_refs_fetch_status_check
    CHECK (fetch_status IN ('pending', 'fetching', 'waiting', 'fetched', 'failed')) NOT VALID;

ALTER TABLE scrim.match_result_refs
    DROP CONSTRAINT IF EXISTS match_result_refs_fetch_validation_status_check;

ALTER TABLE scrim.match_result_refs
    ADD CONSTRAINT match_result_refs_fetch_validation_status_check
    CHECK (
        (fetch_status, validation_status) IN (
            ('pending', 'unvalidated'),
            ('fetching', 'unvalidated'),
            ('waiting', 'unvalidated'),
            ('failed', 'unvalidated'),
            ('fetched', 'ambiguous'),
            ('fetched', 'valid'),
            ('fetched', 'rejected'),
            ('fetched', 'void'),
            ('fetched', 'superseded')
        )
    ) NOT VALID;

ALTER TABLE scrim.match_result_refs
    VALIDATE CONSTRAINT match_result_refs_fetch_status_check;

ALTER TABLE scrim.match_result_refs
    VALIDATE CONSTRAINT match_result_refs_fetch_validation_status_check;

RESET lock_timeout;
