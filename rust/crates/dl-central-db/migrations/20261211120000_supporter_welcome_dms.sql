SET LOCAL lock_timeout TO '5s';
CREATE TABLE core.supporter_welcome_dms (
    user_id BIGINT PRIMARY KEY,
    sent_at TIMESTAMPTZ NOT NULL DEFAULT now(),
    trigger_role TEXT NOT NULL,
    status TEXT NOT NULL
);
CREATE FUNCTION core.supporter_welcome_dms_privacy_gate() RETURNS trigger
LANGUAGE plpgsql SECURITY DEFINER SET search_path = pg_catalog AS $$
BEGIN
    IF TG_OP = 'INSERT' THEN
        PERFORM pg_advisory_xact_lock(NEW.user_id # (-9223372036854775808)::bigint);
    ELSIF NOT pg_try_advisory_xact_lock(NEW.user_id # (-9223372036854775808)::bigint) THEN
        RAISE EXCEPTION USING ERRCODE = 'serialization_failure', MESSAGE = 'Supporter welcome write requires privacy lock';
    END IF;
    IF EXISTS (SELECT 1 FROM core.user_privacy WHERE user_id = NEW.user_id AND (opted_out OR deleted_at IS NOT NULL))
       OR EXISTS (SELECT 1 FROM core.dm_optout WHERE user_id = NEW.user_id) THEN
        RETURN NULL;
    END IF;
    RETURN NEW;
END;
$$;
REVOKE ALL ON FUNCTION core.supporter_welcome_dms_privacy_gate() FROM PUBLIC;
CREATE TRIGGER supporter_welcome_dms_privacy_gate BEFORE INSERT OR UPDATE ON core.supporter_welcome_dms
FOR EACH ROW EXECUTE FUNCTION core.supporter_welcome_dms_privacy_gate();
INSERT INTO core.privacy_field_registry
(schema_name, table_name, column_name, data_category, retention_action, erasure_action, owner_service, reason)
VALUES ('core', 'supporter_welcome_dms', 'user_id', 'user_id', 'retain_operational', 'delete_row_on_user_delete', 'dl-bot', 'One-time supporter welcome delivery claim; removed on user erasure');
DO $$ BEGIN
    IF EXISTS (SELECT 1 FROM pg_roles WHERE rolname = 'deadlock') THEN
        GRANT SELECT, INSERT, UPDATE, DELETE ON core.supporter_welcome_dms TO deadlock;
    END IF;
END $$;
