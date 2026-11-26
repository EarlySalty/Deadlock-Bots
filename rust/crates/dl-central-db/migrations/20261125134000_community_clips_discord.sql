-- Proposed additive migration for A. Apply AFTER A's 130000/131000/132000/133000.
-- No changes to legacy clips.*. All mutation functions lock guild first.
CREATE TABLE community_clips.discord_config (
 guild_id text PRIMARY KEY REFERENCES community_clips.guild_settings,
 submit_channel_id text NOT NULL CHECK(submit_channel_id ~ '^[1-9][0-9]{0,19}$'),
 announce_channel_id text NOT NULL CHECK(announce_channel_id ~ '^[1-9][0-9]{0,19}$'),
 license_url text NOT NULL CHECK(license_url LIKE 'https://%'),
 poll_hours integer NOT NULL CHECK(poll_hours BETWEEN 1 AND 768),
 max_upload_bytes bigint NOT NULL CHECK(max_upload_bytes > 0),
 -- Owner-confirmed permissions; additionally verify live channel before effect.
 readonly_verified boolean NOT NULL DEFAULT false
);
CREATE TABLE community_clips.discord_panels (
 guild_id text PRIMARY KEY REFERENCES community_clips.guild_settings,
 channel_id text NOT NULL,
 message_id text NOT NULL CHECK(message_id ~ '^[1-9][0-9]{0,19}$'),
 config_revision bigint NOT NULL CHECK(config_revision>=0)
);
CREATE TABLE community_clips.discord_effects (
 guild_id text NOT NULL REFERENCES community_clips.guild_settings,
 operation text NOT NULL,
 target text NOT NULL,
 fingerprint bytea NOT NULL,
 -- Generated Discord message only, not the raw interaction or attachment URL.
 expected_body jsonb NOT NULL,
 state text NOT NULL CHECK(state IN ('claimed','sending','retry','sent','skipped','uncertain')),
 generation bigint NOT NULL DEFAULT 1,
 lease_until timestamptz NOT NULL,
 event_id uuid,
 event_generation bigint,
 config_revision bigint NOT NULL,
 message_id text,
 updated_at timestamptz NOT NULL DEFAULT clock_timestamp(),
 PRIMARY KEY(guild_id,operation),
 FOREIGN KEY(guild_id,event_id) REFERENCES community_clips.outbox(guild_id,event_id),
 CHECK((event_id IS NULL)=(event_generation IS NULL)),
 CHECK((state='sent')=(message_id IS NOT NULL))
);
-- Config is an A-owned transaction: update must bump the same guild revision.
-- Existing panel pointer is never reset by a config edit.
CREATE FUNCTION community_clips.discord_config_revision() RETURNS trigger LANGUAGE plpgsql AS $$
BEGIN
 UPDATE community_clips.guild_settings SET revision=revision+1 WHERE guild_id=NEW.guild_id;
 RETURN NEW;
END $$;
CREATE TRIGGER discord_config_revision AFTER INSERT OR UPDATE ON community_clips.discord_config
 FOR EACH ROW EXECUTE FUNCTION community_clips.discord_config_revision();

CREATE FUNCTION community_clips.discord_event_valid(g text,e uuid,gen bigint)
RETURNS boolean LANGUAGE sql AS $$
 SELECT EXISTS(SELECT 1 FROM community_clips.outbox o JOIN community_clips.guild_settings s USING(guild_id)
 WHERE o.guild_id=g AND o.event_id=e AND o.lease_generation=gen
 AND o.lease_until>clock_timestamp() AND o.delivered_at IS NULL AND NOT o.dead_letter AND s.enabled
 AND o.event_type IN ('discord.announce','creator.notify'));
$$;

-- Check canonical operation against the actual leased event, never client data.
CREATE FUNCTION community_clips.discord_gate(g text,k text,t text,e uuid,gen bigint,rev bigint,owner_actor text)
RETURNS boolean LANGUAGE plpgsql AS $$
DECLARE s community_clips.guild_settings%ROWTYPE; cfg community_clips.discord_config%ROWTYPE;
 o community_clips.outbox%ROWTYPE; pub community_clips.publications%ROWTYPE; pid uuid;
