SET LOCAL lock_timeout = '5s';

ALTER TABLE turnier.solo_balance_runs
    DROP CONSTRAINT IF EXISTS solo_balance_runs_team_size_check,
    ADD CONSTRAINT solo_balance_runs_team_size_check CHECK (team_size >= 1);

ALTER TABLE turnier.tournaments
    ADD COLUMN IF NOT EXISTS team_formation TEXT NULL,
    ADD COLUMN IF NOT EXISTS match_format TEXT NOT NULL DEFAULT 'tournament',
    ADD COLUMN IF NOT EXISTS captain_pick_seconds INTEGER NOT NULL DEFAULT 120,
    ADD COLUMN IF NOT EXISTS discord_mirror BOOLEAN NOT NULL DEFAULT false;

UPDATE turnier.tournaments
SET team_formation = CASE WHEN invite_mode = 'solo_only' THEN 'orga' ELSE 'players' END
WHERE team_formation IS NULL;

ALTER TABLE turnier.tournaments
    ALTER COLUMN team_formation DROP DEFAULT,
    ALTER COLUMN team_formation SET NOT NULL;

ALTER TABLE turnier.tournaments DROP CONSTRAINT IF EXISTS tournaments_team_formation_check;
ALTER TABLE turnier.tournaments
    ADD CONSTRAINT tournaments_team_formation_check
    CHECK (team_formation IN ('auto', 'captain_pick', 'players', 'orga'));

ALTER TABLE turnier.tournaments DROP CONSTRAINT IF EXISTS tournaments_match_format_check;
ALTER TABLE turnier.tournaments
    ADD CONSTRAINT tournaments_match_format_check
    CHECK (match_format IN ('tournament', 'single_match'));

ALTER TABLE turnier.tournaments DROP CONSTRAINT IF EXISTS tournaments_captain_pick_seconds_range;
ALTER TABLE turnier.tournaments
    ADD CONSTRAINT tournaments_captain_pick_seconds_range
    CHECK (captain_pick_seconds BETWEEN 30 AND 900);

COMMENT ON COLUMN turnier.tournaments.team_formation IS
    'Teambildung: auto (Rangausgleich beim Check-in-Abschluss), captain_pick (Captains wählen abwechselnd), players (Spieler bilden Teams), orga (Team-Builder). Bestand wurde einmalig klassifiziert: solo_only -> orga, sonst players.';
COMMENT ON COLUMN turnier.tournaments.match_format IS
    'tournament = normales Turnier; single_match = genau zwei Teams, ein Match, kein Bracket.';
COMMENT ON COLUMN turnier.tournaments.captain_pick_seconds IS
    'Zeit pro Captain-Pick in Sekunden; danach wählt der Bot den Spieler mit dem kleinsten Rangsummen-Abstand.';
COMMENT ON COLUMN turnier.tournaments.discord_mirror IS
    'Wenn true, spiegelt der Master-Bot Anmeldung, Check-in, Captain-Pick und Teams nach Discord.';

ALTER TABLE turnier.tournament_presets
    ADD COLUMN IF NOT EXISTS preset_key TEXT NULL,
    ADD COLUMN IF NOT EXISTS purpose TEXT NOT NULL DEFAULT 'routine',
    ADD COLUMN IF NOT EXISTS team_formation TEXT NULL,
    ADD COLUMN IF NOT EXISTS match_format TEXT NOT NULL DEFAULT 'tournament',
    ADD COLUMN IF NOT EXISTS require_steam_link BOOLEAN NOT NULL DEFAULT false,
    ADD COLUMN IF NOT EXISTS min_rank INTEGER NULL,
    ADD COLUMN IF NOT EXISTS bench_slots BIGINT NOT NULL DEFAULT 0,
    ADD COLUMN IF NOT EXISTS checkin_lead_minutes INTEGER NOT NULL DEFAULT 30,
    ADD COLUMN IF NOT EXISTS lobby_settings_preset TEXT NOT NULL DEFAULT 'standard',
    ADD COLUMN IF NOT EXISTS exclude_from_leaderboard BOOLEAN NOT NULL DEFAULT false,
    ADD COLUMN IF NOT EXISTS auto_lobby_enabled BOOLEAN NOT NULL DEFAULT true,
    ADD COLUMN IF NOT EXISTS captain_pick_seconds INTEGER NOT NULL DEFAULT 120,
    ADD COLUMN IF NOT EXISTS requestable BOOLEAN NOT NULL DEFAULT false,
    ADD COLUMN IF NOT EXISTS sort_order INTEGER NOT NULL DEFAULT 0;

