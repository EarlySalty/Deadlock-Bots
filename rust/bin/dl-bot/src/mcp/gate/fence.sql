BEGIN;
CREATE SCHEMA brain_authority;
REVOKE ALL ON SCHEMA brain_authority FROM PUBLIC;
CREATE TABLE brain_authority.epoch (
    singleton boolean PRIMARY KEY CHECK (singleton),
    epoch text CHECK (epoch ~ '^[0-9a-f]{32}$'),
    digest text CHECK (digest ~ '^[0-9a-f]{64}$'),
    enabled boolean NOT NULL DEFAULT false,
    CHECK (NOT enabled OR (epoch IS NOT NULL AND digest IS NOT NULL)),
    CHECK ((epoch IS NULL) = (digest IS NULL))
);
INSERT INTO brain_authority.epoch(singleton) VALUES (true);
CREATE TABLE brain_authority.permit (
    id text PRIMARY KEY CHECK (id ~ '^[0-9a-f]{32}$'),
    epoch text NOT NULL CHECK (epoch ~ '^[0-9a-f]{32}$'),
    digest text NOT NULL CHECK (digest ~ '^[0-9a-f]{64}$'),
    request_hash text NOT NULL CHECK (request_hash ~ '^[0-9a-f]{64}$'),
    manifest_hash text NOT NULL CHECK (manifest_hash ~ '^[0-9a-f]{64}$'),
    release_id text NOT NULL CHECK (release_id ~ '^[a-z0-9._-]{1,128}$'),
    expires_at timestamptz NOT NULL,
    consumed_xid xid8
);
CREATE INDEX permit_expiry ON brain_authority.permit(expires_at);

CREATE FUNCTION brain_authority.publish_epoch(expected text, next_epoch text, next_digest text, active boolean)
RETURNS boolean LANGUAGE plpgsql SECURITY DEFINER SET search_path = pg_catalog AS $$
BEGIN
    IF next_epoch IS NULL OR next_digest IS NULL OR active IS NULL OR next_epoch = expected THEN
        RETURN false;
    END IF;
    UPDATE brain_authority.epoch SET epoch=next_epoch, digest=next_digest, enabled=active
        WHERE singleton AND epoch IS NOT DISTINCT FROM expected;
    IF NOT FOUND THEN RETURN false; END IF;
    DELETE FROM brain_authority.permit;
    RETURN true;
END;
$$;

CREATE FUNCTION brain_authority.issue_permit(p_id text, p_epoch text, p_digest text,
    p_request_hash text, p_manifest_hash text, p_release_id text, p_expires_ms bigint)
RETURNS boolean LANGUAGE plpgsql SECURITY DEFINER SET search_path = pg_catalog AS $$
DECLARE current_epoch brain_authority.epoch%ROWTYPE;
DECLARE expiry timestamptz;
BEGIN
    SELECT * INTO current_epoch FROM brain_authority.epoch WHERE singleton FOR SHARE;
    IF NOT FOUND OR NOT current_epoch.enabled OR current_epoch.epoch IS DISTINCT FROM p_epoch
        OR current_epoch.digest IS DISTINCT FROM p_digest OR p_expires_ms IS NULL THEN RETURN false; END IF;
    expiry := to_timestamp(p_expires_ms / 1000.0);
    IF expiry <= clock_timestamp() OR expiry > clock_timestamp() + interval '5 seconds' THEN RETURN false; END IF;
    INSERT INTO brain_authority.permit(id, epoch, digest, request_hash, manifest_hash, release_id, expires_at)
        VALUES(p_id,p_epoch,p_digest,p_request_hash,p_manifest_hash,p_release_id,expiry)
        ON CONFLICT(id) DO NOTHING;
    RETURN FOUND;
END;
$$;

CREATE FUNCTION brain_authority.consume_permit(p_id text, p_epoch text, p_digest text,
    p_request_hash text, p_manifest_hash text, p_release_id text)
RETURNS boolean LANGUAGE plpgsql SECURITY DEFINER SET search_path = pg_catalog AS $$
DECLARE current_epoch brain_authority.epoch%ROWTYPE;
BEGIN
    SELECT * INTO current_epoch FROM brain_authority.epoch WHERE singleton FOR SHARE;
    IF NOT FOUND OR NOT current_epoch.enabled OR current_epoch.epoch IS DISTINCT FROM p_epoch
        OR current_epoch.digest IS DISTINCT FROM p_digest THEN RETURN false; END IF;
    UPDATE brain_authority.permit SET consumed_xid=pg_current_xact_id()
        WHERE id=p_id AND epoch=p_epoch AND digest=p_digest AND request_hash=p_request_hash
          AND manifest_hash=p_manifest_hash AND release_id=p_release_id
          AND consumed_xid IS NULL AND expires_at > clock_timestamp();
    RETURN FOUND;
END;
$$;

CREATE FUNCTION brain_authority.check_commit_expiry()
RETURNS trigger LANGUAGE plpgsql SECURITY DEFINER SET search_path = pg_catalog AS $$
BEGIN
    IF NEW.consumed_xid IS NOT NULL AND NEW.expires_at <= clock_timestamp() THEN
        RAISE EXCEPTION 'authority permit expired before commit' USING ERRCODE='42501';
    END IF;
    RETURN NULL;
END;
$$;
CREATE CONSTRAINT TRIGGER permit_commit_expiry AFTER UPDATE ON brain_authority.permit
    DEFERRABLE INITIALLY DEFERRED FOR EACH ROW EXECUTE FUNCTION brain_authority.check_commit_expiry();

CREATE FUNCTION brain_authority.effect_bound(p_release_id text, p_manifest_hash text)
RETURNS boolean LANGUAGE sql SECURITY DEFINER SET search_path = pg_catalog AS $$
    SELECT EXISTS (
        SELECT 1 FROM brain_authority.permit p JOIN brain_authority.epoch e ON e.singleton
        WHERE p.consumed_xid=pg_current_xact_id_if_assigned()
          AND p.release_id=p_release_id AND p.manifest_hash=p_manifest_hash
          AND p.epoch=e.epoch AND p.digest=e.digest AND e.enabled AND p.expires_at>clock_timestamp()
    );
$$;

REVOKE ALL ON ALL TABLES IN SCHEMA brain_authority FROM PUBLIC;
REVOKE ALL ON ALL FUNCTIONS IN SCHEMA brain_authority FROM PUBLIC;
COMMIT;
