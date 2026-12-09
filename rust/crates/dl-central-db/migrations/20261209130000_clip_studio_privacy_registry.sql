SET lock_timeout TO '2s';

INSERT INTO core.privacy_field_registry(schema_name,table_name,column_name,data_category,retention_action,erasure_action,owner_service,reason)
VALUES
 ('clip_studio','clips','creator_discord_id','user_id','expire_with_domain','redact_on_user_delete','dl-clip-studio','Submitting member; nulled by privacy::erase, clip media deleted by the retention sweep'),
 ('clip_studio','clips','broadcaster_id','user_id','expire_with_domain','redact_on_user_delete','dl-clip-studio','Twitch broadcaster of an imported clip; nulled by privacy::erase via verified Twitch links'),
 ('clip_studio','clips','source_url','free_text','expire_with_domain','redact_on_user_delete','dl-clip-studio','Original link of an imported clip; nulled by privacy::erase'),
 ('clip_studio','clips','external_id','domain_id','expire_with_domain','redact_on_user_delete','dl-clip-studio','Provider clip id used for duplicate detection; nulled by privacy::erase'),
 ('clip_studio','clips','credit_name','display_name','expire_with_domain','redact_on_user_delete','dl-clip-studio','Credit name shown in the video description; emptied by privacy::erase'),
 ('clip_studio','clips','profile_url','free_text','expire_with_domain','redact_on_user_delete','dl-clip-studio','Creator profile link for credits; nulled by privacy::erase'),
 ('clip_studio','clips','consent_id','domain_id','expire_with_domain','redact_on_user_delete','dl-clip-studio','Link to the rights grant; nulled by privacy::erase'),
 ('clip_studio','clips','note','free_text','expire_with_domain','redact_on_user_delete','dl-clip-studio','Cutter note that may name the creator; nulled by privacy::erase'),
 ('clip_studio','clips','tags','free_text','expire_with_domain','redact_on_user_delete','dl-clip-studio','Cutter tags that may name the creator; emptied by privacy::erase'),
 ('clip_studio','clips','media_path','machine_code','expire_with_domain','retain_non_personal','dl-clip-studio','Server-generated file name from the clip id; the file is deleted by the retention sweep after erasure'),
 ('clip_studio','consents','subject_id','user_id','retain_audit','delete_row_on_user_delete','dl-clip-studio','Discord or Twitch subject of a rights grant; row deleted by privacy::erase, published evidence kept as audit incident'),
 ('clip_studio','publication_items','creator_discord_id','user_id','retain_audit','redact_on_user_delete','dl-clip-studio','Frozen credit evidence of a published video; nulled by privacy::erase'),
 ('clip_studio','publication_items','broadcaster_id','user_id','retain_audit','redact_on_user_delete','dl-clip-studio','Frozen Twitch credit evidence of a published video; nulled by privacy::erase'),
 ('clip_studio','publication_items','credit_name','display_name','retain_audit','redact_on_user_delete','dl-clip-studio','Frozen credit name of a published video; emptied by privacy::erase'),
 ('clip_studio','publication_items','profile_url','free_text','retain_audit','redact_on_user_delete','dl-clip-studio','Frozen credit link of a published video; nulled by privacy::erase'),
 ('clip_studio','ballots','voter_id','user_id','expire_with_domain','delete_row_on_user_delete','dl-clip-studio','Voting member; ballot row deleted by privacy::erase'),
 ('clip_studio','projects','assignee_id','user_id','expire_with_domain','redact_on_user_delete','dl-clip-studio','Assigned cutter; nulled by privacy::erase'),
 ('clip_studio','audit','actor_id','user_id','retain_audit','redact_on_user_delete','dl-clip-studio','Acting team member; nulled by privacy::erase, action stays as audit'),
 ('clip_studio','erasures','subject_tag','pseudonym','retain_audit','retain_hash_only','dl-clip-studio','Keyed HMAC tag of an erased subject, used to replay erasures after a restore'),
 ('clip_studio','import_blocks','subject_tag','pseudonym','retain_audit','retain_hash_only','dl-clip-studio','Keyed HMAC tag blocking re-import until renewed consent');
