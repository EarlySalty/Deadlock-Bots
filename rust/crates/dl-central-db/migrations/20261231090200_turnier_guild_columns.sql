SET LOCAL lock_timeout TO '5s';

ALTER TABLE turnier.audit_log
    ADD COLUMN guild_id bigint NOT NULL DEFAULT core.home_guild_id();
ALTER TABLE turnier.comp_lobbies
    ADD COLUMN guild_id bigint NOT NULL DEFAULT core.home_guild_id();
ALTER TABLE turnier.discord_tasks
    ADD COLUMN guild_id bigint NOT NULL DEFAULT core.home_guild_id();
ALTER TABLE turnier.player_points
    ADD COLUMN guild_id bigint NOT NULL DEFAULT core.home_guild_id();
ALTER TABLE turnier.tournament_dm_optout
    ADD COLUMN guild_id bigint NOT NULL DEFAULT core.home_guild_id();
ALTER TABLE turnier.tournament_presets
    ADD COLUMN guild_id bigint NOT NULL DEFAULT core.home_guild_id();
ALTER TABLE turnier.comp_members
    ADD COLUMN guild_id bigint NOT NULL DEFAULT core.home_guild_id();
ALTER TABLE turnier.tournaments
    ADD COLUMN guild_id bigint NOT NULL DEFAULT core.home_guild_id();
ALTER TABLE turnier.bracket_mini_groups
    ADD COLUMN guild_id bigint NOT NULL DEFAULT core.home_guild_id();
ALTER TABLE turnier.captain_pick_sessions
    ADD COLUMN guild_id bigint NOT NULL DEFAULT core.home_guild_id();
ALTER TABLE turnier.groups
    ADD COLUMN guild_id bigint NOT NULL DEFAULT core.home_guild_id();
ALTER TABLE turnier.pug_requests
    ADD COLUMN guild_id bigint NOT NULL DEFAULT core.home_guild_id();
ALTER TABLE turnier.sent_start_reminders
    ADD COLUMN guild_id bigint NOT NULL DEFAULT core.home_guild_id();
ALTER TABLE turnier.sent_tournament_reminders
    ADD COLUMN guild_id bigint NOT NULL DEFAULT core.home_guild_id();
ALTER TABLE turnier.solo_balance_runs
    ADD COLUMN guild_id bigint NOT NULL DEFAULT core.home_guild_id();
ALTER TABLE turnier.teams
    ADD COLUMN guild_id bigint NOT NULL DEFAULT core.home_guild_id();
ALTER TABLE turnier.tournament_casters
    ADD COLUMN guild_id bigint NOT NULL DEFAULT core.home_guild_id();
ALTER TABLE turnier.tournament_checkins
    ADD COLUMN guild_id bigint NOT NULL DEFAULT core.home_guild_id();
ALTER TABLE turnier.tournament_proposals
    ADD COLUMN guild_id bigint NOT NULL DEFAULT core.home_guild_id();
ALTER TABLE turnier.tournament_signals
    ADD COLUMN guild_id bigint NOT NULL DEFAULT core.home_guild_id();
ALTER TABLE turnier.bracket_matches
    ADD COLUMN guild_id bigint NOT NULL DEFAULT core.home_guild_id();
ALTER TABLE turnier.discord_message_anchors
    ADD COLUMN guild_id bigint NOT NULL DEFAULT core.home_guild_id();
ALTER TABLE turnier.group_matches
    ADD COLUMN guild_id bigint NOT NULL DEFAULT core.home_guild_id();
ALTER TABLE turnier.group_teams
    ADD COLUMN guild_id bigint NOT NULL DEFAULT core.home_guild_id();
ALTER TABLE turnier.team_applications
    ADD COLUMN guild_id bigint NOT NULL DEFAULT core.home_guild_id();
ALTER TABLE turnier.team_members
    ADD COLUMN guild_id bigint NOT NULL DEFAULT core.home_guild_id();
ALTER TABLE turnier.tournament_proposal_feedback
    ADD COLUMN guild_id bigint NOT NULL DEFAULT core.home_guild_id();
ALTER TABLE turnier.tournament_proposal_votes
    ADD COLUMN guild_id bigint NOT NULL DEFAULT core.home_guild_id();
ALTER TABLE turnier.tournament_signups
    ADD COLUMN guild_id bigint NOT NULL DEFAULT core.home_guild_id();
ALTER TABLE turnier.bracket_mini_group_teams
    ADD COLUMN guild_id bigint NOT NULL DEFAULT core.home_guild_id();
ALTER TABLE turnier.captain_pick_pool
    ADD COLUMN guild_id bigint NOT NULL DEFAULT core.home_guild_id();
ALTER TABLE turnier.checkins
    ADD COLUMN guild_id bigint NOT NULL DEFAULT core.home_guild_id();
ALTER TABLE turnier.draft_sessions
    ADD COLUMN guild_id bigint NOT NULL DEFAULT core.home_guild_id();
ALTER TABLE turnier.match_casters
    ADD COLUMN guild_id bigint NOT NULL DEFAULT core.home_guild_id();
ALTER TABLE turnier.match_games
    ADD COLUMN guild_id bigint NOT NULL DEFAULT core.home_guild_id();
ALTER TABLE turnier.match_result_reports
    ADD COLUMN guild_id bigint NOT NULL DEFAULT core.home_guild_id();
ALTER TABLE turnier.match_results
    ADD COLUMN guild_id bigint NOT NULL DEFAULT core.home_guild_id();
ALTER TABLE turnier.sent_match_reminders
    ADD COLUMN guild_id bigint NOT NULL DEFAULT core.home_guild_id();
ALTER TABLE turnier.solo_balance_waitlist
    ADD COLUMN guild_id bigint NOT NULL DEFAULT core.home_guild_id();
ALTER TABLE turnier.team_invitations
    ADD COLUMN guild_id bigint NOT NULL DEFAULT core.home_guild_id();
ALTER TABLE turnier.draft_actions
    ADD COLUMN guild_id bigint NOT NULL DEFAULT core.home_guild_id();
