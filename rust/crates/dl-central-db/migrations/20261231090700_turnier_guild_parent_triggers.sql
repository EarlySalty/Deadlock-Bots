SET LOCAL lock_timeout TO '5s';

CREATE TRIGGER guild_parent_lobby_code
    AFTER INSERT ON turnier.comp_members
    FOR EACH ROW WHEN (NEW.lobby_code IS NOT NULL)
    EXECUTE FUNCTION core.refuse_foreign_guild_parent('turnier', 'comp_lobbies', 'code', 'lobby_code');

CREATE TRIGGER guild_parent_preset_id
    AFTER INSERT ON turnier.tournaments
    FOR EACH ROW WHEN (NEW.preset_id IS NOT NULL)
    EXECUTE FUNCTION core.refuse_foreign_guild_parent('turnier', 'tournament_presets', 'id', 'preset_id');

CREATE TRIGGER guild_parent_tournament_id
    AFTER INSERT ON turnier.bracket_mini_groups
    FOR EACH ROW WHEN (NEW.tournament_id IS NOT NULL)
    EXECUTE FUNCTION core.refuse_foreign_guild_parent('turnier', 'tournaments', 'id', 'tournament_id');

CREATE TRIGGER guild_parent_advances_to_match_id
    AFTER INSERT ON turnier.bracket_mini_groups
    FOR EACH ROW WHEN (NEW.advances_to_match_id IS NOT NULL)
    EXECUTE FUNCTION core.refuse_foreign_guild_parent('turnier', 'bracket_matches', 'id', 'advances_to_match_id');

CREATE TRIGGER guild_parent_tournament_id
    AFTER INSERT ON turnier.captain_pick_sessions
    FOR EACH ROW WHEN (NEW.tournament_id IS NOT NULL)
    EXECUTE FUNCTION core.refuse_foreign_guild_parent('turnier', 'tournaments', 'id', 'tournament_id');

CREATE TRIGGER guild_parent_tournament_id
    AFTER INSERT ON turnier.groups
    FOR EACH ROW WHEN (NEW.tournament_id IS NOT NULL)
    EXECUTE FUNCTION core.refuse_foreign_guild_parent('turnier', 'tournaments', 'id', 'tournament_id');

CREATE TRIGGER guild_parent_tournament_id
    AFTER INSERT ON turnier.pug_requests
    FOR EACH ROW WHEN (NEW.tournament_id IS NOT NULL)
    EXECUTE FUNCTION core.refuse_foreign_guild_parent('turnier', 'tournaments', 'id', 'tournament_id');

CREATE TRIGGER guild_parent_preset_id
    AFTER INSERT ON turnier.pug_requests
    FOR EACH ROW WHEN (NEW.preset_id IS NOT NULL)
    EXECUTE FUNCTION core.refuse_foreign_guild_parent('turnier', 'tournament_presets', 'id', 'preset_id');

CREATE TRIGGER guild_parent_tournament_id
    AFTER INSERT ON turnier.sent_start_reminders
    FOR EACH ROW WHEN (NEW.tournament_id IS NOT NULL)
    EXECUTE FUNCTION core.refuse_foreign_guild_parent('turnier', 'tournaments', 'id', 'tournament_id');

CREATE TRIGGER guild_parent_tournament_id
    AFTER INSERT ON turnier.sent_tournament_reminders
    FOR EACH ROW WHEN (NEW.tournament_id IS NOT NULL)
    EXECUTE FUNCTION core.refuse_foreign_guild_parent('turnier', 'tournaments', 'id', 'tournament_id');

CREATE TRIGGER guild_parent_tournament_id
    AFTER INSERT ON turnier.solo_balance_runs
    FOR EACH ROW WHEN (NEW.tournament_id IS NOT NULL)
    EXECUTE FUNCTION core.refuse_foreign_guild_parent('turnier', 'tournaments', 'id', 'tournament_id');

CREATE TRIGGER guild_parent_tournament_id
    AFTER INSERT ON turnier.teams
    FOR EACH ROW WHEN (NEW.tournament_id IS NOT NULL)
    EXECUTE FUNCTION core.refuse_foreign_guild_parent('turnier', 'tournaments', 'id', 'tournament_id');

