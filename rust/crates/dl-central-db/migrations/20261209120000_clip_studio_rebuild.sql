CREATE SCHEMA clip_studio;

CREATE TABLE clip_studio.license_versions (
    version text PRIMARY KEY CHECK (version <> ''),
    text text NOT NULL CHECK (text <> ''),
    text_hash bytea NOT NULL CHECK (octet_length(text_hash) = 32),
    created_at timestamptz NOT NULL DEFAULT now()
);

CREATE TABLE clip_studio.settings (
    guild_id bigint PRIMARY KEY CHECK (guild_id > 0),
    cutter_role_id bigint CHECK (cutter_role_id > 0),
    mod_role_id bigint CHECK (mod_role_id > 0),
    submit_channel_id bigint CHECK (submit_channel_id > 0),
    announce_channel_id bigint CHECK (announce_channel_id > 0),
    team_channel_id bigint CHECK (team_channel_id > 0),
    community_name text,
    pitch text,
    invite_url text,
    hashtags text[] NOT NULL DEFAULT '{}',
    license_version text REFERENCES clip_studio.license_versions(version),
    enabled boolean NOT NULL DEFAULT false,
    revision bigint NOT NULL DEFAULT 1 CHECK (revision > 0),
    updated_at timestamptz NOT NULL DEFAULT now()
);

CREATE TABLE clip_studio.consents (
    id bigint GENERATED ALWAYS AS IDENTITY PRIMARY KEY,
    subject_kind text NOT NULL CHECK (subject_kind IN ('discord', 'twitch')),
    subject_id text NOT NULL CHECK (subject_id ~ '^[1-9][0-9]*$'),
    mode text NOT NULL CHECK (mode IN ('manual', 'auto')),
    license_version text NOT NULL REFERENCES clip_studio.license_versions(version),
    range_from timestamptz,
    range_to timestamptz,
    granted_at timestamptz NOT NULL DEFAULT now(),
    revoked_at timestamptz,
    keep_until timestamptz,
    CHECK (range_to IS NULL OR range_from IS NULL OR range_from <= range_to),
    CHECK (revoked_at IS NULL OR revoked_at >= granted_at)
);

CREATE UNIQUE INDEX consents_one_active_idx
    ON clip_studio.consents (subject_kind, subject_id, mode)
    WHERE revoked_at IS NULL;

CREATE TABLE clip_studio.clips (
    id bigint GENERATED ALWAYS AS IDENTITY PRIMARY KEY,
    guild_id bigint NOT NULL REFERENCES clip_studio.settings(guild_id),
    source_kind text NOT NULL CHECK (source_kind IN ('file', 'twitch', 'medal', 'youtube')),
    source_url text,
    external_id text,
    creator_discord_id bigint CHECK (creator_discord_id > 0),
    broadcaster_id text CHECK (broadcaster_id ~ '^[1-9][0-9]*$'),
    credit_name text NOT NULL,
    profile_url text,
    consent_id bigint REFERENCES clip_studio.consents(id),
    state text NOT NULL,
    width integer CHECK (width > 0),
    height integer CHECK (height > 0),
    duration_ms integer CHECK (duration_ms > 0),
    sha256 bytea CHECK (octet_length(sha256) = 32),
    media_path text,
    note text,
    tags text[] NOT NULL DEFAULT '{}',
    submitted_at timestamptz NOT NULL DEFAULT now(),
    media_delete_after timestamptz,
    revision bigint NOT NULL DEFAULT 1 CHECK (revision > 0),
    UNIQUE (source_kind, external_id)
);

CREATE INDEX clips_guild_state_idx ON clip_studio.clips (guild_id, state, id DESC);
CREATE INDEX clips_creator_idx ON clip_studio.clips (creator_discord_id) WHERE creator_discord_id IS NOT NULL;
CREATE INDEX clips_broadcaster_idx ON clip_studio.clips (broadcaster_id) WHERE broadcaster_id IS NOT NULL;
CREATE INDEX clips_media_delete_idx ON clip_studio.clips (media_delete_after) WHERE media_delete_after IS NOT NULL;

