SET LOCAL lock_timeout TO '5s';

UPDATE core.guild_table_registry
   SET owner_service = 'dl-web'
 WHERE schema_name = 'portal';

UPDATE core.guild_table_registry
   SET owner_service = 'dl-bot'
 WHERE schema_name = 'guild_config'
    OR (schema_name = 'core' AND table_name LIKE 'guild\_%');

UPDATE core.guild_table_registry
   SET owner_service = 'dl-bot'
 WHERE (schema_name, table_name) IN (
           ('core', 'ai_price_table'),
           ('core', 'foreign_brain_budget'),
           ('moderation', 'guild_scam_hash_exceptions')
       );

UPDATE core.guild_table_registry
   SET purge_action = 'delete', guild_path = 'guild_id', purge_order = 100, reason = NULL
 WHERE (schema_name, table_name) IN (
           ('activity', 'voice_feedback_responses'),
           ('activity', 'voice_mate_ratings'),
           ('bot', 'survey_waves'),
           ('bot', 'claimed_threads'),
           ('bot', 'notification_log'),
           ('voice', 'rename_requests'),
           ('voice', 'tempvoice_lane_tag_filter'));

UPDATE core.guild_table_registry
   SET purge_action = 'delete', guild_path = 'guild_id', purge_order = 90, reason = NULL
 WHERE schema_name = 'bot' AND table_name = 'survey_responses';

UPDATE core.guild_table_registry
   SET reason = 'HOME data only; the per-server copy is a separate table'
 WHERE reason = 'HOME data only; the per-server copy comes later';
