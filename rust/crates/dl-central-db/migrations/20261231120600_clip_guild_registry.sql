SET LOCAL lock_timeout TO '5s';

UPDATE core.guild_table_registry
   SET scope = 'guild', purge_action = 'delete', guild_path = 'guild_id', purge_order = 10, reason = NULL
 WHERE (schema_name, table_name) IN (('clip_studio', 'audit'));

UPDATE core.guild_table_registry
   SET scope = 'guild', purge_action = 'delete', guild_path = 'guild_id', purge_order = 20, reason = NULL
 WHERE (schema_name, table_name) IN (('clip_studio', 'outbox'));

UPDATE core.guild_table_registry
   SET scope = 'guild', purge_action = 'delete', guild_path = 'guild_id', purge_order = 30, reason = NULL
 WHERE (schema_name, table_name) IN (('clip_studio', 'ballots'));

UPDATE core.guild_table_registry
   SET scope = 'guild', purge_action = 'delete', guild_path = 'guild_id', purge_order = 40, reason = NULL
 WHERE (schema_name, table_name) IN (('clip_studio', 'publication_items'));

UPDATE core.guild_table_registry
   SET scope = 'guild', purge_action = 'delete', guild_path = 'guild_id', purge_order = 50, reason = NULL
 WHERE (schema_name, table_name) IN (('clip_studio', 'publications'));

UPDATE core.guild_table_registry
   SET scope = 'guild', purge_action = 'delete', guild_path = 'guild_id', purge_order = 60, reason = NULL
 WHERE (schema_name, table_name) IN (('clip_studio', 'project_items'));

UPDATE core.guild_table_registry
   SET scope = 'guild', purge_action = 'delete', guild_path = 'guild_id', purge_order = 70, reason = NULL
 WHERE (schema_name, table_name) IN (('clip_studio', 'projects'));

UPDATE core.guild_table_registry
   SET scope = 'guild', purge_action = 'delete', guild_path = 'guild_id', purge_order = 80, reason = NULL
 WHERE (schema_name, table_name) IN (('clip_studio', 'clips'));

UPDATE core.guild_table_registry
   SET scope = 'guild', purge_action = 'delete', guild_path = 'guild_id', purge_order = 90, reason = NULL
 WHERE (schema_name, table_name) IN (('clip_studio', 'import_blocks'));

UPDATE core.guild_table_registry
   SET scope = 'guild', purge_action = 'delete', guild_path = 'guild_id', purge_order = 100, reason = NULL
 WHERE (schema_name, table_name) IN (('clip_studio', 'erasures'));

UPDATE core.guild_table_registry
   SET scope = 'guild', purge_action = 'delete', guild_path = 'guild_id', purge_order = 110, reason = NULL
 WHERE (schema_name, table_name) IN (('clip_studio', 'consents'));

UPDATE core.guild_table_registry
   SET scope = 'guild', purge_action = 'delete', guild_path = 'guild_id', purge_order = 120, reason = NULL
 WHERE (schema_name, table_name) IN (('clip_studio', 'settings'));

UPDATE core.guild_table_registry
   SET scope = 'guild', purge_action = 'delete', guild_path = 'guild_id', purge_order = 130, reason = NULL
 WHERE (schema_name, table_name) IN (('clip_studio', 'license_versions'));