CREATE TABLE clip_studio.projects (
    id bigint GENERATED ALWAYS AS IDENTITY PRIMARY KEY,
    guild_id bigint NOT NULL REFERENCES clip_studio.settings(guild_id),
    title text NOT NULL,
    intro text,
    state text NOT NULL DEFAULT 'open' CHECK (state IN ('open', 'completed', 'published')),
    assignee_id bigint CHECK (assignee_id > 0),
    created_at timestamptz NOT NULL DEFAULT now(),
    updated_at timestamptz NOT NULL DEFAULT now(),
    completed_at timestamptz,
    revision bigint NOT NULL DEFAULT 1 CHECK (revision > 0)
);

CREATE INDEX projects_guild_state_idx ON clip_studio.projects (guild_id, state, updated_at DESC);

CREATE TABLE clip_studio.project_items (
    project_id bigint NOT NULL REFERENCES clip_studio.projects(id) ON DELETE CASCADE,
    clip_id bigint NOT NULL REFERENCES clip_studio.clips(id),
    position integer NOT NULL CHECK (position > 0),
    PRIMARY KEY (project_id, clip_id),
    UNIQUE (project_id, position) DEFERRABLE INITIALLY DEFERRED
);

CREATE INDEX project_items_clip_idx ON clip_studio.project_items (clip_id);

CREATE TABLE clip_studio.publications (
    id bigint GENERATED ALWAYS AS IDENTITY PRIMARY KEY,
    project_id bigint NOT NULL REFERENCES clip_studio.projects(id),
    video_id text,
    state text NOT NULL DEFAULT 'uploading'
        CHECK (state IN ('uploading', 'private', 'scheduled', 'public', 'failed', 'cleaned')),
    publish_at timestamptz,
    public_at timestamptz,
    content_hash bytea CHECK (octet_length(content_hash) = 32),
    final_path text,
    final_delete_after timestamptz,
    vote_closes_at timestamptz,
    vote_result_posted_at timestamptz,
    created_at timestamptz NOT NULL DEFAULT now(),
    revision bigint NOT NULL DEFAULT 1 CHECK (revision > 0)
);

CREATE UNIQUE INDEX publications_video_idx ON clip_studio.publications (video_id) WHERE video_id IS NOT NULL;
CREATE INDEX publications_project_idx ON clip_studio.publications (project_id);

CREATE TABLE clip_studio.publication_items (
    publication_id bigint NOT NULL REFERENCES clip_studio.publications(id) ON DELETE CASCADE,
    position integer NOT NULL CHECK (position > 0),
    clip_id bigint NOT NULL,
    creator_discord_id bigint CHECK (creator_discord_id > 0),
    broadcaster_id text CHECK (broadcaster_id ~ '^[1-9][0-9]*$'),
    credit_name text NOT NULL,
    profile_url text,
    consent_id bigint,
    license_version text NOT NULL REFERENCES clip_studio.license_versions(version),
    clip_sha256 bytea CHECK (octet_length(clip_sha256) = 32),
    PRIMARY KEY (publication_id, position),
    UNIQUE (publication_id, clip_id)
);

CREATE TABLE clip_studio.ballots (
    publication_id bigint NOT NULL REFERENCES clip_studio.publications(id) ON DELETE CASCADE,
    voter_id bigint NOT NULL CHECK (voter_id > 0),
    clip_id bigint NOT NULL,
    updated_at timestamptz NOT NULL DEFAULT now(),
    PRIMARY KEY (publication_id, voter_id),
    FOREIGN KEY (publication_id, clip_id) REFERENCES clip_studio.publication_items(publication_id, clip_id) ON DELETE CASCADE
);

CREATE INDEX ballots_voter_idx ON clip_studio.ballots (voter_id);

CREATE TABLE clip_studio.outbox (
    id bigint GENERATED ALWAYS AS IDENTITY PRIMARY KEY,
    lane text NOT NULL CHECK (lane IN ('fast', 'media')),
    kind text NOT NULL,
    ref_id bigint NOT NULL,
    due_at timestamptz NOT NULL DEFAULT now(),
    attempts integer NOT NULL DEFAULT 0 CHECK (attempts >= 0),
    last_error text,
    done_at timestamptz,
    created_at timestamptz NOT NULL DEFAULT now(),
    UNIQUE (kind, ref_id)
);

