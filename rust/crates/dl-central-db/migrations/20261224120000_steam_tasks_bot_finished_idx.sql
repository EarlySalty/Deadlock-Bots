-- no-transaction
CREATE INDEX CONCURRENTLY IF NOT EXISTS steam_tasks_bot_finished_idx
    ON steam.steam_tasks (bot_account_id, finished_at DESC)
    WHERE finished_at IS NOT NULL;