BEGIN
 SELECT * INTO s FROM community_clips.guild_settings WHERE guild_id=g FOR UPDATE;
 IF NOT FOUND OR NOT s.enabled OR s.revision<>rev THEN RETURN false; END IF;
 SELECT * INTO cfg FROM community_clips.discord_config WHERE guild_id=g;
 IF NOT FOUND THEN RETURN false; END IF;
 IF e IS NULL THEN
  RETURN owner_actor IS NOT NULL AND owner_actor=s.owner_id AND k='panel:'||rev::text
   AND t=cfg.submit_channel_id AND cfg.readonly_verified
   AND EXISTS(SELECT 1 FROM community_clips.license_versions l WHERE l.guild_id=g AND l.version=s.current_license_version AND l.approved_at IS NOT NULL)
   AND NOT EXISTS(SELECT 1 FROM community_clips.discord_panels p WHERE p.guild_id=g AND p.channel_id<>t);
 END IF;
 IF NOT community_clips.discord_event_valid(g,e,gen) THEN RETURN false; END IF;
 SELECT * INTO o FROM community_clips.outbox WHERE guild_id=g AND event_id=e;
 pid:=(o.payload->>'publication_id')::uuid;
 SELECT * INTO pub FROM community_clips.publications WHERE guild_id=g AND publication_id=pid;
 IF NOT FOUND OR pub.state<>'public' OR pub.privacy<>'public' OR pub.video_id IS NULL OR pub.public_url IS NULL
   OR pub.public_url IS DISTINCT FROM o.payload->>'public_url' THEN RETURN false; END IF;
 IF o.event_type='discord.announce' THEN
  RETURN t=cfg.announce_channel_id AND k IN ('announce:'||pid::text,'poll:'||pid::text);
 END IF;
 RETURN k='dm:'||pid::text||':'||(o.payload->>'creator_id') AND t ~ '^[1-9][0-9]{0,19}$'
 AND EXISTS(SELECT 1 FROM community_clips.publication_items i JOIN community_clips.effective_grants a USING(guild_id,grant_id)
  WHERE i.guild_id=g AND i.publication_id=pid AND a.creator_id=o.payload->>'creator_id');
END $$;

CREATE FUNCTION community_clips.discord_claim(g text,k text,t text,b jsonb,e uuid,gen bigint,rev bigint,owner_actor text)
RETURNS TABLE(result text,lease text) LANGUAGE plpgsql AS $$
DECLARE r community_clips.discord_effects%ROWTYPE; fp bytea:=sha256(convert_to(b::text,'UTF8'));
BEGIN
 IF community_clips.discord_gate(g,k,t,e,gen,rev,owner_actor) IS DISTINCT FROM true THEN RETURN QUERY SELECT 'denied'::text,NULL::text; RETURN; END IF;
 -- Panel: do not start another revision while an earlier side effect is uncertain.
 IF e IS NULL THEN
   UPDATE community_clips.discord_effects SET state='uncertain',updated_at=clock_timestamp()
    WHERE guild_id=g AND operation LIKE 'panel:%' AND state='sending' AND lease_until<=clock_timestamp();
   IF EXISTS(SELECT 1 FROM community_clips.discord_effects WHERE guild_id=g AND operation LIKE 'panel:%' AND operation<>k AND state='uncertain') THEN
    RETURN QUERY SELECT 'uncertain'::text,NULL::text; RETURN;
   END IF;
   IF EXISTS(SELECT 1 FROM community_clips.discord_effects WHERE guild_id=g AND operation LIKE 'panel:%' AND operation<>k AND state IN ('claimed','sending') AND lease_until>clock_timestamp()) THEN
    RETURN QUERY SELECT 'busy'::text,NULL::text; RETURN;
   END IF;
 END IF;
 SELECT * INTO r FROM community_clips.discord_effects WHERE guild_id=g AND operation=k FOR UPDATE;
 IF FOUND THEN
  IF r.target<>t OR r.fingerprint<>fp THEN RETURN QUERY SELECT 'conflict'::text,NULL::text; RETURN; END IF;
  IF r.state IN ('sent','skipped','uncertain') THEN RETURN QUERY SELECT r.state,NULL::text; RETURN; END IF;
  IF r.state IN ('claimed','sending') AND r.lease_until>clock_timestamp() THEN RETURN QUERY SELECT 'busy'::text,NULL::text; RETURN; END IF;
  IF r.state='sending' THEN
   UPDATE community_clips.discord_effects SET state='uncertain',updated_at=clock_timestamp() WHERE guild_id=g AND operation=k;
   RETURN QUERY SELECT 'uncertain'::text,NULL::text; RETURN;
  END IF;
  UPDATE community_clips.discord_effects SET state='claimed',generation=generation+1,
   lease_until=clock_timestamp()+interval '45 seconds',event_id=e,event_generation=gen,config_revision=rev,updated_at=clock_timestamp()
   WHERE guild_id=g AND operation=k RETURNING * INTO r;
 ELSE
  INSERT INTO community_clips.discord_effects(guild_id,operation,target,fingerprint,expected_body,state,lease_until,event_id,event_generation,config_revision)
   VALUES(g,k,t,fp,b,'claimed',clock_timestamp()+interval '45 seconds',e,gen,rev) RETURNING * INTO r;
 END IF;
 RETURN QUERY SELECT 'acquired'::text,r.generation::text;