CREATE INDEX outbox_due_idx ON clip_studio.outbox (lane, due_at) WHERE done_at IS NULL;

CREATE TABLE clip_studio.erasures (
    id bigint GENERATED ALWAYS AS IDENTITY PRIMARY KEY,
    subject_tag bytea NOT NULL CHECK (octet_length(subject_tag) = 32),
    scope text NOT NULL,
    requested_at timestamptz NOT NULL DEFAULT now(),
    completed_at timestamptz,
    keep_until timestamptz
);

CREATE INDEX erasures_subject_idx ON clip_studio.erasures (subject_tag);

CREATE TABLE clip_studio.import_blocks (
    id bigint GENERATED ALWAYS AS IDENTITY PRIMARY KEY,
    subject_tag bytea NOT NULL CHECK (octet_length(subject_tag) = 32),
    kind text NOT NULL,
    created_at timestamptz NOT NULL DEFAULT now(),
    lifted_at timestamptz,
    CHECK (lifted_at IS NULL OR lifted_at >= created_at)
);

CREATE UNIQUE INDEX import_blocks_active_idx
    ON clip_studio.import_blocks (subject_tag, kind)
    WHERE lifted_at IS NULL;

CREATE TABLE clip_studio.audit (
    id bigint GENERATED ALWAYS AS IDENTITY PRIMARY KEY,
    actor_id bigint CHECK (actor_id > 0),
    action text NOT NULL,
    target text NOT NULL,
    detail jsonb NOT NULL DEFAULT '{}'::jsonb,
    at timestamptz NOT NULL DEFAULT now()
);

CREATE INDEX audit_actor_idx ON clip_studio.audit (actor_id) WHERE actor_id IS NOT NULL;
CREATE INDEX audit_at_idx ON clip_studio.audit (at);

REVOKE ALL ON SCHEMA clip_studio FROM PUBLIC;
REVOKE ALL ON ALL TABLES IN SCHEMA clip_studio FROM PUBLIC;

DO $carry$
DECLARE
    source_rows bigint;
    copied_rows bigint;
BEGIN
    SELECT count(*) INTO source_rows FROM community_clips.guild_settings;
    IF source_rows > 1 THEN
        RAISE EXCEPTION 'clip_studio carry-over expects at most one guild, found %', source_rows;
    END IF;

    INSERT INTO clip_studio.license_versions (version, text, text_hash, created_at)
    SELECT lv.version, lv.wording, lv.wording_hash, COALESCE(lv.approved_at, now())
      FROM community_clips.guild_settings gs
      JOIN community_clips.license_versions lv
        ON lv.guild_id = gs.guild_id AND lv.version = gs.current_license_version;

    INSERT INTO clip_studio.settings (
        guild_id, cutter_role_id, mod_role_id, submit_channel_id, announce_channel_id,
        team_channel_id, community_name, pitch, invite_url, hashtags, license_version, enabled
    )
    SELECT gs.guild_id::bigint,
           NULLIF(gs.cutter_role_id, '')::bigint,
           NULLIF(gs.moderator_role_id, '')::bigint,
           NULLIF(dc.submit_channel_id, '')::bigint,
           NULLIF(dc.announce_channel_id, '')::bigint,
           NULLIF(dc.team_channel_id, '')::bigint,
           gs.community_name,
           gs.community_pitch,
           gs.invite_url,
           gs.standard_hashtags,
           (SELECT lv.version FROM clip_studio.license_versions lv WHERE lv.version = gs.current_license_version),
           gs.enabled
      FROM community_clips.guild_settings gs
      LEFT JOIN community_clips.discord_config dc ON dc.guild_id = gs.guild_id;

    SELECT count(*) INTO copied_rows FROM clip_studio.settings;
    IF copied_rows <> source_rows THEN
        RAISE EXCEPTION 'clip_studio carry-over copied % of % settings rows', copied_rows, source_rows;
    END IF;
END
$carry$;

