SET lock_timeout TO '5s';

ALTER TABLE core.privacy_field_registry DROP CONSTRAINT privacy_field_registry_erasure_action_check;
ALTER TABLE core.privacy_field_registry ADD CONSTRAINT privacy_field_registry_erasure_action_check
 CHECK(erasure_action IN ('redact_on_user_delete','delete_row_on_user_delete','retain_hash_only','retain_non_personal','retain_admin_audit','manual_review','delete_after_bound_ack','project_and_delete_after_verified_cutover','minimize_after_verified_cutover'));

UPDATE core.privacy_field_registry
   SET erasure_action = 'retain_admin_audit'
 WHERE schema_name = 'core'
   AND table_name = 'agent_access_switch'
   AND column_name = 'changed_by';
