ALTER TABLE coaching.sessions ADD COLUMN IF NOT EXISTS claim_player_dm_at TIMESTAMPTZ;
ALTER TABLE coaching.sessions ADD COLUMN IF NOT EXISTS claim_channel_notice_at TIMESTAMPTZ;
ALTER TABLE coaching.sessions ADD COLUMN IF NOT EXISTS cancel_player_dm_at TIMESTAMPTZ;
ALTER TABLE coaching.sessions ADD COLUMN IF NOT EXISTS cancel_channel_notice_at TIMESTAMPTZ;
ALTER TABLE coaching.sessions ADD COLUMN IF NOT EXISTS claim_player_dm_unclear_at TIMESTAMPTZ;
ALTER TABLE coaching.sessions ADD COLUMN IF NOT EXISTS cancel_player_dm_unclear_at TIMESTAMPTZ;
ALTER TABLE coaching.sessions ADD COLUMN IF NOT EXISTS claim_channel_notice_unclear_at TIMESTAMPTZ;
ALTER TABLE coaching.sessions ADD COLUMN IF NOT EXISTS cancel_channel_notice_unclear_at TIMESTAMPTZ;

UPDATE coaching.sessions
   SET claim_player_dm_at = COALESCE(claim_player_dm_at, created_at, now()),
       claim_channel_notice_at = COALESCE(claim_channel_notice_at, created_at, now())
 WHERE claim_player_dm_at IS NULL OR claim_channel_notice_at IS NULL;

UPDATE coaching.sessions
   SET cancel_player_dm_at = COALESCE(cancel_player_dm_at, completed_at, created_at, now()),
       cancel_channel_notice_at = COALESCE(cancel_channel_notice_at, completed_at, created_at, now())
 WHERE status = 'cancelled'
   AND (cancel_player_dm_at IS NULL OR cancel_channel_notice_at IS NULL);
