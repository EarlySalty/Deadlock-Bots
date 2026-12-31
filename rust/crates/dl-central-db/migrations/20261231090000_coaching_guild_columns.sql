SET LOCAL lock_timeout TO '5s';

ALTER TABLE coaching.bans
    ADD COLUMN guild_id bigint NOT NULL DEFAULT core.home_guild_id();
ALTER TABLE coaching.coach_applications
    ADD COLUMN guild_id bigint NOT NULL DEFAULT core.home_guild_id();
ALTER TABLE coaching.coach_onboarding
    ADD COLUMN guild_id bigint NOT NULL DEFAULT core.home_guild_id();
ALTER TABLE coaching.coach_rotation
    ADD COLUMN guild_id bigint NOT NULL DEFAULT core.home_guild_id();
ALTER TABLE coaching.coachees
    ADD COLUMN guild_id bigint NOT NULL DEFAULT core.home_guild_id();
ALTER TABLE coaching.coaches
    ADD COLUMN guild_id bigint NOT NULL DEFAULT core.home_guild_id();
ALTER TABLE coaching.effect_attempts
    ADD COLUMN guild_id bigint NOT NULL DEFAULT core.home_guild_id();
ALTER TABLE coaching.launch_steps
    ADD COLUMN guild_id bigint NOT NULL DEFAULT core.home_guild_id();
ALTER TABLE coaching.sessions_legacy
    ADD COLUMN guild_id bigint NOT NULL DEFAULT core.home_guild_id();
ALTER TABLE coaching.appointments
    ADD COLUMN guild_id bigint NOT NULL DEFAULT core.home_guild_id();
ALTER TABLE coaching.requests
    ADD COLUMN guild_id bigint NOT NULL DEFAULT core.home_guild_id();
ALTER TABLE coaching.request_opt_outs
    ADD COLUMN guild_id bigint NOT NULL DEFAULT core.home_guild_id();
ALTER TABLE coaching.sessions
    ADD COLUMN guild_id bigint NOT NULL DEFAULT core.home_guild_id();
ALTER TABLE coaching.suggestion_log
    ADD COLUMN guild_id bigint NOT NULL DEFAULT core.home_guild_id();
ALTER TABLE coaching.coach_reviews
    ADD COLUMN guild_id bigint NOT NULL DEFAULT core.home_guild_id();
ALTER TABLE coaching.goals
    ADD COLUMN guild_id bigint NOT NULL DEFAULT core.home_guild_id();
ALTER TABLE coaching.session_notes
    ADD COLUMN guild_id bigint NOT NULL DEFAULT core.home_guild_id();
ALTER TABLE coaching.surveys
    ADD COLUMN guild_id bigint NOT NULL DEFAULT core.home_guild_id();
ALTER TABLE coaching.milestones
    ADD COLUMN guild_id bigint NOT NULL DEFAULT core.home_guild_id();
