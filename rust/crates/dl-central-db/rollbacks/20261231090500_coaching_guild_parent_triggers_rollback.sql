BEGIN;

SET LOCAL lock_timeout TO '5s';

DROP TRIGGER IF EXISTS guild_parent_coachee_id ON coaching.appointments;
DROP TRIGGER IF EXISTS guild_parent_coachee_id ON coaching.requests;
DROP TRIGGER IF EXISTS guild_parent_bot_request_id ON coaching.request_opt_outs;
DROP TRIGGER IF EXISTS guild_parent_bot_request_id ON coaching.sessions;
DROP TRIGGER IF EXISTS guild_parent_website_request_id ON coaching.sessions;
DROP TRIGGER IF EXISTS guild_parent_request_uid ON coaching.sessions;
DROP TRIGGER IF EXISTS guild_parent_coachee_id ON coaching.sessions;
DROP TRIGGER IF EXISTS guild_parent_bot_request_id ON coaching.suggestion_log;
DROP TRIGGER IF EXISTS guild_parent_session_id ON coaching.coach_reviews;
DROP TRIGGER IF EXISTS guild_parent_coachee_id ON coaching.goals;
DROP TRIGGER IF EXISTS guild_parent_session_id ON coaching.goals;
DROP TRIGGER IF EXISTS guild_parent_coachee_id ON coaching.session_notes;
DROP TRIGGER IF EXISTS guild_parent_session_id ON coaching.session_notes;
DROP TRIGGER IF EXISTS guild_parent_session_id ON coaching.surveys;
DROP TRIGGER IF EXISTS guild_parent_goal_id ON coaching.milestones;
DROP TRIGGER IF EXISTS guild_parent_coach_id ON coaching.appointments;
DROP TRIGGER IF EXISTS guild_parent_coach_id ON coaching.coach_reviews;
DROP TRIGGER IF EXISTS guild_parent_coach_id ON coaching.goals;
DROP TRIGGER IF EXISTS guild_parent_preferred_coach_id ON coaching.requests;
DROP TRIGGER IF EXISTS guild_parent_coach_id ON coaching.session_notes;
DROP TRIGGER IF EXISTS guild_parent_coach_id ON coaching.sessions;

COMMIT;
