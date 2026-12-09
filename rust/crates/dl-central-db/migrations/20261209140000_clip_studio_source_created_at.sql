SET lock_timeout TO '2s';

ALTER TABLE clip_studio.clips ADD COLUMN source_created_at timestamptz;
