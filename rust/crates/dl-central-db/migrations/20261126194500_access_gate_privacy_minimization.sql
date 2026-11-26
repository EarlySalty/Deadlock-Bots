-- New audit writes minimize opaque caller payloads. Historical raw data remains
-- for existing subject erasure and owner review, not indiscriminate purge.
-- Apply with the matching recorder revision; legacy raw writers fail closed.
SET LOCAL lock_timeout TO '5s';

CREATE FUNCTION bot.enforce_access_gate_audit_minimization() RETURNS trigger
LANGUAGE plpgsql AS $$
BEGIN
    IF TG_OP = 'INSERT' THEN
        IF NEW.args_redacted IS NOT NULL AND NEW.args_redacted <> '{"withheld":true}'::jsonb THEN
            RAISE EXCEPTION 'opaque audit arguments prohibited' USING ERRCODE = '23514';
        END IF;
        IF NEW.outcome_detail IS NOT NULL AND NEW.outcome_detail !~ '^sha256:[0-9a-f]{64}$' THEN
            RAISE EXCEPTION 'opaque audit detail prohibited' USING ERRCODE = '23514';
        END IF;
    ELSE
        IF NEW.args_redacted IS DISTINCT FROM OLD.args_redacted
           AND NEW.args_redacted IS NOT NULL AND NEW.args_redacted <> '{"withheld":true}'::jsonb THEN
            RAISE EXCEPTION 'opaque audit arguments prohibited' USING ERRCODE = '23514';
        END IF;
        IF NEW.outcome_detail IS DISTINCT FROM OLD.outcome_detail
           AND NEW.outcome_detail IS NOT NULL AND NEW.outcome_detail <> 'erased'
           AND NEW.outcome_detail !~ '^sha256:[0-9a-f]{64}$' THEN
            RAISE EXCEPTION 'opaque audit detail prohibited' USING ERRCODE = '23514';
        END IF;
    END IF;
    RETURN NEW;
END;
$$;
REVOKE ALL ON FUNCTION bot.enforce_access_gate_audit_minimization() FROM PUBLIC;
CREATE TRIGGER access_gate_audit_minimization
BEFORE INSERT OR UPDATE OF args_redacted, outcome_detail ON bot.access_gate_decisions
FOR EACH ROW EXECUTE FUNCTION bot.enforce_access_gate_audit_minimization();

COMMENT ON COLUMN bot.access_gate_decisions.args_redacted IS
    'New writes store only a presence marker or NULL; historic raw JSON retained pending subject erasure and owner review.';
COMMENT ON COLUMN bot.access_gate_decisions.outcome_detail IS
    'New writes store domain-separated SHA-256 of normalized bounded detail or NULL, a commitment not anonymous data; historical raw text may be replaced by erased marker on subject erasure.';
COMMENT ON COLUMN bot.access_gate_decisions.delivery_state IS
    'pending: refused proposal persisted; acknowledged: exact receipt committed, not proof of final response delivery or execution; authority_issued: V2 audit precondition only; legacy_unknown: historical delivery uncertain; refused: policy refusal.';

