SET lock_timeout TO '2s';

ALTER TABLE clip_studio.outbox ADD COLUMN scheduled_at timestamptz;

UPDATE clip_studio.outbox
   SET scheduled_at = CASE WHEN last_error = 'Clip Studio deaktiviert' THEN LEAST(first_due_at, created_at) ELSE first_due_at END
 WHERE scheduled_at IS NULL;

ALTER TABLE clip_studio.outbox ALTER COLUMN scheduled_at SET NOT NULL;