CREATE TRIGGER guild_parent_tournament_id
    AFTER INSERT ON turnier.tournament_casters
    FOR EACH ROW WHEN (NEW.tournament_id IS NOT NULL)
    EXECUTE FUNCTION core.refuse_foreign_guild_parent('turnier', 'tournaments', 'id', 'tournament_id');

CREATE TRIGGER guild_parent_tournament_id
    AFTER INSERT ON turnier.tournament_checkins
    FOR EACH ROW WHEN (NEW.tournament_id IS NOT NULL)
    EXECUTE FUNCTION core.refuse_foreign_guild_parent('turnier', 'tournaments', 'id', 'tournament_id');

CREATE TRIGGER guild_parent_tournament_id
    AFTER INSERT ON turnier.tournament_proposals
    FOR EACH ROW WHEN (NEW.tournament_id IS NOT NULL)
    EXECUTE FUNCTION core.refuse_foreign_guild_parent('turnier', 'tournaments', 'id', 'tournament_id');

CREATE TRIGGER guild_parent_preset_id
    AFTER INSERT ON turnier.tournament_proposals
    FOR EACH ROW WHEN (NEW.preset_id IS NOT NULL)
    EXECUTE FUNCTION core.refuse_foreign_guild_parent('turnier', 'tournament_presets', 'id', 'preset_id');

CREATE TRIGGER guild_parent_tournament_id
    AFTER INSERT ON turnier.tournament_signals
    FOR EACH ROW WHEN (NEW.tournament_id IS NOT NULL)
    EXECUTE FUNCTION core.refuse_foreign_guild_parent('turnier', 'tournaments', 'id', 'tournament_id');

CREATE TRIGGER guild_parent_tournament_id
    AFTER INSERT ON turnier.bracket_matches
    FOR EACH ROW WHEN (NEW.tournament_id IS NOT NULL)
    EXECUTE FUNCTION core.refuse_foreign_guild_parent('turnier', 'tournaments', 'id', 'tournament_id');

CREATE TRIGGER guild_parent_mini_group_id
    AFTER INSERT ON turnier.bracket_matches
    FOR EACH ROW WHEN (NEW.mini_group_id IS NOT NULL)
    EXECUTE FUNCTION core.refuse_foreign_guild_parent('turnier', 'bracket_mini_groups', 'id', 'mini_group_id');

CREATE TRIGGER guild_parent_source_mini_group1_id
    AFTER INSERT ON turnier.bracket_matches
    FOR EACH ROW WHEN (NEW.source_mini_group1_id IS NOT NULL)
    EXECUTE FUNCTION core.refuse_foreign_guild_parent('turnier', 'bracket_mini_groups', 'id', 'source_mini_group1_id');

CREATE TRIGGER guild_parent_source_mini_group2_id
    AFTER INSERT ON turnier.bracket_matches
    FOR EACH ROW WHEN (NEW.source_mini_group2_id IS NOT NULL)
    EXECUTE FUNCTION core.refuse_foreign_guild_parent('turnier', 'bracket_mini_groups', 'id', 'source_mini_group2_id');

CREATE TRIGGER guild_parent_source_match1_id
    AFTER INSERT ON turnier.bracket_matches
    FOR EACH ROW WHEN (NEW.source_match1_id IS NOT NULL)
    EXECUTE FUNCTION core.refuse_foreign_guild_parent('turnier', 'bracket_matches', 'id', 'source_match1_id');

CREATE TRIGGER guild_parent_source_match2_id
    AFTER INSERT ON turnier.bracket_matches
    FOR EACH ROW WHEN (NEW.source_match2_id IS NOT NULL)
    EXECUTE FUNCTION core.refuse_foreign_guild_parent('turnier', 'bracket_matches', 'id', 'source_match2_id');

CREATE TRIGGER guild_parent_loser_to_match_id
    AFTER INSERT ON turnier.bracket_matches
    FOR EACH ROW WHEN (NEW.loser_to_match_id IS NOT NULL)
    EXECUTE FUNCTION core.refuse_foreign_guild_parent('turnier', 'bracket_matches', 'id', 'loser_to_match_id');

