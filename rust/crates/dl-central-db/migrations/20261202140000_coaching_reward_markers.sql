ALTER TABLE coaching.sessions ADD COLUMN IF NOT EXISTS reward_role_granted_at TIMESTAMPTZ;

UPDATE coaching.sessions
   SET reward_role_granted_at = COALESCE(reward_role_granted_at, completed_at, now()),
       survey_sent_at = COALESCE(survey_sent_at, completed_at, now())
 WHERE status = 'completed';
