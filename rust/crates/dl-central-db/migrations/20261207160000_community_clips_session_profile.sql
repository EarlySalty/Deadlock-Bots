ALTER TABLE community_clips.admin_sessions
 ADD COLUMN display_name text CHECK (display_name IS NULL OR char_length(display_name) BETWEEN 1 AND 32),
 ADD COLUMN avatar_hash text CHECK (avatar_hash IS NULL OR avatar_hash ~ '^(a_)?[0-9a-f]{32}$'),
 ADD COLUMN member_roles text[] NOT NULL DEFAULT '{}' CHECK (
  cardinality(member_roles) <= 250
  AND array_position(member_roles, NULL) IS NULL
  AND array_to_string(member_roles, ',') ~ '^([1-9][0-9]{0,19}(,[1-9][0-9]{0,19})*)?$');
INSERT INTO core.privacy_field_registry(schema_name,table_name,column_name,data_category,retention_action,erasure_action,owner_service,reason)
VALUES ('community_clips','admin_sessions','display_name','display_name','expire_with_domain','delete_row_on_user_delete','dl-community-clips','Discord display name shown in the signed-in header; lives and dies with the session row, deleted by erase_identity'),
('community_clips','admin_sessions','avatar_hash','display_name','expire_with_domain','delete_row_on_user_delete','dl-community-clips','Discord avatar hash shown in the signed-in header; lives and dies with the session row, deleted by erase_identity'),
('community_clips','admin_sessions','member_roles','domain_id','expire_with_domain','delete_row_on_user_delete','dl-community-clips','Guild role snapshot taken at sign-in for the team link hint; lives and dies with the session row, deleted by erase_identity');
