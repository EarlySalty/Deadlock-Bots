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

UPDATE scrim.participants
   SET rank = regexp_replace(regexp_replace(regexp_replace(rank, 'alchemist', 'Acolyte', 'gi'), 'arcanist', 'Sentinel', 'gi'), 'archon', 'Emissary', 'gi')
 WHERE created_at >= TIMESTAMPTZ '2026-07-30 00:00:00+00'
   AND rank ~* '(alchemist|arcanist|archon)';

UPDATE scrim.participants
   SET rank = regexp_replace(regexp_replace(regexp_replace(regexp_replace(regexp_replace(rank, 'alchemist', 'Acolyte', 'gi'), 'arcanist', 'Sentinel', 'gi'), 'ritualist', 'Mystic', 'gi'), 'emissary', 'Ritualist', 'gi'), 'archon', 'Emissary', 'gi')
 WHERE created_at < TIMESTAMPTZ '2026-07-30 00:00:00+00'
   AND rank ~* '(alchemist|arcanist|ritualist|emissary|archon)';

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
