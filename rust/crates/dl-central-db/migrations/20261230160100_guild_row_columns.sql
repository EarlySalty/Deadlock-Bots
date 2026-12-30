SET LOCAL lock_timeout TO '5s';

ALTER TABLE activity.voice_feedback_responses ADD COLUMN guild_id bigint;
ALTER TABLE activity.voice_mate_ratings ADD COLUMN guild_id bigint;
ALTER TABLE bot.survey_waves ADD COLUMN guild_id bigint;
ALTER TABLE bot.survey_responses ADD COLUMN guild_id bigint;
ALTER TABLE bot.claimed_threads ADD COLUMN guild_id bigint;
ALTER TABLE bot.notification_log ADD COLUMN guild_id bigint;
ALTER TABLE bot.faq_chat_messages ADD COLUMN guild_id bigint;
ALTER TABLE voice.rename_requests ADD COLUMN guild_id bigint;
ALTER TABLE voice.tempvoice_lane_tag_filter ADD COLUMN guild_id bigint;

ALTER TABLE guild_config.activity_stats ADD COLUMN recording_started_at timestamptz;

ALTER TABLE patchnotes.guild_settings ADD COLUMN enabled_at timestamptz;

CREATE FUNCTION patchnotes.stamp_settings_enabled_at() RETURNS trigger
LANGUAGE plpgsql SET search_path = pg_catalog AS $$
BEGIN
    IF TG_OP = 'INSERT' THEN
        IF NEW.enabled THEN
            NEW.enabled_at := now();
        END IF;
    ELSIF NEW.enabled AND NOT OLD.enabled THEN
        NEW.enabled_at := now();
    END IF;
    RETURN NEW;
END;
$$;

CREATE TRIGGER patchnotes_guild_settings_enabled_at_trg
    BEFORE INSERT OR UPDATE ON patchnotes.guild_settings
    FOR EACH ROW EXECUTE FUNCTION patchnotes.stamp_settings_enabled_at();
