ALTER TABLE coaching.coaches
    ADD COLUMN IF NOT EXISTS main_heroes TEXT[] NOT NULL DEFAULT '{}',
    ADD COLUMN IF NOT EXISTS wanted_heroes TEXT[] NOT NULL DEFAULT '{}',
    ADD COLUMN IF NOT EXISTS rank_min TEXT,
    ADD COLUMN IF NOT EXISTS rank_max TEXT,
    ADD COLUMN IF NOT EXISTS coach_experience TEXT,
    ADD COLUMN IF NOT EXISTS time_keys TEXT[] NOT NULL DEFAULT '{}',
    ADD COLUMN IF NOT EXISTS vacation_from DATE,
    ADD COLUMN IF NOT EXISTS vacation_until DATE;

CREATE TABLE IF NOT EXISTS coaching.coach_onboarding (
    coach_discord_id TEXT PRIMARY KEY,
    role_seen_at TIMESTAMPTZ NOT NULL,
    welcome_sent_at TIMESTAMPTZ,
    welcome_channel TEXT,
    reminder_sent_at TIMESTAMPTZ
);

ALTER TABLE coaching.requests
    ADD COLUMN IF NOT EXISTS experience_key TEXT,
    ADD COLUMN IF NOT EXISTS time_keys TEXT[],
    ADD COLUMN IF NOT EXISTS card_channel_id TEXT,
    ADD COLUMN IF NOT EXISTS card_message_id TEXT,
    ADD COLUMN IF NOT EXISTS thread_id TEXT,
    ADD COLUMN IF NOT EXISTS claimed_at TIMESTAMPTZ,
    ADD COLUMN IF NOT EXISTS first_claimed_at TIMESTAMPTZ,
    ADD COLUMN IF NOT EXISTS deadline_start_at TIMESTAMPTZ,
    ADD COLUMN IF NOT EXISTS reminder_14_sent_at TIMESTAMPTZ,
    ADD COLUMN IF NOT EXISTS handoff_21_at TIMESTAMPTZ,
    ADD COLUMN IF NOT EXISTS silent_closed_at TIMESTAMPTZ,
    ADD COLUMN IF NOT EXISTS legacy_migrated_at TIMESTAMPTZ,
    ADD COLUMN IF NOT EXISTS is_legacy BOOLEAN NOT NULL DEFAULT false;

CREATE INDEX IF NOT EXISTS requests_deadline_start_at_idx
    ON coaching.requests (deadline_start_at)
    WHERE deadline_start_at IS NOT NULL;

CREATE TABLE IF NOT EXISTS coaching.suggestion_log (
    id BIGSERIAL PRIMARY KEY,
    bot_request_id INTEGER NOT NULL,
    coach_discord_id TEXT NOT NULL,
    kind TEXT NOT NULL CHECK (kind IN ('suggestion', 'wish', 'assignment', 'handoff', 'owner_fallback')),
    cycle INT NOT NULL DEFAULT 0,
    sent_at TIMESTAMPTZ NOT NULL,
    channel TEXT NOT NULL CHECK (channel IN ('dm', 'mention')),
    reason TEXT,
    reaction TEXT CHECK (reaction IN ('claimed', 'no_time', 'released')),
    reacted_at TIMESTAMPTZ,
    respond_by TIMESTAMPTZ,
    CONSTRAINT suggestion_log_unique UNIQUE (bot_request_id, coach_discord_id, kind, cycle),
    CONSTRAINT suggestion_log_request_fk
        FOREIGN KEY (bot_request_id)
        REFERENCES coaching.requests (bot_request_id)
        ON DELETE CASCADE
        ON UPDATE CASCADE
);

CREATE INDEX IF NOT EXISTS suggestion_log_coach_sent_idx
    ON coaching.suggestion_log (coach_discord_id, sent_at);

CREATE INDEX IF NOT EXISTS suggestion_log_open_window_idx
    ON coaching.suggestion_log (respond_by)
    WHERE reaction IS NULL AND respond_by IS NOT NULL;

ALTER TABLE coaching.sessions
    ADD COLUMN IF NOT EXISTS takeaway_link_sent_at TIMESTAMPTZ,
    ADD COLUMN IF NOT EXISTS takeaway_reminder_sent_at TIMESTAMPTZ,
    ADD COLUMN IF NOT EXISTS end_reason TEXT;

CREATE TABLE IF NOT EXISTS coaching.launch_steps (
    step TEXT PRIMARY KEY,
    started_at TIMESTAMPTZ,
    done_at TIMESTAMPTZ,
    detail JSONB
);