UPDATE turnier.tournament_presets
SET team_formation = CASE WHEN invite_mode = 'solo_only' THEN 'orga' ELSE 'players' END
WHERE team_formation IS NULL;

ALTER TABLE turnier.tournament_presets
    ALTER COLUMN team_formation DROP DEFAULT,
    ALTER COLUMN team_formation SET NOT NULL;

CREATE OR REPLACE FUNCTION turnier.fill_legacy_team_formation()
RETURNS trigger LANGUAGE plpgsql SET search_path = pg_catalog AS $$
BEGIN
    IF NEW.team_formation IS NULL THEN
        NEW.team_formation = CASE WHEN NEW.invite_mode = 'solo_only' THEN 'orga' ELSE 'players' END;
    END IF;
    RETURN NEW;
END;
$$;

CREATE OR REPLACE TRIGGER tournaments_fill_legacy_team_formation
    BEFORE INSERT ON turnier.tournaments
    FOR EACH ROW EXECUTE FUNCTION turnier.fill_legacy_team_formation();
CREATE OR REPLACE TRIGGER tournament_presets_fill_legacy_team_formation
    BEFORE INSERT ON turnier.tournament_presets
    FOR EACH ROW EXECUTE FUNCTION turnier.fill_legacy_team_formation();

CREATE UNIQUE INDEX IF NOT EXISTS tournament_presets_preset_key_key
    ON turnier.tournament_presets (preset_key) WHERE preset_key IS NOT NULL;

ALTER TABLE turnier.tournament_presets DROP CONSTRAINT IF EXISTS tournament_presets_purpose_check;
ALTER TABLE turnier.tournament_presets
    ADD CONSTRAINT tournament_presets_purpose_check CHECK (purpose IN ('routine', 'quick'));
ALTER TABLE turnier.tournament_presets DROP CONSTRAINT IF EXISTS tournament_presets_team_formation_check;
ALTER TABLE turnier.tournament_presets
    ADD CONSTRAINT tournament_presets_team_formation_check
    CHECK (team_formation IN ('auto', 'captain_pick', 'players', 'orga'));
ALTER TABLE turnier.tournament_presets DROP CONSTRAINT IF EXISTS tournament_presets_match_format_check;
ALTER TABLE turnier.tournament_presets
    ADD CONSTRAINT tournament_presets_match_format_check
    CHECK (match_format IN ('tournament', 'single_match'));
ALTER TABLE turnier.tournament_presets DROP CONSTRAINT IF EXISTS tournament_presets_min_rank_range;
ALTER TABLE turnier.tournament_presets
    ADD CONSTRAINT tournament_presets_min_rank_range
    CHECK (min_rank IS NULL OR (min_rank >= 1 AND min_rank <= 11));
ALTER TABLE turnier.tournament_presets DROP CONSTRAINT IF EXISTS tournament_presets_bench_slots_range;
ALTER TABLE turnier.tournament_presets
    ADD CONSTRAINT tournament_presets_bench_slots_range CHECK (bench_slots BETWEEN 0 AND 5);
ALTER TABLE turnier.tournament_presets DROP CONSTRAINT IF EXISTS tournament_presets_checkin_lead_range;
ALTER TABLE turnier.tournament_presets
    ADD CONSTRAINT tournament_presets_checkin_lead_range CHECK (checkin_lead_minutes BETWEEN 5 AND 1440);
ALTER TABLE turnier.tournament_presets DROP CONSTRAINT IF EXISTS tournament_presets_captain_pick_seconds_range;
ALTER TABLE turnier.tournament_presets
    ADD CONSTRAINT tournament_presets_captain_pick_seconds_range
    CHECK (captain_pick_seconds BETWEEN 30 AND 900);

COMMENT ON COLUMN turnier.tournament_presets.purpose IS
    'routine = Vorlage für automatische Routine-Vorschläge (Bestand); quick = Schnellstart-Kachel im Anlegeformular und für PUG-Anfragen.';
COMMENT ON COLUMN turnier.tournament_presets.preset_key IS
    'Stabiler Schlüssel für mitgelieferte Startvorlagen; NULL für frei angelegte Vorlagen.';
COMMENT ON COLUMN turnier.tournament_presets.requestable IS
    'Wenn true, dürfen Mitglieder über Discord ein Spiel mit dieser Vorlage anfragen.';

INSERT INTO turnier.tournament_presets
    (preset_key, purpose, name, category, team_size, bracket_format, series_format,
     final_series_format, tournament_mode, tournament_game_mode, match_objective, invite_mode,
     reminder_offsets, start_reminder_offsets, rules, description_template, active, created_by,
     created_at, updated_at, team_formation, match_format, require_steam_link, min_rank,
     bench_slots, checkin_lead_minutes, lobby_settings_preset, exclude_from_leaderboard,
     auto_lobby_enabled, captain_pick_seconds, requestable, sort_order)
