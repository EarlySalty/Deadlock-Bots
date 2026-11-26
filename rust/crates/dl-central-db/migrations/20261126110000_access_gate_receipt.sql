ALTER TABLE bot.access_gate_decisions
 ADD COLUMN delivery_state text NOT NULL DEFAULT 'legacy_unknown',
 ADD COLUMN receipt_until timestamptz,
 ADD COLUMN receipt_binding text,
 ADD COLUMN receipt_epoch text,
 ADD COLUMN proposed_place_ok boolean,
 ADD CONSTRAINT access_gate_delivery_state CHECK (
  (delivery_state='legacy_unknown' AND receipt_until IS NULL AND receipt_binding IS NULL AND receipt_epoch IS NULL AND proposed_place_ok IS NULL)
  OR (delivery_state IN ('refused','authority_issued') AND receipt_until IS NULL AND receipt_binding IS NULL AND receipt_epoch IS NULL AND proposed_place_ok IS NULL)
  OR (delivery_state IN ('pending','acknowledged') AND receipt_until IS NOT NULL
      AND receipt_binding IS NOT NULL AND receipt_binding ~ '^[0-9a-f]{64}$'
      AND receipt_epoch IS NOT NULL AND receipt_epoch ~ '^[0-9a-f]{32}$'
      AND proposed_place_ok IS NOT NULL
      AND ((delivery_state='pending' AND NOT allowed AND NOT place_ok AND reason='record_unavailable')
       OR (delivery_state='acknowledged' AND allowed AND place_ok=proposed_place_ok AND reason='allowed')))
 );
COMMENT ON COLUMN bot.access_gate_decisions.delivery_state IS 'pending: proposal persisted but no client receipt, remains refused; acknowledged: exact client receipt committed, not proof of execution or receipt of final response; authority_issued: separate v2 policy decision, not effect proof; legacy_unknown: historic delivery uncertain; refused: policy refusal.';
COMMENT ON TABLE bot.access_gate_decisions IS 'Authorization audit records. V1 proposals are persisted refused until an exact unexpired client acknowledgement commits; pending records stay refused across restart and ambiguous insert. Acknowledged records prove the client received a proposal, not delivery of the final reply or execution. V2 authority-issued rows are decisions only. Refusals are best effort; outcomes require an acknowledged decision.';
