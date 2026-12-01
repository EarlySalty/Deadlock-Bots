ALTER TABLE coaching.sessions ADD COLUMN IF NOT EXISTS dashboard_posted_at TIMESTAMPTZ;
ALTER TABLE coaching.sessions ADD COLUMN IF NOT EXISTS player_dashboard_dm_at TIMESTAMPTZ;

UPDATE coaching.sessions
   SET dashboard_posted_at = COALESCE(dashboard_posted_at, completed_at, now()),
       player_dashboard_dm_at = COALESCE(player_dashboard_dm_at, completed_at, now()),
       takeaway_link_sent_at = COALESCE(takeaway_link_sent_at, completed_at, now())
 WHERE status = 'completed';
