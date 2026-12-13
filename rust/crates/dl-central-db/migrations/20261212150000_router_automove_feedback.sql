SET LOCAL lock_timeout TO '5s';

CREATE TABLE voice.router_automove_feedback (
    user_id BIGINT PRIMARY KEY,
    guild_id BIGINT NOT NULL CHECK (guild_id > 0),
    lane_id BIGINT NOT NULL CHECK (lane_id > 0),
    mode TEXT NOT NULL CHECK (mode IN ('casual', 'ranked', 'street_brawl')),
    move_reason TEXT NOT NULL CHECK (move_reason IN ('affinity', 'fill')),
    status TEXT NOT NULL CHECK (status IN ('claimed', 'sent', 'uncertain', 'responded')),
    dm_channel_id BIGINT CHECK (dm_channel_id IS NULL OR dm_channel_id > 0),
    dm_message_id BIGINT CHECK (dm_message_id IS NULL OR dm_message_id > 0),
    moved_at TIMESTAMPTZ NOT NULL,
    sent_at TIMESTAMPTZ NOT NULL DEFAULT now(),
    responded_at TIMESTAMPTZ,
    answer_lobby TEXT CHECK (answer_lobby IS NULL OR char_length(answer_lobby) <= 1000),
    answer_mates TEXT CHECK (answer_mates IS NULL OR char_length(answer_mates) <= 1000),
    answer_community TEXT CHECK (answer_community IS NULL OR char_length(answer_community) <= 1000),
    answer_improve TEXT CHECK (answer_improve IS NULL OR char_length(answer_improve) <= 1000)
);

CREATE FUNCTION voice.router_automove_feedback_privacy_gate() RETURNS trigger
LANGUAGE plpgsql SECURITY DEFINER SET search_path = pg_catalog AS $$
BEGIN
    IF TG_OP = 'INSERT' THEN
        PERFORM pg_advisory_xact_lock(NEW.user_id # (-9223372036854775808)::bigint);
        IF EXISTS (SELECT 1 FROM core.user_privacy WHERE user_id = NEW.user_id AND (opted_out OR deleted_at IS NOT NULL))
           OR EXISTS (SELECT 1 FROM core.dm_optout WHERE user_id = NEW.user_id) THEN
            RETURN NULL;
        END IF;
    ELSE
        IF NOT pg_try_advisory_xact_lock(NEW.user_id # (-9223372036854775808)::bigint) THEN
            RAISE EXCEPTION USING ERRCODE = 'serialization_failure', MESSAGE = 'Router automove feedback update requires privacy lock';
        END IF;
        IF EXISTS (SELECT 1 FROM core.user_privacy WHERE user_id = NEW.user_id AND (opted_out OR deleted_at IS NOT NULL)) THEN
            RETURN NULL;
        END IF;
    END IF;
    RETURN NEW;
END;
$$;

REVOKE ALL ON FUNCTION voice.router_automove_feedback_privacy_gate() FROM PUBLIC;

CREATE TRIGGER router_automove_feedback_privacy_gate
    BEFORE INSERT OR UPDATE ON voice.router_automove_feedback
    FOR EACH ROW EXECUTE FUNCTION voice.router_automove_feedback_privacy_gate();

INSERT INTO core.privacy_field_registry
(schema_name, table_name, column_name, data_category, retention_action, erasure_action, owner_service, reason)
VALUES
    ('voice', 'router_automove_feedback', 'user_id', 'user_id', 'retain_operational', 'delete_row_on_user_delete', 'dl-bot', 'One-time router auto-move feedback claim and response owner; removed on user erasure'),
    ('voice', 'router_automove_feedback', 'answer_lobby', 'free_text', 'retain_operational', 'delete_row_on_user_delete', 'dl-bot', 'User free-text feedback about automatic lobby placement; removed on user erasure'),
    ('voice', 'router_automove_feedback', 'answer_mates', 'free_text', 'retain_operational', 'delete_row_on_user_delete', 'dl-bot', 'User free-text feedback about voice teammates; removed on user erasure'),
    ('voice', 'router_automove_feedback', 'answer_community', 'free_text', 'retain_operational', 'delete_row_on_user_delete', 'dl-bot', 'User free-text feedback about community feel; removed on user erasure'),
    ('voice', 'router_automove_feedback', 'answer_improve', 'free_text', 'retain_operational', 'delete_row_on_user_delete', 'dl-bot', 'User free-text improvement suggestions; removed on user erasure');

DO $$ BEGIN
    IF EXISTS (SELECT 1 FROM pg_roles WHERE rolname = 'deadlock') THEN
        GRANT SELECT, INSERT, UPDATE, DELETE ON voice.router_automove_feedback TO deadlock;
    END IF;
END $$;