CREATE TRIGGER guild_parent_team1_id
    AFTER INSERT ON turnier.bracket_matches
    FOR EACH ROW WHEN (NEW.team1_id IS NOT NULL)
    EXECUTE FUNCTION core.refuse_foreign_guild_parent('turnier', 'teams', 'id', 'team1_id');

CREATE TRIGGER guild_parent_team2_id
    AFTER INSERT ON turnier.bracket_matches
    FOR EACH ROW WHEN (NEW.team2_id IS NOT NULL)
    EXECUTE FUNCTION core.refuse_foreign_guild_parent('turnier', 'teams', 'id', 'team2_id');

CREATE TRIGGER guild_parent_winner_id
    AFTER INSERT ON turnier.bracket_matches
    FOR EACH ROW WHEN (NEW.winner_id IS NOT NULL)
    EXECUTE FUNCTION core.refuse_foreign_guild_parent('turnier', 'teams', 'id', 'winner_id');

CREATE TRIGGER guild_parent_entity_id_request
    AFTER INSERT ON turnier.discord_message_anchors
    FOR EACH ROW WHEN (NEW.entity_kind = 'request' AND NEW.entity_id IS NOT NULL)
    EXECUTE FUNCTION core.refuse_foreign_guild_parent('turnier', 'pug_requests', 'id', 'entity_id');

CREATE TRIGGER guild_parent_entity_id_tournament
    AFTER INSERT ON turnier.discord_message_anchors
    FOR EACH ROW WHEN (NEW.entity_kind = 'tournament' AND NEW.entity_id IS NOT NULL)
    EXECUTE FUNCTION core.refuse_foreign_guild_parent('turnier', 'tournaments', 'id', 'entity_id');

CREATE TRIGGER guild_parent_team1_id
    AFTER INSERT ON turnier.group_matches
    FOR EACH ROW WHEN (NEW.team1_id IS NOT NULL)
    EXECUTE FUNCTION core.refuse_foreign_guild_parent('turnier', 'teams', 'id', 'team1_id');

CREATE TRIGGER guild_parent_team2_id
    AFTER INSERT ON turnier.group_matches
    FOR EACH ROW WHEN (NEW.team2_id IS NOT NULL)
    EXECUTE FUNCTION core.refuse_foreign_guild_parent('turnier', 'teams', 'id', 'team2_id');

CREATE TRIGGER guild_parent_winner_id
    AFTER INSERT ON turnier.group_matches
    FOR EACH ROW WHEN (NEW.winner_id IS NOT NULL)
    EXECUTE FUNCTION core.refuse_foreign_guild_parent('turnier', 'teams', 'id', 'winner_id');

CREATE TRIGGER guild_parent_group_id
    AFTER INSERT ON turnier.group_matches
    FOR EACH ROW WHEN (NEW.group_id IS NOT NULL)
    EXECUTE FUNCTION core.refuse_foreign_guild_parent('turnier', 'groups', 'id', 'group_id');

CREATE TRIGGER guild_parent_group_id
    AFTER INSERT ON turnier.group_teams
    FOR EACH ROW WHEN (NEW.group_id IS NOT NULL)
    EXECUTE FUNCTION core.refuse_foreign_guild_parent('turnier', 'groups', 'id', 'group_id');

CREATE TRIGGER guild_parent_team_id
    AFTER INSERT ON turnier.group_teams
    FOR EACH ROW WHEN (NEW.team_id IS NOT NULL)
    EXECUTE FUNCTION core.refuse_foreign_guild_parent('turnier', 'teams', 'id', 'team_id');

CREATE TRIGGER guild_parent_team_id
    AFTER INSERT ON turnier.team_applications
    FOR EACH ROW WHEN (NEW.team_id IS NOT NULL)
    EXECUTE FUNCTION core.refuse_foreign_guild_parent('turnier', 'teams', 'id', 'team_id');

