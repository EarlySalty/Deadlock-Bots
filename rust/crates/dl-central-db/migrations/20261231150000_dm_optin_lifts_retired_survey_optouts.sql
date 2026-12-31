SET LOCAL lock_timeout TO '5s';

CREATE OR REPLACE FUNCTION core.dm_optout_standing_source(target_user_id BIGINT)
RETURNS TEXT
LANGUAGE sql
STABLE
AS $$
    SELECT source
      FROM (
            SELECT 'turnier.tournament_dm_optout' AS source, 2 AS rank
              FROM turnier.tournament_dm_optout
             WHERE discord_id = target_user_id
            UNION ALL
            SELECT 'turnier.user_profiles', 3
              FROM turnier.user_profiles
             WHERE discord_id = target_user_id
               AND notify_discord_dm IS FALSE
            UNION ALL
            SELECT 'activity.user_retention_tracking', 4
              FROM activity.user_retention_tracking
             WHERE user_id = target_user_id
               AND opted_out
            UNION ALL
            SELECT 'bot.concierge_profiles', 5
              FROM bot.concierge_profiles
             WHERE user_id = target_user_id
               AND opted_out
            UNION ALL
            SELECT 'steam.steam_nudge_state', 6
              FROM steam.steam_nudge_state
             WHERE user_id = target_user_id
               AND opt_out
            UNION ALL
            SELECT 'activity.guild_retention_tracking', 7
              FROM activity.guild_retention_tracking
             WHERE user_id = target_user_id
               AND opted_out
            UNION ALL
            SELECT 'bot.guild_concierge_profiles', 8
              FROM bot.guild_concierge_profiles
             WHERE user_id = target_user_id
               AND opted_out
            UNION ALL
            SELECT 'steam.guild_nudge_state', 9
              FROM steam.guild_nudge_state
             WHERE user_id = target_user_id
               AND opt_out
           ) AS sources
     ORDER BY rank
     LIMIT 1;
$$;

CREATE OR REPLACE FUNCTION core.dm_optout_active_source(target_user_id BIGINT)
RETURNS TEXT
LANGUAGE sql
STABLE
AS $$
    SELECT COALESCE(
        (SELECT ns
           FROM bot.kv_store
          WHERE ns IN ('solo_lfg_never_ask', 'voice_mate_survey_never', 'voice_pair_never')
            AND k = target_user_id::TEXT
            AND v = 'true'
          LIMIT 1),
        core.dm_optout_standing_source(target_user_id)
    );
$$;

CREATE OR REPLACE FUNCTION core.dm_suppression_consent_generation(target bigint,versions integer[],tags bytea[])
RETURNS text LANGUAGE plpgsql SECURITY DEFINER SET search_path=pg_catalog,pg_temp AS $gen$
DECLARE generation uuid;
BEGIN
 PERFORM core.dm_suppression_lock(target);
 IF NOT core.dm_suppression_lookup(target,versions,tags)
 OR core.dm_optout_standing_source(target) IS NOT NULL
 OR EXISTS(SELECT 1 FROM core.user_privacy WHERE user_id=target AND (opted_out OR deleted_at IS NOT NULL))
 THEN RETURN NULL; END IF;
 SELECT consent_generation INTO generation FROM core.dm_optout WHERE user_id=target;
 IF generation IS NOT NULL THEN RETURN generation::text; END IF;
 RETURN (SELECT min(s.consent_generation::text) FROM core.dm_suppression s
   JOIN unnest(versions,tags) AS t(v,tag) ON (s.key_version,s.subject_tag)=(t.v,t.tag)
   HAVING count(DISTINCT s.consent_generation)=1);
END $gen$;

CREATE OR REPLACE FUNCTION core.dm_suppression_confirm(target bigint,versions integer[],tags bytea[],proofs bytea[],active integer,expected text,operation text)
RETURNS boolean LANGUAGE plpgsql SECURITY DEFINER SET search_path=pg_catalog,pg_temp AS $confirm$
DECLARE receipt core.dm_suppression_consent_receipts%ROWTYPE;
BEGIN
 PERFORM core.dm_suppression_lock(target);
 PERFORM 1 FROM core.dm_suppression_policy WHERE singleton FOR SHARE;
 IF target IS NULL OR target<=0 OR NOT core.dm_suppression_keys_valid(versions,tags)
 OR expected IS NULL OR operation IS NULL OR expected::uuid::text<>expected OR operation::uuid::text<>operation
 OR proofs IS NULL OR cardinality(proofs)<>cardinality(versions)
 OR EXISTS(SELECT 1 FROM unnest(proofs) AS p(tag) WHERE tag IS NULL OR octet_length(tag)<>32)
 OR NOT EXISTS(SELECT 1 FROM core.dm_suppression_policy WHERE singleton AND active_version=active)
 THEN RETURN false; END IF;
 SELECT * INTO receipt FROM core.dm_suppression_consent_receipts WHERE operation_id=operation::uuid;
 IF FOUND THEN
  RETURN receipt.generation=expected::uuid
   AND EXISTS(SELECT 1 FROM unnest(versions,proofs) AS p(v,tag) WHERE (p.v,p.tag)=(receipt.key_version,receipt.subject_tag))
   AND NOT core.dm_suppression_lookup(target,versions,tags);
 END IF;
 IF core.dm_suppression_consent_generation(target,versions,tags) IS DISTINCT FROM expected
 OR core.dm_optout_standing_source(target) IS NOT NULL
 OR EXISTS(SELECT 1 FROM core.user_privacy WHERE user_id=target AND (opted_out OR deleted_at IS NOT NULL))
 THEN RETURN false; END IF;
 INSERT INTO core.dm_suppression_consent_receipts(operation_id,generation,key_version,subject_tag)
 SELECT operation::uuid,expected::uuid,v,tag FROM unnest(versions,proofs) AS p(v,tag) WHERE v=active;
 UPDATE bot.kv_store SET v='false'
  WHERE ns IN ('solo_lfg_never_ask','voice_mate_survey_never','voice_pair_never')
    AND k=target::text AND v='true';
 IF NOT core.dm_suppression_clear(target,versions,tags) THEN
  RAISE EXCEPTION 'suppression changed before consent' USING ERRCODE='40001';
 END IF;
 RETURN true;
END $confirm$;