END $$;

-- Transition to sending BEFORE external call. A crash after this point requires
-- reconciliation; a crash before it is a safe retry. No SQL transaction spans HTTP.
CREATE FUNCTION community_clips.discord_start(g text,k text,t text,b jsonb,lease bigint,e uuid,gen bigint,rev bigint,owner_actor text)
RETURNS boolean LANGUAGE plpgsql AS $$
BEGIN
 IF community_clips.discord_gate(g,k,t,e,gen,rev,owner_actor) IS DISTINCT FROM true THEN RETURN false; END IF;
 UPDATE community_clips.discord_effects SET state='sending',updated_at=clock_timestamp()
 WHERE guild_id=g AND operation=k AND target=t AND fingerprint=sha256(convert_to(b::text,'UTF8'))
 AND generation=lease AND state='claimed' AND lease_until>clock_timestamp()
 AND event_id IS NOT DISTINCT FROM e AND event_generation IS NOT DISTINCT FROM gen AND config_revision=rev;
 RETURN FOUND;
END $$;
CREATE FUNCTION community_clips.discord_finish(g text,k text,lease bigint,result text,msg text)
RETURNS boolean LANGUAGE plpgsql AS $$
DECLARE r community_clips.discord_effects%ROWTYPE;
BEGIN
 PERFORM 1 FROM community_clips.guild_settings WHERE guild_id=g FOR UPDATE;
 IF result NOT IN ('sent','retry','skipped','uncertain') OR (result='sent')<>(msg IS NOT NULL)
 OR (msg IS NOT NULL AND msg !~ '^[1-9][0-9]{0,19}$') THEN RETURN false; END IF;
 SELECT * INTO r FROM community_clips.discord_effects WHERE guild_id=g AND operation=k AND generation=lease FOR UPDATE;
 IF NOT FOUND OR r.lease_until<=clock_timestamp() OR r.state NOT IN ('claimed','sending')
 OR (result='sent' AND r.state<>'sending') THEN RETURN false; END IF;
 -- A late successful response is evidence, not authorization to make another write.
 -- Require current outbox lease to finalize, otherwise keep sending for reconciliation.
 IF r.event_id IS NOT NULL AND NOT community_clips.discord_event_valid(g,r.event_id,r.event_generation) THEN RETURN false; END IF;
 IF k LIKE 'panel:%' AND result='sent' THEN
  INSERT INTO community_clips.discord_panels(guild_id,channel_id,message_id,config_revision)
   VALUES(g,r.target,msg,r.config_revision)
   ON CONFLICT(guild_id) DO UPDATE SET message_id=excluded.message_id,config_revision=excluded.config_revision
   WHERE community_clips.discord_panels.channel_id=excluded.channel_id
   AND community_clips.discord_panels.message_id=excluded.message_id
   AND community_clips.discord_panels.config_revision<=excluded.config_revision;
  IF NOT FOUND THEN RETURN false; END IF;
 END IF;
 UPDATE community_clips.discord_effects SET state=result,message_id=msg,updated_at=clock_timestamp()
 WHERE guild_id=g AND operation=k AND generation=lease;
 RETURN FOUND;
END $$;

