SET LOCAL lock_timeout = '5s';

ALTER TABLE turnier.tournaments
    ADD COLUMN IF NOT EXISTS require_steam_link BOOLEAN NOT NULL DEFAULT false,
    ADD COLUMN IF NOT EXISTS min_rank INTEGER NULL;

ALTER TABLE turnier.tournaments
    DROP CONSTRAINT IF EXISTS tournaments_min_rank_range;

ALTER TABLE turnier.tournaments
    ADD CONSTRAINT tournaments_min_rank_range
    CHECK (min_rank IS NULL OR (min_rank >= 1 AND min_rank <= 11));

COMMENT ON COLUMN turnier.tournaments.require_steam_link IS
    'Wenn true, müssen öffentliche Anmeldungen ein verifiziertes Steam-Konto in core.steam_links besitzen.';
COMMENT ON COLUMN turnier.tournaments.min_rank IS
    'Optionaler Mindestrang auf der Tier-Skala 1 (Initiate) bis 11 (Eternus); NULL bedeutet kein Limit.';
