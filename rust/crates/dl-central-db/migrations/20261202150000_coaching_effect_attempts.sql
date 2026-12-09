CREATE TABLE IF NOT EXISTS coaching.effect_attempts (
    effect TEXT NOT NULL,
    subject TEXT NOT NULL,
    attempts INTEGER NOT NULL DEFAULT 0,
    next_attempt_at TIMESTAMPTZ,
    gave_up_at TIMESTAMPTZ,
    PRIMARY KEY (effect, subject)
);

ALTER TABLE coaching.coach_onboarding
    ADD COLUMN IF NOT EXISTS reminder_attempts INTEGER NOT NULL DEFAULT 0,
    ADD COLUMN IF NOT EXISTS reminder_last_attempt_at TIMESTAMPTZ,
    ADD COLUMN IF NOT EXISTS reminder_given_up_at TIMESTAMPTZ;
