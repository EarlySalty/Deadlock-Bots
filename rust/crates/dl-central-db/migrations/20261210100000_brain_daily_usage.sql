SET lock_timeout TO '2s';

CREATE TABLE bot.brain_daily_usage (
    scope TEXT NOT NULL CHECK (scope IN ('discord_user')),
    subject_id BIGINT NOT NULL CHECK (subject_id > 0),
    day DATE NOT NULL,
    used BIGINT NOT NULL CHECK (used > 0),
    PRIMARY KEY (scope, subject_id, day)
);

CREATE INDEX brain_daily_usage_day_idx ON bot.brain_daily_usage (day);

INSERT INTO core.privacy_field_registry(schema_name,table_name,column_name,data_category,retention_action,erasure_action,owner_service,reason)
VALUES
 ('bot','brain_daily_usage','subject_id','user_id','expire_with_domain','delete_row_on_user_delete','dl-bot','Discord member counted against the daily Brain question limit; rows older than today are pruned on every count, the row is deleted by privacy::erase');

DO $roles$
BEGIN
    IF EXISTS (SELECT 1 FROM pg_roles WHERE rolname = 'deadlock') THEN
        EXECUTE 'GRANT SELECT, INSERT, UPDATE, DELETE ON bot.brain_daily_usage TO deadlock';
    END IF;
END
$roles$;