-- Only an authenticated, owner-authorized reconciler may call this after
-- verifying the external bot message in the exact destination (and operation
-- correlation). An absent/ambiguous message is NEVER sufficient to resend.
CREATE FUNCTION community_clips.discord_reconcile_sent(g text,k text,lease bigint,t text,b jsonb,msg text,owner_actor text)
RETURNS boolean LANGUAGE plpgsql AS $$
DECLARE r community_clips.discord_effects%ROWTYPE;
BEGIN
 PERFORM 1 FROM community_clips.guild_settings WHERE guild_id=g AND owner_id=owner_actor FOR UPDATE;
 IF NOT FOUND OR msg !~ '^[1-9][0-9]{0,19}$' THEN RETURN false; END IF;
 SELECT * INTO r FROM community_clips.discord_effects WHERE guild_id=g AND operation=k AND generation=lease
 AND target=t AND fingerprint=sha256(convert_to(b::text,'UTF8')) FOR UPDATE;
 IF NOT FOUND OR NOT (r.state='uncertain' OR (r.state='sending' AND r.lease_until<=clock_timestamp())) THEN RETURN false; END IF;
 IF k LIKE 'panel:%' THEN
  INSERT INTO community_clips.discord_panels VALUES(g,t,msg,r.config_revision)
  ON CONFLICT(guild_id) DO UPDATE SET message_id=excluded.message_id,config_revision=excluded.config_revision
   WHERE community_clips.discord_panels.channel_id=t AND community_clips.discord_panels.message_id=msg
   AND community_clips.discord_panels.config_revision<=excluded.config_revision;
  IF NOT FOUND THEN RETURN false; END IF;
 END IF;
 UPDATE community_clips.discord_effects SET state='sent',message_id=msg,updated_at=clock_timestamp() WHERE guild_id=g AND operation=k;
 RETURN FOUND;
END $$;
-- Recheck after REST read preflight, immediately before external write.
CREATE FUNCTION community_clips.discord_recheck(g text,k text,t text,b jsonb,lease bigint,e uuid,gen bigint,rev bigint,owner_actor text)
RETURNS boolean LANGUAGE plpgsql AS $$
BEGIN
 IF community_clips.discord_gate(g,k,t,e,gen,rev,owner_actor) IS DISTINCT FROM true THEN RETURN false; END IF;
 RETURN EXISTS(SELECT 1 FROM community_clips.discord_effects
 WHERE guild_id=g AND operation=k AND target=t AND fingerprint=sha256(convert_to(b::text,'UTF8'))
 AND generation=lease AND state='sending' AND lease_until>clock_timestamp()
 AND event_id IS NOT DISTINCT FROM e AND event_generation IS NOT DISTINCT FROM gen AND config_revision=rev);
END $$;
-- Non-secret, stable message correlation across restarts and config revisions.
CREATE FUNCTION community_clips.discord_nonce(g text,k text) RETURNS text LANGUAGE sql IMMUTABLE STRICT AS $$
 SELECT left(encode(sha256(convert_to(g||chr(31)||k,'UTF8')),'hex'),25);
$$;
-- Retire old pointer ONLY after owner explicitly retires old message and the
-- reconciler has verified exact old message disabled or definitively absent.
-- No destructive operation on Discord here. Receipt history remains.
CREATE FUNCTION community_clips.discord_retire_pointer(g text,old_channel text,old_message text,owner_actor text)
RETURNS boolean LANGUAGE plpgsql AS $$
BEGIN
 PERFORM 1 FROM community_clips.guild_settings WHERE guild_id=g AND owner_id=owner_actor FOR UPDATE;
 IF NOT FOUND THEN RETURN false; END IF;
 IF NOT EXISTS(SELECT 1 FROM community_clips.discord_config WHERE guild_id=g AND submit_channel_id<>old_channel)
 OR EXISTS(SELECT 1 FROM community_clips.discord_effects WHERE guild_id=g AND operation LIKE 'panel:%'
 AND (state='uncertain' OR state='sending' OR (state='claimed' AND lease_until>clock_timestamp())))
 THEN RETURN false; END IF;
 DELETE FROM community_clips.discord_panels WHERE guild_id=g AND channel_id=old_channel AND message_id=old_message;
 RETURN FOUND;
END $$;

INSERT INTO core.privacy_field_registry(schema_name,table_name,column_name,data_category,retention_action,erasure_action,owner_service,reason)
VALUES ('community_clips','discord_effects','target','user_id','expire_with_domain','manual_review','dl-community-clips','Discord effect destination'),
 ('community_clips','discord_effects','operation','pseudonym','expire_with_domain','manual_review','dl-community-clips','Idempotent Discord effect; creator ID in DM key'),
 ('community_clips','discord_effects','expected_body','json_payload','expire_with_domain','manual_review','dl-community-clips','Generated message snapshot for reconciliation; never raw interactions or signed attachment URLs'),
 ('community_clips','discord_effects','fingerprint','content_hash','expire_with_domain','retain_hash_only','dl-community-clips','Delivery payload identity'),
 ('community_clips','discord_effects','message_id','pseudonym','expire_with_domain','manual_review','dl-community-clips','External receipt');
