UPDATE voice.tempvoice_presets
   SET min_rank = regexp_replace(
           lower(min_rank),
           '^[a-z]+',
           CASE split_part(lower(min_rank), ' ', 1)
               WHEN 'alchemist' THEN 'acolyte'
               WHEN 'arcanist' THEN 'sentinel'
               WHEN 'ritualist' THEN 'mystic'
               WHEN 'emissary' THEN 'ritualist'
               WHEN 'archon' THEN 'emissary'
           END)
 WHERE split_part(lower(min_rank), ' ', 1) IN ('alchemist', 'arcanist', 'ritualist', 'emissary', 'archon');

UPDATE voice.tempvoice_rank_pref
   SET rank = regexp_replace(
           lower(rank),
           '^[a-z]+',
           CASE split_part(lower(rank), ' ', 1)
               WHEN 'alchemist' THEN 'acolyte'
               WHEN 'arcanist' THEN 'sentinel'
               WHEN 'ritualist' THEN 'mystic'
               WHEN 'emissary' THEN 'ritualist'
               WHEN 'archon' THEN 'emissary'
           END)
 WHERE split_part(lower(rank), ' ', 1) IN ('alchemist', 'arcanist', 'ritualist', 'emissary', 'archon');

UPDATE bot.kv_store
   SET v = regexp_replace(regexp_replace(regexp_replace(regexp_replace(regexp_replace(v, '"(rank_from|rank_to)":"alchemist"', '"\1":"acolyte"', 'gi'), '"(rank_from|rank_to)":"arcanist"', '"\1":"sentinel"', 'gi'), '"(rank_from|rank_to)":"ritualist"', '"\1":"mystic"', 'gi'), '"(rank_from|rank_to)":"emissary"', '"\1":"ritualist"', 'gi'), '"(rank_from|rank_to)":"archon"', '"\1":"emissary"', 'gi')
 WHERE ns = 'lfg_user_pref'
   AND v ~* '"(rank_from|rank_to)":"(alchemist|arcanist|ritualist|emissary|archon)"';

UPDATE scrim.participants AS p
   SET rank = regexp_replace(
           p.rank,
           '[a-z]+',
           CASE stored.word
               WHEN 'alchemist' THEN 'Acolyte'
               WHEN 'arcanist' THEN 'Sentinel'
               WHEN 'ritualist' THEN 'Mystic'
               WHEN 'emissary' THEN 'Ritualist'
               WHEN 'archon' THEN 'Emissary'
           END,
           'i')
  FROM (
           SELECT id,
                  substring(lower(rank) from '^\s*([a-z]+)') AS word,
                  TIMESTAMPTZ '2026-07-30 00:00:00+00' AS ladder_changed_at
             FROM scrim.participants
       ) AS stored
 WHERE p.id = stored.id
   AND stored.word IN ('alchemist', 'arcanist', 'ritualist', 'emissary', 'archon')
   AND (
           stored.word IN ('alchemist', 'arcanist', 'archon')
        OR (p.rank_source = 'discord_role' AND p.rank = stored.word)
        OR p.updated_at < stored.ladder_changed_at
        OR (
               p.created_at < stored.ladder_changed_at
           AND CASE stored.word WHEN 'ritualist' THEN 5 WHEN 'emissary' THEN 6 END = (
                   SELECT link.deadlock_rank
                     FROM core.steam_links AS link
                    WHERE link.discord_id = p.discord_id
                      AND link.verified
                      AND link.deadlock_rank IS NOT NULL
                    ORDER BY link.primary_account DESC, link.deadlock_rank_updated_at DESC NULLS LAST
                    LIMIT 1
               )
           )
       );

UPDATE coaching.requests
   SET rank = regexp_replace(regexp_replace(regexp_replace(rank, 'alchemist', 'Acolyte', 'gi'), 'arcanist', 'Sentinel', 'gi'), 'archon', 'Emissary', 'gi')
 WHERE status <> 'completed'
   AND created_at >= TIMESTAMPTZ '2026-10-03 00:00:00+00'
   AND rank ~* '(alchemist|arcanist|archon)';

UPDATE coaching.requests
   SET rank = regexp_replace(regexp_replace(regexp_replace(regexp_replace(regexp_replace(rank, 'alchemist', 'Acolyte', 'gi'), 'arcanist', 'Sentinel', 'gi'), 'ritualist', 'Mystic', 'gi'), 'emissary', 'Ritualist', 'gi'), 'archon', 'Emissary', 'gi')
 WHERE status <> 'completed'
   AND created_at < TIMESTAMPTZ '2026-10-03 00:00:00+00'
   AND rank ~* '(alchemist|arcanist|ritualist|emissary|archon)';
