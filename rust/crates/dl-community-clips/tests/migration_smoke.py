"""Local, throwaway PostgreSQL test. No DSN, external service or production DB."""
import pathlib
import subprocess
import tempfile

ROOT = pathlib.Path(__file__).resolve().parents[2] / "dl-central-db" / "migrations"
BINDIR = pathlib.Path(subprocess.check_output(["pg_config", "--bindir"], text=True).strip())
MIGRATION = ROOT / "20261206100000_community_clips.sql"
REGISTRY = (ROOT / "2026072416_privacy_field_registry.sql").read_text()
# Exact registry DDL from the earlier migration; the full central migration
# chain is tested separately by tests/db.rs using the repository harness.
DDL = REGISTRY.split("CREATE TABLE IF NOT EXISTS core.privacy_field_registry", 1)[1].split(";", 1)[0]

def run(args, **kwargs):
    return subprocess.run(args, check=True, text=True, **kwargs)

with tempfile.TemporaryDirectory(prefix="community-clips-a-") as tmp:
    root = pathlib.Path(tmp)
    data = root / "data"
    run([str(BINDIR / "initdb"), "-D", str(data), "--auth=trust", "--no-locale", "--encoding=UTF8"], stdout=subprocess.DEVNULL)
    ctl = [str(BINDIR / "pg_ctl"), "-D", str(data)]
    run(ctl + ["-l", str(root / "postgres.log"), "-o", f"-k {root} -c listen_addresses='' -p 5432", "-w", "start"], stdout=subprocess.DEVNULL)
    try:
        psql = [str(BINDIR / "psql"), "-X", "-h", str(root), "-p", "5432", "-d", "postgres", "-v", "ON_ERROR_STOP=1", "-q"]
        run(psql, input="CREATE SCHEMA core; CREATE TABLE core.privacy_field_registry" + DDL + ";")
        run(psql + ["-f", str(MIGRATION)])
        for migration in ("20261206100100_community_clips_ingress.sql", "20261206100200_community_clips_editorial.sql", "20261206100300_community_clips_privacy.sql"):
            run(psql + ["-f", str(ROOT / migration)])
        run(psql, input="""
INSERT INTO community_clips.guild_settings(guild_id,owner_id) VALUES ('123','42'),('456','42');
INSERT INTO community_clips.license_versions
VALUES('123','fixture','fixture',sha256(convert_to('fixture','UTF8')),now());
UPDATE community_clips.guild_settings SET enabled=true,current_license_version='fixture' WHERE guild_id='123';
SELECT community_clips.observe_eligibility('123','twitch:123',true,clock_timestamp());
INSERT INTO community_clips.grant_events(guild_id,event_id,grant_id,kind,creator_id,actor_id,mode,license_version,effective_from,revision,idempotency_key)
VALUES('123','00000000-0000-4000-8000-000000000001','00000000-0000-4000-8000-000000000002','grant','twitch:123','discord:42','auto','fixture',now(),1,'grant-1');
INSERT INTO community_clips.sources(guild_id,provider,source_id,game_id,created_at,title,width,height)
VALUES ('123','twitch','fixture','2132205352',now(),'fixture',1920,1080),
       ('456','twitch','fixture','2132205352',now(),'fixture',1920,1080);
DO $$
BEGIN
  BEGIN
    UPDATE community_clips.grant_events SET actor_id='changed';
    RAISE EXCEPTION 'grant evidence mutable';
  EXCEPTION WHEN check_violation THEN NULL;
  END;
  BEGIN
    INSERT INTO community_clips.guild_clips(guild_id,clip_id,provider,source_id,grant_id,credit_snapshot,rights,editorial,asset)
    VALUES('456','00000000-0000-4000-8000-000000000003','twitch','fixture','00000000-0000-4000-8000-000000000002','{}','active','inbox','ready');
    RAISE EXCEPTION 'cross-tenant grant accepted';
  EXCEPTION WHEN foreign_key_violation THEN NULL;
  END;
END $$;
INSERT INTO community_clips.guild_clips(guild_id,clip_id,provider,source_id,grant_id,credit_snapshot,rights,editorial,asset)
VALUES('123','00000000-0000-4000-8000-000000000003','twitch','fixture','00000000-0000-4000-8000-000000000002','{}','active','inbox','ready');
INSERT INTO community_clips.projects(guild_id,project_id,title,state)
VALUES('123','00000000-0000-4000-8000-000000000004','fixture','ready');
INSERT INTO community_clips.project_items(guild_id,item_id,project_id,clip_id,position)
VALUES('123','00000000-0000-4000-8000-000000000005','00000000-0000-4000-8000-000000000004','00000000-0000-4000-8000-000000000003',1);
INSERT INTO community_clips.publications(guild_id,publication_id,project_id,manifest_hash,target_channel_ref,state,idempotency_key)
VALUES('123','00000000-0000-4000-8000-000000000006','00000000-0000-4000-8000-000000000004',repeat('a',64),'fixture','uploading','publish-1');
INSERT INTO community_clips.publication_items VALUES('123','00000000-0000-4000-8000-000000000006','00000000-0000-4000-8000-000000000003','00000000-0000-4000-8000-000000000002',1,'{}',1);
DO $$ BEGIN
 IF NOT community_clips.project_use_gate('123','00000000-0000-4000-8000-000000000004',1) THEN RAISE EXCEPTION 'valid project denied'; END IF;
 IF community_clips.project_use_gate('456','00000000-0000-4000-8000-000000000004',1) THEN RAISE EXCEPTION 'cross-guild allowed'; END IF;
 IF community_clips.project_use_gate('123','00000000-0000-4000-8000-000000000004',2) THEN RAISE EXCEPTION 'stale revision allowed'; END IF;
END $$;
INSERT INTO community_clips.grant_events(guild_id,event_id,grant_id,kind,creator_id,actor_id,mode,license_version,effective_from,revision,idempotency_key)
SELECT guild_id,'00000000-0000-4000-8000-000000000007',grant_id,'revoke',creator_id,'discord:42',mode,license_version,effective_from,2,'revoke-1' FROM community_clips.effective_grants;
DO $$ BEGIN
 IF community_clips.project_use_gate('123','00000000-0000-4000-8000-000000000004',2) THEN RAISE EXCEPTION 'revoked rights allowed'; END IF;
 IF (SELECT state FROM community_clips.publications WHERE guild_id='123') <> 'uncertain' THEN RAISE EXCEPTION 'in-flight not marked uncertain'; END IF;
 IF (SELECT lease_generation FROM community_clips.publications WHERE guild_id='123') <> 1 THEN RAISE EXCEPTION 'lease not invalidated'; END IF;
 IF (SELECT count(*) FROM community_clips.outbox WHERE guild_id='123') <> 3 THEN RAISE EXCEPTION 'wrong outbox count'; END IF;
 IF (SELECT count(*) FROM core.privacy_field_registry WHERE schema_name='community_clips') < 14 THEN RAISE EXCEPTION 'missing privacy registry'; END IF;
END $$;
DO $$
DECLARE e community_clips.outbox%ROWTYPE;
BEGIN
 SELECT * INTO e FROM community_clips.claim_outbox('123',30);
 IF e.event_id IS NULL THEN RAISE EXCEPTION 'lease missing'; END IF;
 IF community_clips.ack_outbox('456',e.event_id,e.lease_generation) THEN RAISE EXCEPTION 'cross-tenant ack'; END IF;
 IF community_clips.ack_outbox('123',e.event_id,e.lease_generation+1) THEN RAISE EXCEPTION 'wrong generation ack'; END IF;
 IF NOT community_clips.ack_outbox('123',e.event_id,e.lease_generation) THEN RAISE EXCEPTION 'valid ack denied'; END IF;
 IF community_clips.ack_outbox('123',e.event_id,e.lease_generation) THEN RAISE EXCEPTION 'duplicate ack'; END IF;
END $$;
INSERT INTO community_clips.grant_events(guild_id,event_id,grant_id,kind,creator_id,actor_id,mode,license_version,effective_from,revision,idempotency_key)
VALUES('123','00000000-0000-4000-8000-000000000011','00000000-0000-4000-8000-000000000012','grant','twitch:123','discord:42','auto','fixture',now(),1,'grant-2');
INSERT INTO community_clips.sources(guild_id,provider,source_id,game_id,created_at,title,width,height)
VALUES ('123','twitch','fixture2','2132205352',now(),'fixture',1920,1080);
INSERT INTO community_clips.guild_clips(guild_id,clip_id,provider,source_id,grant_id,credit_snapshot,rights,editorial,asset)
VALUES('123','00000000-0000-4000-8000-000000000013','twitch','fixture2','00000000-0000-4000-8000-000000000012','{}','active','inbox','ready');
DO $$ BEGIN
 IF community_clips.withdraw_clip('123','00000000-0000-4000-8000-000000000013',1,'discord:42','fixture-request',false) IS DISTINCT FROM 2::bigint THEN RAISE EXCEPTION 'withdraw failed'; END IF;
 IF (SELECT rights FROM community_clips.guild_clips WHERE clip_id='00000000-0000-4000-8000-000000000013') <> 'revoked' THEN RAISE EXCEPTION 'withdraw not persisted'; END IF;
END $$;
""")
        print("PASS: migration, grant immutability, cross-tenant FK, gate/CAS, revoke, uncertain, outbox lease, clip withdrawal, registry")
    finally:
        run(ctl + ["-m", "fast", "-w", "stop"], stdout=subprocess.DEVNULL)
