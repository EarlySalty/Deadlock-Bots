SET LOCAL lock_timeout TO '5s';

ALTER TABLE patchnotes.guild_settings
    ADD COLUMN IF NOT EXISTS sender text NOT NULL DEFAULT 'patchnotes_bot',
    ADD COLUMN IF NOT EXISTS revision bigint NOT NULL DEFAULT 0;

ALTER TABLE patchnotes.guild_dispatch
    ADD COLUMN IF NOT EXISTS sender text NOT NULL DEFAULT 'patchnotes_bot';

ALTER TABLE patchnotes.guild_settings
    DROP CONSTRAINT IF EXISTS patchnotes_guild_settings_sender_check,
    ADD CONSTRAINT patchnotes_guild_settings_sender_check
        CHECK (sender IN ('patchnotes_bot', 'master_bot')),
    DROP CONSTRAINT IF EXISTS patchnotes_guild_settings_home_sender_check,
    ADD CONSTRAINT patchnotes_guild_settings_home_sender_check
        CHECK (sender = 'patchnotes_bot' OR guild_id <> core.home_guild_id());

ALTER TABLE patchnotes.guild_dispatch
    DROP CONSTRAINT IF EXISTS patchnotes_guild_dispatch_sender_check,
    ADD CONSTRAINT patchnotes_guild_dispatch_sender_check
        CHECK (sender IN ('patchnotes_bot', 'master_bot'));

DO $seed$
BEGIN
    IF to_regclass('patchnotes.sender_locks') IS NULL THEN
        CREATE TABLE patchnotes.sender_locks (
            guild_id bigint PRIMARY KEY CHECK (guild_id > 0)
        );
        INSERT INTO patchnotes.sender_locks (guild_id)
        SELECT guild_id FROM patchnotes.guild_settings;
    END IF;
END
$seed$;

CREATE TABLE IF NOT EXISTS patchnotes.sender_contract (
    service text PRIMARY KEY CHECK (service <> ''),
    contract_version integer NOT NULL CHECK (contract_version > 0),
    reported_at timestamptz NOT NULL DEFAULT now()
);

CREATE OR REPLACE FUNCTION patchnotes.guard_settings_sender()
RETURNS trigger
LANGUAGE plpgsql
SECURITY DEFINER
SET search_path = pg_catalog
AS $$
BEGIN
    IF NEW.sender <> 'patchnotes_bot'
       AND EXISTS (SELECT 1 FROM patchnotes.sender_locks WHERE guild_id = NEW.guild_id) THEN
        RAISE EXCEPTION 'this server keeps the patchnotes bot as sender' USING ERRCODE = '23514';
    END IF;
    IF TG_OP = 'UPDATE' THEN
        IF NEW.sender IS DISTINCT FROM OLD.sender
           AND EXISTS (
                SELECT 1 FROM patchnotes.guild_dispatch
                 WHERE guild_id = OLD.guild_id
                   AND status IN ('sending', 'delivery_unknown')
           ) THEN
            RAISE EXCEPTION 'patchnotes sender cannot change while a dispatch is open'
                USING ERRCODE = '23514';
        END IF;
        IF to_jsonb(NEW) - ARRAY['updated_by_user_id', 'updated_at', 'revision']
           IS DISTINCT FROM
           to_jsonb(OLD) - ARRAY['updated_by_user_id', 'updated_at', 'revision'] THEN
            NEW.revision := OLD.revision + 1;
        ELSE
            NEW.revision := OLD.revision;
        END IF;
    END IF;
    RETURN NEW;
END
$$;

CREATE OR REPLACE FUNCTION patchnotes.copy_dispatch_sender()
RETURNS trigger
LANGUAGE plpgsql
SECURITY DEFINER
SET search_path = pg_catalog
AS $$
BEGIN
    IF TG_OP = 'INSERT' THEN
        SELECT sender INTO NEW.sender
          FROM patchnotes.guild_settings
         WHERE guild_id = NEW.guild_id
         FOR UPDATE;
        NEW.sender := COALESCE(NEW.sender, 'patchnotes_bot');
    ELSIF NEW.sender IS DISTINCT FROM OLD.sender THEN
        RAISE EXCEPTION 'patchnotes dispatch sender is immutable' USING ERRCODE = '23514';
    END IF;
    RETURN NEW;
END
$$;

DROP TRIGGER IF EXISTS patchnotes_guild_settings_sender_trg ON patchnotes.guild_settings;
CREATE TRIGGER patchnotes_guild_settings_sender_trg
    BEFORE INSERT OR UPDATE ON patchnotes.guild_settings
    FOR EACH ROW EXECUTE FUNCTION patchnotes.guard_settings_sender();

DROP TRIGGER IF EXISTS patchnotes_guild_dispatch_sender_trg ON patchnotes.guild_dispatch;
CREATE TRIGGER patchnotes_guild_dispatch_sender_trg
    BEFORE INSERT OR UPDATE ON patchnotes.guild_dispatch
    FOR EACH ROW EXECUTE FUNCTION patchnotes.copy_dispatch_sender();

REVOKE ALL ON TABLE patchnotes.sender_locks, patchnotes.sender_contract FROM PUBLIC;
REVOKE EXECUTE ON FUNCTION patchnotes.guard_settings_sender() FROM PUBLIC;
REVOKE EXECUTE ON FUNCTION patchnotes.copy_dispatch_sender() FROM PUBLIC;
GRANT SELECT, INSERT, UPDATE ON patchnotes.sender_contract TO dl_patchnotes_dml;

DO $roles$
BEGIN
    IF EXISTS (SELECT 1 FROM pg_roles WHERE rolname = 'deadlock') THEN
        GRANT SELECT ON patchnotes.sender_locks, patchnotes.sender_contract TO deadlock;
    END IF;
END
$roles$;
