SET lock_timeout TO '2s';

ALTER TABLE clip_studio.clips ADD COLUMN IF NOT EXISTS title text;

CREATE INDEX IF NOT EXISTS audit_target_idx ON clip_studio.audit (target, id);

UPDATE clip_studio.audit a
   SET detail = a.detail - 'reason'
 WHERE a.target LIKE 'clip:%'
   AND a.detail ? 'reason'
   AND NOT EXISTS (SELECT 1 FROM clip_studio.clips c
                    WHERE 'clip:' || c.id::text = a.target AND c.state <> 'erased');

INSERT INTO core.privacy_field_registry(schema_name,table_name,column_name,data_category,retention_action,erasure_action,owner_service,reason)
VALUES
 ('clip_studio','clips','title','free_text','expire_with_domain','redact_on_user_delete','dl-clip-studio','Title of an imported clip as set at the source; nulled by privacy::erase'),
 ('clip_studio','audit','detail','free_text','retain_audit','redact_on_user_delete','dl-clip-studio','Rejection reasons may name the submitting member; the reason is removed by privacy::erase and together with the clip row, the decision stays as audit')
ON CONFLICT DO NOTHING;