-- Register every column of the original audit table, without selecting a new
-- legal retention period. Existing configurable row expiry is unchanged.
INSERT INTO core.privacy_field_registry(schema_name,table_name,column_name,data_category,retention_action,erasure_action,owner_service,reason)
VALUES
    ('bot','access_gate_decisions','decision_id','domain_id','expire_with_domain','delete_row_on_user_delete','dl-bot','Random correlation identifier; personal when linked to actor/target.'),
    ('bot','access_gate_decisions','decided_at','domain_id','expire_with_domain','delete_row_on_user_delete','dl-bot','Decision timestamp; personal in context.'),
    ('bot','access_gate_decisions','caller','machine_code','expire_with_domain','manual_review','dl-bot','Caller namespace, including rejected untrusted names; may encode identifiers.'),
    ('bot','access_gate_decisions','origin','machine_code','expire_with_domain','delete_row_on_user_delete','dl-bot','Bounded origin.'),
    ('bot','access_gate_decisions','user_id','user_id','expire_with_domain','delete_row_on_user_delete','dl-bot','Asking subject; existing direct row erasure.'),
    ('bot','access_gate_decisions','channel_id','domain_id','expire_with_domain','manual_review','dl-bot','DM or guild channel may identify other subjects.'),
    ('bot','access_gate_decisions','dm','machine_code','expire_with_domain','delete_row_on_user_delete','dl-bot','DM flag.'),
    ('bot','access_gate_decisions','capability','machine_code','expire_with_domain','manual_review','dl-bot','Capability namespace, including rejected untrusted names.'),
    ('bot','access_gate_decisions','class','machine_code','expire_with_domain','delete_row_on_user_delete','dl-bot','Bounded class.'),
    ('bot','access_gate_decisions','internal','machine_code','expire_with_domain','delete_row_on_user_delete','dl-bot','Internal flag.'),
    ('bot','access_gate_decisions','target_user_id','user_id','expire_with_domain','delete_row_on_user_delete','dl-bot','Target subject; existing direct row erasure.'),
    ('bot','access_gate_decisions','target_role_id','domain_id','expire_with_domain','manual_review','dl-bot','Role may indirectly identify subjects.'),
    ('bot','access_gate_decisions','args_hash','content_hash','expire_with_domain','manual_review','dl-bot','Caller-supplied digest; not anonymous; direct subject row erasure, untyped legacy commitments need review.'),
    ('bot','access_gate_decisions','args_redacted','json_payload','expire_with_domain','redact_on_user_delete','dl-bot','New rows presence-only. Historical JSON exact known subject tokens withheld by existing privacy erasure; semantic references require review.'),
    ('bot','access_gate_decisions','allowed','machine_code','expire_with_domain','delete_row_on_user_delete','dl-bot','Decision flag, not execution proof.'),
    ('bot','access_gate_decisions','reason','machine_code','expire_with_domain','delete_row_on_user_delete','dl-bot','Bounded decision code.'),
    ('bot','access_gate_decisions','shadow','machine_code','expire_with_domain','delete_row_on_user_delete','dl-bot','Shadow flag.'),
    ('bot','access_gate_decisions','confirm_required','machine_code','expire_with_domain','delete_row_on_user_delete','dl-bot','Confirmation flag.'),
    ('bot','access_gate_decisions','place_ok','machine_code','expire_with_domain','delete_row_on_user_delete','dl-bot','Place decision flag.'),
    ('bot','access_gate_decisions','outcome','machine_code','expire_with_domain','delete_row_on_user_delete','dl-bot','Reported outcome, not proof of actual external effect.'),
    ('bot','access_gate_decisions','outcome_detail','free_text','expire_with_domain','redact_on_user_delete','dl-bot','Legacy raw text; new domain-separated digest commitment only, not anonymous. Known subject tokens withheld on erasure; untyped commitments need review.'),
    ('bot','access_gate_decisions','outcome_at','domain_id','expire_with_domain','delete_row_on_user_delete','dl-bot','Outcome timestamp.'),
    ('bot','access_gate_decisions','delivery_state','machine_code','expire_with_domain','delete_row_on_user_delete','dl-bot','Receipt state, not final response delivery proof.'),
    ('bot','access_gate_decisions','receipt_until','domain_id','expire_with_domain','delete_row_on_user_delete','dl-bot','Receipt expiry timestamp.'),
    ('bot','access_gate_decisions','receipt_binding','content_hash','expire_with_domain','manual_review','dl-bot','Whole-request digest; not anonymous. Known direct subject erased with row; opaque third-party commitments need review.'),
    ('bot','access_gate_decisions','receipt_epoch','pseudonym','expire_with_domain','manual_review','dl-bot','Policy instance correlation commitment; personal in row context.'),
    ('bot','access_gate_decisions','proposed_place_ok','machine_code','expire_with_domain','delete_row_on_user_delete','dl-bot','Proposed place flag.')
ON CONFLICT (schema_name,table_name,column_name) DO UPDATE SET
 data_category=EXCLUDED.data_category,
 retention_action=EXCLUDED.retention_action,
 erasure_action=EXCLUDED.erasure_action,
 owner_service=EXCLUDED.owner_service,
 reason=EXCLUDED.reason;