VALUES
    ('quick_pug_6v6', 'quick', 'Schnelles PUG 6v6', 'fun', 6, 'single_elimination', 1,
     NULL, 'bracket_only', 'standard', 'auto', 'solo_only',
     '[]'::jsonb, '[15]'::jsonb, NULL,
     'Ein schnelles Spiel 6 gegen 6. Melde dich an, checke ein, die Teams werden nach Rang ausgeglichen.',
     true, 0, now(), now(), 'auto', 'single_match', false, NULL,
     0, 15, 'standard', true, true, 120, true, 10),
    ('weekend_cup_6v6_teams', 'quick', 'Wochenend-Cup 6v6 Teams', 'comp', 6, 'single_elimination', 1,
     3, 'bracket_only', 'standard', 'auto', 'always',
     '[1440, 60]'::jsonb, '[60, 15]'::jsonb, NULL,
     'Cup für feste Teams. Stellt euer Team zusammen und meldet euch gemeinsam an.',
     true, 0, now(), now(), 'players', 'tournament', false, NULL,
     1, 30, 'standard', false, true, 120, false, 20),
    ('fun_custom', 'quick', 'Fun Custom', 'fun', 6, 'single_elimination', 1,
     NULL, 'bracket_only', 'random_heroes', 'auto', 'solo_only',
     '[]'::jsonb, '[15]'::jsonb, NULL,
     'Ein lockeres Custom-Spiel mit zufälligen Helden.',
     true, 0, now(), now(), 'auto', 'single_match', false, NULL,
     0, 15, 'chaos_mode', true, true, 120, true, 30),
    ('ranked_pug_6v6', 'quick', 'Ranked PUG', 'comp', 6, 'single_elimination', 1,
     NULL, 'bracket_only', 'standard', 'auto', 'solo_only',
     '[]'::jsonb, '[15]'::jsonb, NULL,
     'PUG mit verifiziertem Rang. Captains wählen ihre Teams abwechselnd.',
     true, 0, now(), now(), 'captain_pick', 'single_match', true, 1,
     0, 15, 'standard', false, true, 120, true, 40)
ON CONFLICT (preset_key) WHERE preset_key IS NOT NULL DO NOTHING;

CREATE TABLE IF NOT EXISTS turnier.pug_requests (
    id BIGINT GENERATED BY DEFAULT AS IDENTITY PRIMARY KEY,
    preset_id BIGINT NOT NULL REFERENCES turnier.tournament_presets(id) ON DELETE RESTRICT,
    requested_by BIGINT NOT NULL,
    requested_name TEXT NULL,
    start_at TIMESTAMPTZ NOT NULL,
    state TEXT NOT NULL DEFAULT 'pending',
    decided_by BIGINT NULL,
    decided_at TIMESTAMPTZ NULL,
    decline_reason TEXT NULL,
    tournament_id BIGINT NULL REFERENCES turnier.tournaments(id) ON DELETE SET NULL,
    created_at TIMESTAMPTZ NOT NULL DEFAULT now(),
    updated_at TIMESTAMPTZ NOT NULL DEFAULT now(),
    CONSTRAINT pug_requests_state_check CHECK (state IN ('pending', 'approved', 'declined')),
    CONSTRAINT pug_requests_decision_consistency CHECK (
        (state = 'pending' AND decided_by IS NULL AND decided_at IS NULL AND tournament_id IS NULL)
        OR (state = 'declined' AND decided_by IS NOT NULL AND decided_at IS NOT NULL)
        OR (state = 'approved' AND decided_by IS NOT NULL AND decided_at IS NOT NULL)
    ),
    CONSTRAINT pug_requests_name_length CHECK (requested_name IS NULL OR char_length(requested_name) <= 100),
    CONSTRAINT pug_requests_reason_length CHECK (decline_reason IS NULL OR char_length(decline_reason) <= 500)
);

CREATE UNIQUE INDEX IF NOT EXISTS pug_requests_open_per_member_time
    ON turnier.pug_requests (requested_by, start_at) WHERE state = 'pending';
CREATE INDEX IF NOT EXISTS pug_requests_state_idx
    ON turnier.pug_requests (state, start_at);
CREATE UNIQUE INDEX IF NOT EXISTS pug_requests_tournament_key
    ON turnier.pug_requests (tournament_id) WHERE tournament_id IS NOT NULL;

