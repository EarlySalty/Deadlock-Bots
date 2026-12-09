SET lock_timeout TO '2s';

ALTER TABLE clip_studio.outbox ADD COLUMN first_due_at timestamptz;

UPDATE clip_studio.outbox SET first_due_at = CASE WHEN attempts = 0 THEN due_at ELSE created_at END WHERE first_due_at IS NULL;

ALTER TABLE clip_studio.outbox ALTER COLUMN first_due_at SET NOT NULL;

ALTER TABLE clip_studio.outbox ADD COLUMN failed_at timestamptz;

CREATE INDEX outbox_failed_idx ON clip_studio.outbox (failed_at) WHERE failed_at IS NOT NULL;