CREATE TRIGGER guild_parent_team_id
    AFTER INSERT ON turnier.team_members
    FOR EACH ROW WHEN (NEW.team_id IS NOT NULL)
    EXECUTE FUNCTION core.refuse_foreign_guild_parent('turnier', 'teams', 'id', 'team_id');

CREATE TRIGGER guild_parent_proposal_id
    AFTER INSERT ON turnier.tournament_proposal_feedback
    FOR EACH ROW WHEN (NEW.proposal_id IS NOT NULL)
    EXECUTE FUNCTION core.refuse_foreign_guild_parent('turnier', 'tournament_proposals', 'id', 'proposal_id');

CREATE TRIGGER guild_parent_proposal_id
    AFTER INSERT ON turnier.tournament_proposal_votes
    FOR EACH ROW WHEN (NEW.proposal_id IS NOT NULL)
    EXECUTE FUNCTION core.refuse_foreign_guild_parent('turnier', 'tournament_proposals', 'id', 'proposal_id');

CREATE TRIGGER guild_parent_tournament_id
    AFTER INSERT ON turnier.tournament_signups
    FOR EACH ROW WHEN (NEW.tournament_id IS NOT NULL)
    EXECUTE FUNCTION core.refuse_foreign_guild_parent('turnier', 'tournaments', 'id', 'tournament_id');

CREATE TRIGGER guild_parent_team_id
    AFTER INSERT ON turnier.tournament_signups
    FOR EACH ROW WHEN (NEW.team_id IS NOT NULL)
    EXECUTE FUNCTION core.refuse_foreign_guild_parent('turnier', 'teams', 'id', 'team_id');

CREATE TRIGGER guild_parent_invited_by_team_id
    AFTER INSERT ON turnier.tournament_signups
    FOR EACH ROW WHEN (NEW.invited_by_team_id IS NOT NULL)
    EXECUTE FUNCTION core.refuse_foreign_guild_parent('turnier', 'teams', 'id', 'invited_by_team_id');

CREATE TRIGGER guild_parent_mini_group_id
    AFTER INSERT ON turnier.bracket_mini_group_teams
    FOR EACH ROW WHEN (NEW.mini_group_id IS NOT NULL)
    EXECUTE FUNCTION core.refuse_foreign_guild_parent('turnier', 'bracket_mini_groups', 'id', 'mini_group_id');

CREATE TRIGGER guild_parent_source_mini_group_id
    AFTER INSERT ON turnier.bracket_mini_group_teams
    FOR EACH ROW WHEN (NEW.source_mini_group_id IS NOT NULL)
    EXECUTE FUNCTION core.refuse_foreign_guild_parent('turnier', 'bracket_mini_groups', 'id', 'source_mini_group_id');

CREATE TRIGGER guild_parent_team_id
    AFTER INSERT ON turnier.bracket_mini_group_teams
    FOR EACH ROW WHEN (NEW.team_id IS NOT NULL)
    EXECUTE FUNCTION core.refuse_foreign_guild_parent('turnier', 'teams', 'id', 'team_id');

CREATE TRIGGER guild_parent_source_match_id
    AFTER INSERT ON turnier.bracket_mini_group_teams
    FOR EACH ROW WHEN (NEW.source_match_id IS NOT NULL)
    EXECUTE FUNCTION core.refuse_foreign_guild_parent('turnier', 'bracket_matches', 'id', 'source_match_id');

CREATE TRIGGER guild_parent_tournament_id
    AFTER INSERT ON turnier.captain_pick_pool
    FOR EACH ROW WHEN (NEW.tournament_id IS NOT NULL)
    EXECUTE FUNCTION core.refuse_foreign_guild_parent('turnier', 'captain_pick_sessions', 'tournament_id', 'tournament_id');

CREATE TRIGGER guild_parent_signup_id
    AFTER INSERT ON turnier.captain_pick_pool
    FOR EACH ROW WHEN (NEW.signup_id IS NOT NULL)
    EXECUTE FUNCTION core.refuse_foreign_guild_parent('turnier', 'tournament_signups', 'id', 'signup_id');

