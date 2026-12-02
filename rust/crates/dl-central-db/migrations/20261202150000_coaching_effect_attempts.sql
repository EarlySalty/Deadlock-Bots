CREATE TABLE IF NOT EXISTS coaching.effect_attempts (
    effect TEXT NOT NULL,
    subject TEXT NOT NULL,
    attempts INTEGER NOT NULL DEFAULT 0,
    next_attempt_at TIMESTAMPTZ,
    gave_up_at TIMESTAMPTZ,
    PRIMARY KEY (effect, subject)
);
