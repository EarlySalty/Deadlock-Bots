-- F09: task identity and recipient are fixed before GC dispatch.
-- No automatic deletion or reset of an uncertain effect.
CREATE TABLE steam.playtest_effect_receipts (
    steam_id64 BIGINT PRIMARY KEY,
    account_id BIGINT NOT NULL CHECK (account_id BETWEEN 1 AND 4294967295),
    admin_id BIGINT NOT NULL,
    target_discord_id BIGINT,
    task_id BIGINT NOT NULL UNIQUE REFERENCES steam.steam_tasks(id) ON DELETE RESTRICT,
    bot_account_id SMALLINT NOT NULL,
    state TEXT NOT NULL DEFAULT 'queued' CHECK (state IN ('queued','started','observed','unknown')),
    created_at TIMESTAMPTZ NOT NULL DEFAULT now(),
    started_at TIMESTAMPTZ,
    settled_at TIMESTAMPTZ,
    gc_code INTEGER,
    projected_at TIMESTAMPTZ,
    CHECK (projected_at IS NULL OR state = 'observed'),
    CHECK (steam_id64 = 76561197960265728 + account_id),
    CHECK ((state = 'queued' AND started_at IS NULL AND settled_at IS NULL AND gc_code IS NULL)
        OR (state = 'started' AND started_at IS NOT NULL AND settled_at IS NULL AND gc_code IS NULL)
        OR (state = 'observed' AND started_at IS NOT NULL AND settled_at IS NOT NULL AND gc_code IS NOT NULL)
        OR (state = 'unknown' AND started_at IS NOT NULL AND settled_at IS NOT NULL AND gc_code IS NULL))
);
REVOKE ALL ON steam.playtest_effect_receipts FROM PUBLIC;
COMMENT ON TABLE steam.playtest_effect_receipts IS 'Restricted effect ledger, not knowledge. One recipient admission until explicit reviewed reconciliation; no automatic retry or reassignment.';