CREATE TRIGGER guild_parent_picked_team_id
    AFTER INSERT ON turnier.captain_pick_pool
    FOR EACH ROW WHEN (NEW.picked_team_id IS NOT NULL)
    EXECUTE FUNCTION core.refuse_foreign_guild_parent('turnier', 'teams', 'id', 'picked_team_id');

CREATE TRIGGER guild_parent_team_id
    AFTER INSERT ON turnier.checkins
    FOR EACH ROW WHEN (NEW.team_id IS NOT NULL)
    EXECUTE FUNCTION core.refuse_foreign_guild_parent('turnier', 'teams', 'id', 'team_id');

CREATE TRIGGER guild_parent_match_id_bracket
    AFTER INSERT ON turnier.checkins
    FOR EACH ROW WHEN (NEW.match_type = 'bracket' AND NEW.match_id IS NOT NULL)
    EXECUTE FUNCTION core.refuse_foreign_guild_parent('turnier', 'bracket_matches', 'id', 'match_id');

CREATE TRIGGER guild_parent_match_id_group
    AFTER INSERT ON turnier.checkins
    FOR EACH ROW WHEN (NEW.match_type = 'group' AND NEW.match_id IS NOT NULL)
    EXECUTE FUNCTION core.refuse_foreign_guild_parent('turnier', 'group_matches', 'id', 'match_id');

CREATE TRIGGER guild_parent_bracket_match_id
    AFTER INSERT ON turnier.draft_sessions
    FOR EACH ROW WHEN (NEW.bracket_match_id IS NOT NULL)
    EXECUTE FUNCTION core.refuse_foreign_guild_parent('turnier', 'bracket_matches', 'id', 'bracket_match_id');

CREATE TRIGGER guild_parent_rematch_of_code
    AFTER INSERT ON turnier.draft_sessions
    FOR EACH ROW WHEN (NEW.rematch_of_code IS NOT NULL)
    EXECUTE FUNCTION core.refuse_foreign_guild_parent('turnier', 'draft_sessions', 'code', 'rematch_of_code');

CREATE TRIGGER guild_parent_match_id_bracket
    AFTER INSERT ON turnier.match_casters
    FOR EACH ROW WHEN (NEW.match_type = 'bracket' AND NEW.match_id IS NOT NULL)
    EXECUTE FUNCTION core.refuse_foreign_guild_parent('turnier', 'bracket_matches', 'id', 'match_id');

CREATE TRIGGER guild_parent_match_id_group
    AFTER INSERT ON turnier.match_casters
    FOR EACH ROW WHEN (NEW.match_type = 'group' AND NEW.match_id IS NOT NULL)
    EXECUTE FUNCTION core.refuse_foreign_guild_parent('turnier', 'group_matches', 'id', 'match_id');

CREATE TRIGGER guild_parent_bracket_match_id
    AFTER INSERT ON turnier.match_games
    FOR EACH ROW WHEN (NEW.bracket_match_id IS NOT NULL)
    EXECUTE FUNCTION core.refuse_foreign_guild_parent('turnier', 'bracket_matches', 'id', 'bracket_match_id');

CREATE TRIGGER guild_parent_tournament_id
    AFTER INSERT ON turnier.match_result_reports
    FOR EACH ROW WHEN (NEW.tournament_id IS NOT NULL)
    EXECUTE FUNCTION core.refuse_foreign_guild_parent('turnier', 'tournaments', 'id', 'tournament_id');

CREATE TRIGGER guild_parent_winner_team_id
    AFTER INSERT ON turnier.match_result_reports
    FOR EACH ROW WHEN (NEW.winner_team_id IS NOT NULL)
    EXECUTE FUNCTION core.refuse_foreign_guild_parent('turnier', 'teams', 'id', 'winner_team_id');

CREATE TRIGGER guild_parent_no_show_team_id
    AFTER INSERT ON turnier.match_result_reports
    FOR EACH ROW WHEN (NEW.no_show_team_id IS NOT NULL)
    EXECUTE FUNCTION core.refuse_foreign_guild_parent('turnier', 'teams', 'id', 'no_show_team_id');

