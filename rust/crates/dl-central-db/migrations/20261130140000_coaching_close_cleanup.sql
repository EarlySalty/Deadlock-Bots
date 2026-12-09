ALTER TABLE coaching.requests ADD COLUMN IF NOT EXISTS close_cleanup_done_at TIMESTAMPTZ;
