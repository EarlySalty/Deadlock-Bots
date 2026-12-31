SET LOCAL lock_timeout TO '5s';

CREATE TRIGGER guild_parent_coachee_id
    AFTER INSERT ON coaching.appointments
    FOR EACH ROW WHEN (NEW.coachee_id IS NOT NULL)
    EXECUTE FUNCTION core.refuse_foreign_guild_parent('coaching', 'coachees', 'id', 'coachee_id');

CREATE TRIGGER guild_parent_coachee_id
    AFTER INSERT ON coaching.requests
    FOR EACH ROW WHEN (NEW.coachee_id IS NOT NULL)
    EXECUTE FUNCTION core.refuse_foreign_guild_parent('coaching', 'coachees', 'id', 'coachee_id');

CREATE TRIGGER guild_parent_bot_request_id
    AFTER INSERT ON coaching.request_opt_outs
    FOR EACH ROW WHEN (NEW.bot_request_id IS NOT NULL)
    EXECUTE FUNCTION core.refuse_foreign_guild_parent('coaching', 'requests', 'bot_request_id', 'bot_request_id');

CREATE TRIGGER guild_parent_bot_request_id
    AFTER INSERT ON coaching.sessions
    FOR EACH ROW WHEN (NEW.bot_request_id IS NOT NULL)
    EXECUTE FUNCTION core.refuse_foreign_guild_parent('coaching', 'requests', 'bot_request_id', 'bot_request_id');

CREATE TRIGGER guild_parent_website_request_id
    AFTER INSERT ON coaching.sessions
    FOR EACH ROW WHEN (NEW.website_request_id IS NOT NULL)
    EXECUTE FUNCTION core.refuse_foreign_guild_parent('coaching', 'requests', 'website_request_id', 'website_request_id');

CREATE TRIGGER guild_parent_request_uid
    AFTER INSERT ON coaching.sessions
    FOR EACH ROW WHEN (NEW.request_uid IS NOT NULL)
    EXECUTE FUNCTION core.refuse_foreign_guild_parent('coaching', 'requests', 'request_uid', 'request_uid');

CREATE TRIGGER guild_parent_coachee_id
    AFTER INSERT ON coaching.sessions
    FOR EACH ROW WHEN (NEW.coachee_id IS NOT NULL)
    EXECUTE FUNCTION core.refuse_foreign_guild_parent('coaching', 'coachees', 'id', 'coachee_id');

CREATE TRIGGER guild_parent_bot_request_id
    AFTER INSERT ON coaching.suggestion_log
    FOR EACH ROW WHEN (NEW.bot_request_id IS NOT NULL)
    EXECUTE FUNCTION core.refuse_foreign_guild_parent('coaching', 'requests', 'bot_request_id', 'bot_request_id');

CREATE TRIGGER guild_parent_session_id
    AFTER INSERT ON coaching.coach_reviews
    FOR EACH ROW WHEN (NEW.session_id IS NOT NULL)
    EXECUTE FUNCTION core.refuse_foreign_guild_parent('coaching', 'sessions', 'id', 'session_id');

CREATE TRIGGER guild_parent_coachee_id
    AFTER INSERT ON coaching.goals
    FOR EACH ROW WHEN (NEW.coachee_id IS NOT NULL)
    EXECUTE FUNCTION core.refuse_foreign_guild_parent('coaching', 'coachees', 'id', 'coachee_id');

CREATE TRIGGER guild_parent_session_id
    AFTER INSERT ON coaching.goals
    FOR EACH ROW WHEN (NEW.session_id IS NOT NULL)
    EXECUTE FUNCTION core.refuse_foreign_guild_parent('coaching', 'sessions', 'id', 'session_id');

CREATE TRIGGER guild_parent_coachee_id
    AFTER INSERT ON coaching.session_notes
    FOR EACH ROW WHEN (NEW.coachee_id IS NOT NULL)
    EXECUTE FUNCTION core.refuse_foreign_guild_parent('coaching', 'coachees', 'id', 'coachee_id');

CREATE TRIGGER guild_parent_session_id
    AFTER INSERT ON coaching.session_notes
    FOR EACH ROW WHEN (NEW.session_id IS NOT NULL)
    EXECUTE FUNCTION core.refuse_foreign_guild_parent('coaching', 'sessions', 'id', 'session_id');

CREATE TRIGGER guild_parent_session_id
    AFTER INSERT ON coaching.surveys
    FOR EACH ROW WHEN (NEW.session_id IS NOT NULL)
    EXECUTE FUNCTION core.refuse_foreign_guild_parent('coaching', 'sessions', 'id', 'session_id');

CREATE TRIGGER guild_parent_goal_id
    AFTER INSERT ON coaching.milestones
    FOR EACH ROW WHEN (NEW.goal_id IS NOT NULL)
    EXECUTE FUNCTION core.refuse_foreign_guild_parent('coaching', 'goals', 'id', 'goal_id');

CREATE TRIGGER guild_parent_coach_id
    AFTER INSERT ON coaching.appointments
    FOR EACH ROW WHEN (NEW.coach_id IS NOT NULL)
    EXECUTE FUNCTION core.refuse_foreign_guild_parent('coaching', 'coaches', 'id', 'coach_id');

CREATE TRIGGER guild_parent_coach_id
    AFTER INSERT ON coaching.coach_reviews
    FOR EACH ROW WHEN (NEW.coach_id IS NOT NULL)
    EXECUTE FUNCTION core.refuse_foreign_guild_parent('coaching', 'coaches', 'id', 'coach_id');

CREATE TRIGGER guild_parent_coach_id
    AFTER INSERT ON coaching.goals
    FOR EACH ROW WHEN (NEW.coach_id IS NOT NULL)
    EXECUTE FUNCTION core.refuse_foreign_guild_parent('coaching', 'coaches', 'id', 'coach_id');

CREATE TRIGGER guild_parent_preferred_coach_id
    AFTER INSERT ON coaching.requests
    FOR EACH ROW WHEN (NEW.preferred_coach_id IS NOT NULL)
    EXECUTE FUNCTION core.refuse_foreign_guild_parent('coaching', 'coaches', 'id', 'preferred_coach_id');

CREATE TRIGGER guild_parent_coach_id
    AFTER INSERT ON coaching.session_notes
    FOR EACH ROW WHEN (NEW.coach_id IS NOT NULL)
    EXECUTE FUNCTION core.refuse_foreign_guild_parent('coaching', 'coaches', 'id', 'coach_id');

CREATE TRIGGER guild_parent_coach_id
    AFTER INSERT ON coaching.sessions
    FOR EACH ROW WHEN (NEW.coach_id IS NOT NULL)
    EXECUTE FUNCTION core.refuse_foreign_guild_parent('coaching', 'coaches', 'id', 'coach_id');