CREATE TRIGGER guild_parent_match_id_bracket
    AFTER INSERT ON turnier.match_result_reports
    FOR EACH ROW WHEN (NEW.match_type = 'bracket' AND NEW.match_id IS NOT NULL)
    EXECUTE FUNCTION core.refuse_foreign_guild_parent('turnier', 'bracket_matches', 'id', 'match_id');

CREATE TRIGGER guild_parent_match_id_group
    AFTER INSERT ON turnier.match_result_reports
    FOR EACH ROW WHEN (NEW.match_type = 'group' AND NEW.match_id IS NOT NULL)
    EXECUTE FUNCTION core.refuse_foreign_guild_parent('turnier', 'group_matches', 'id', 'match_id');

CREATE TRIGGER guild_parent_bracket_match_id
    AFTER INSERT ON turnier.match_results
    FOR EACH ROW WHEN (NEW.bracket_match_id IS NOT NULL)
    EXECUTE FUNCTION core.refuse_foreign_guild_parent('turnier', 'bracket_matches', 'id', 'bracket_match_id');

CREATE TRIGGER guild_parent_group_match_id
    AFTER INSERT ON turnier.match_results
    FOR EACH ROW WHEN (NEW.group_match_id IS NOT NULL)
    EXECUTE FUNCTION core.refuse_foreign_guild_parent('turnier', 'group_matches', 'id', 'group_match_id');

CREATE TRIGGER guild_parent_match_id_bracket
    AFTER INSERT ON turnier.sent_match_reminders
    FOR EACH ROW WHEN (NEW.match_type = 'bracket' AND NEW.match_id IS NOT NULL)
    EXECUTE FUNCTION core.refuse_foreign_guild_parent('turnier', 'bracket_matches', 'id', 'match_id');

CREATE TRIGGER guild_parent_match_id_group
    AFTER INSERT ON turnier.sent_match_reminders
    FOR EACH ROW WHEN (NEW.match_type = 'group' AND NEW.match_id IS NOT NULL)
    EXECUTE FUNCTION core.refuse_foreign_guild_parent('turnier', 'group_matches', 'id', 'match_id');

CREATE TRIGGER guild_parent_tournament_id
    AFTER INSERT ON turnier.solo_balance_waitlist
    FOR EACH ROW WHEN (NEW.tournament_id IS NOT NULL)
    EXECUTE FUNCTION core.refuse_foreign_guild_parent('turnier', 'solo_balance_runs', 'tournament_id', 'tournament_id');

CREATE TRIGGER guild_parent_signup_id
    AFTER INSERT ON turnier.solo_balance_waitlist
    FOR EACH ROW WHEN (NEW.signup_id IS NOT NULL)
    EXECUTE FUNCTION core.refuse_foreign_guild_parent('turnier', 'tournament_signups', 'id', 'signup_id');

CREATE TRIGGER guild_parent_tournament_id
    AFTER INSERT ON turnier.team_invitations
    FOR EACH ROW WHEN (NEW.tournament_id IS NOT NULL)
    EXECUTE FUNCTION core.refuse_foreign_guild_parent('turnier', 'tournaments', 'id', 'tournament_id');

CREATE TRIGGER guild_parent_team_id
    AFTER INSERT ON turnier.team_invitations
    FOR EACH ROW WHEN (NEW.team_id IS NOT NULL)
    EXECUTE FUNCTION core.refuse_foreign_guild_parent('turnier', 'teams', 'id', 'team_id');

CREATE TRIGGER guild_parent_signup_id
    AFTER INSERT ON turnier.team_invitations
    FOR EACH ROW WHEN (NEW.signup_id IS NOT NULL)
    EXECUTE FUNCTION core.refuse_foreign_guild_parent('turnier', 'tournament_signups', 'id', 'signup_id');

CREATE TRIGGER guild_parent_session_id
    AFTER INSERT ON turnier.draft_actions
    FOR EACH ROW WHEN (NEW.session_id IS NOT NULL)
    EXECUTE FUNCTION core.refuse_foreign_guild_parent('turnier', 'draft_sessions', 'id', 'session_id');
