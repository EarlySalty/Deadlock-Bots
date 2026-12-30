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
