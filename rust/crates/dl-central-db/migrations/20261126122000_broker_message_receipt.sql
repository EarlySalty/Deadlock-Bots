-- Exact positive provider acknowledgement, never expose raw message body.
ALTER TABLE bot.broker_effect_receipts ADD COLUMN confirmed_message_id BIGINT
    CHECK (confirmed_message_id IS NULL OR (confirmed_message_id > 0 AND action='discord.send_message' AND state='confirmed'));
COMMENT ON COLUMN bot.broker_effect_receipts.confirmed_message_id IS 'Restricted delivery evidence; legacy confirmed rows without this field are not sufficient for message reconciliation.';