DROP TRIGGER scout_recovery_epoch ON community.scout_privacy_epochs;
DROP TRIGGER scout_recovery_pending ON community.scout_privacy_outbox;
DROP TRIGGER scout_recovery_ack ON community.scout_privacy_ack_receipts;

DELETE FROM core.privacy_field_registry
 WHERE schema_name = 'community_clips'
    OR (schema_name = 'clips' AND table_name IN (
        'clip_votings', 'clip_voting_entries', 'clip_votes', 'clip_submission_replays',
        'clip_contest_results', 'clip_windows', 'clip_submissions', 'clip_window_submissions',
        'clip_contests', 'clip_contest_submissions'));

DROP TABLE
    clips.clip_votes,
    clips.clip_voting_entries,
    clips.clip_votings,
    clips.clip_contest_results,
    clips.clip_window_submissions,
    clips.clip_contest_submissions,
    clips.clip_submission_replays,
    clips.clip_submissions,
    clips.clip_windows,
    clips.clip_contests;

DROP FUNCTION clips.protect_twitch_submitter_privacy();

DO $outside$
DECLARE
    outside text;
BEGIN
    SELECT string_agg(DISTINCT pg_describe_object(d.classid, d.objid, d.objsubid), ', ')
      INTO outside
      FROM pg_depend d
      LEFT JOIN pg_class rel ON d.classid = 'pg_class'::regclass AND rel.oid = d.objid
      LEFT JOIN pg_constraint con ON d.classid = 'pg_constraint'::regclass AND con.oid = d.objid
      LEFT JOIN pg_trigger trg ON d.classid = 'pg_trigger'::regclass AND trg.oid = d.objid
      LEFT JOIN pg_rewrite rw ON d.classid = 'pg_rewrite'::regclass AND rw.oid = d.objid
      LEFT JOIN pg_attrdef ad ON d.classid = 'pg_attrdef'::regclass AND ad.oid = d.objid
      LEFT JOIN pg_policy pol ON d.classid = 'pg_policy'::regclass AND pol.oid = d.objid
      LEFT JOIN pg_proc fn ON d.classid = 'pg_proc'::regclass AND fn.oid = d.objid
      LEFT JOIN pg_type ty ON d.classid = 'pg_type'::regclass AND ty.oid = d.objid
      LEFT JOIN pg_class owner_rel ON owner_rel.oid = COALESCE(rel.oid, con.conrelid, trg.tgrelid, rw.ev_class, ad.adrelid, pol.polrelid, ty.typrelid)
     WHERE d.deptype IN ('n', 'a')
       AND (
            (d.refclassid = 'pg_class'::regclass AND d.refobjid IN (SELECT oid FROM pg_class WHERE relnamespace = 'community_clips'::regnamespace))
         OR (d.refclassid = 'pg_proc'::regclass AND d.refobjid IN (SELECT oid FROM pg_proc WHERE pronamespace = 'community_clips'::regnamespace))
         OR (d.refclassid = 'pg_type'::regclass AND d.refobjid IN (SELECT oid FROM pg_type WHERE typnamespace = 'community_clips'::regnamespace))
       )
       AND COALESCE(owner_rel.relnamespace, fn.pronamespace, ty.typnamespace, 0) <> 'community_clips'::regnamespace
       AND NOT (d.classid = 'pg_type'::regclass AND ty.typelem IN (SELECT oid FROM pg_type WHERE typnamespace = 'community_clips'::regnamespace));
    IF outside IS NOT NULL THEN
        RAISE EXCEPTION 'objects outside community_clips still depend on it: %', outside;
    END IF;

    SELECT string_agg(p.oid::regprocedure::text, ', ')
      INTO outside
      FROM pg_proc p
     WHERE p.pronamespace NOT IN ('community_clips'::regnamespace, 'pg_catalog'::regnamespace, 'information_schema'::regnamespace)
       AND p.prosrc ILIKE '%community\_clips.%';
    IF outside IS NOT NULL THEN
        RAISE EXCEPTION 'functions outside community_clips still reference it: %', outside;
    END IF;
END
$outside$;

DROP SCHEMA community_clips CASCADE;