CREATE TABLE IF NOT EXISTS turnier.captain_pick_sessions (
    tournament_id BIGINT PRIMARY KEY REFERENCES turnier.tournaments(id) ON DELETE CASCADE,
    state TEXT NOT NULL DEFAULT 'active',
    team_order BIGINT[] NOT NULL,
    turn_index INTEGER NOT NULL DEFAULT 0,
    total_turns INTEGER NOT NULL,
    pick_seconds INTEGER NOT NULL,
    turn_deadline TIMESTAMPTZ NULL,
    started_at TIMESTAMPTZ NOT NULL DEFAULT now(),
    completed_at TIMESTAMPTZ NULL,
    CONSTRAINT captain_pick_sessions_state_check CHECK (state IN ('active', 'completed')),
    CONSTRAINT captain_pick_sessions_turns_check CHECK (turn_index >= 0 AND turn_index <= total_turns),
    CONSTRAINT captain_pick_sessions_teams_check CHECK (cardinality(team_order) >= 2),
    CONSTRAINT captain_pick_sessions_seconds_check CHECK (pick_seconds BETWEEN 30 AND 900),
    CONSTRAINT captain_pick_sessions_deadline_check CHECK (
        (state = 'active' AND turn_deadline IS NOT NULL AND completed_at IS NULL)
        OR (state = 'completed' AND completed_at IS NOT NULL)
    )
);

CREATE TABLE IF NOT EXISTS turnier.captain_pick_pool (
    tournament_id BIGINT NOT NULL REFERENCES turnier.captain_pick_sessions(tournament_id) ON DELETE CASCADE,
    discord_id BIGINT NOT NULL,
    signup_id BIGINT NOT NULL REFERENCES turnier.tournament_signups(id) ON DELETE CASCADE,
    score DOUBLE PRECISION NOT NULL,
    signup_order INTEGER NOT NULL,
    picked_turn INTEGER NULL,
    picked_team_id BIGINT NULL REFERENCES turnier.teams(id) ON DELETE CASCADE,
    pick_source TEXT NULL,
    picked_by BIGINT NULL,
    picked_at TIMESTAMPTZ NULL,
    PRIMARY KEY (tournament_id, discord_id),
    CONSTRAINT captain_pick_pool_source_check CHECK (pick_source IS NULL OR pick_source IN ('captain', 'timeout')),
    CONSTRAINT captain_pick_pool_pick_consistency CHECK (
        (picked_turn IS NULL AND picked_team_id IS NULL AND pick_source IS NULL AND picked_at IS NULL)
        OR (picked_turn IS NOT NULL AND picked_team_id IS NOT NULL AND pick_source IS NOT NULL AND picked_at IS NOT NULL)
    )
);

CREATE UNIQUE INDEX IF NOT EXISTS captain_pick_pool_turn_key
    ON turnier.captain_pick_pool (tournament_id, picked_turn) WHERE picked_turn IS NOT NULL;

CREATE TABLE IF NOT EXISTS turnier.discord_message_anchors (
    entity_kind TEXT NOT NULL,
    entity_id BIGINT NOT NULL,
    slot TEXT NOT NULL,
    channel_id BIGINT NOT NULL,
    message_id BIGINT NOT NULL,
    render_hash TEXT NOT NULL,
    updated_at TIMESTAMPTZ NOT NULL DEFAULT now(),
    PRIMARY KEY (entity_kind, entity_id, slot),
    CONSTRAINT discord_message_anchors_kind_check CHECK (entity_kind IN ('request', 'tournament')),
    CONSTRAINT discord_message_anchors_slot_check CHECK (slot IN ('request', 'signup', 'captain_pick', 'teams')),
    CONSTRAINT discord_message_anchors_hash_length CHECK (char_length(render_hash) BETWEEN 1 AND 128)
);

COMMENT ON TABLE turnier.pug_requests IS
    'PUG-Anfragen von Mitgliedern (Vorlage + Startzeit); Orga entscheidet per Discord-Button.';
COMMENT ON TABLE turnier.captain_pick_sessions IS
    'Captain-Pick nach Check-in-Abschluss: Snake-Reihenfolge über team_order, ein Zug pro turn_index.';
COMMENT ON TABLE turnier.captain_pick_pool IS
    'Eingecheckte Spieler, die gewählt werden können; score ist der beim Abschluss eingefrorene Ranglistenwert.';
COMMENT ON TABLE turnier.discord_message_anchors IS
    'Dauerhafte Discord-Nachrichten-IDs je gespiegelter Entität und Nachrichtenplatz; überlebt Bot-Neustarts.';
