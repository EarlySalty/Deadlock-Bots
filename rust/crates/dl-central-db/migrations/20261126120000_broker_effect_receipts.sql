-- Agent18 F16: immutable operation identity, no raw request/response or invite token.
-- No runtime DDL, no auto-expiry of unresolved external effects.
CREATE TABLE bot.broker_effect_receipts (
    action TEXT NOT NULL CHECK (length(action) BETWEEN 1 AND 100),
    operation_key_hash TEXT NOT NULL CHECK (operation_key_hash ~ '^[0-9a-f]{64}$'),
    payload_hash TEXT NOT NULL CHECK (payload_hash ~ '^[0-9a-f]{64}$'),
    state TEXT NOT NULL CHECK (state IN ('started', 'confirmed', 'unknown')),
    started_at TIMESTAMPTZ NOT NULL DEFAULT statement_timestamp(),
    settled_at TIMESTAMPTZ,
    response_status INTEGER CHECK (response_status BETWEEN 100 AND 599),
    response_hash TEXT CHECK (response_hash ~ '^[0-9a-f]{64}$'),
    PRIMARY KEY (action, operation_key_hash),
    CHECK ((state = 'started' AND settled_at IS NULL AND response_status IS NULL AND response_hash IS NULL)
        OR (state IN ('confirmed', 'unknown') AND settled_at IS NOT NULL AND response_status IS NOT NULL AND response_hash IS NOT NULL)),
    CHECK (state <> 'confirmed' OR response_status BETWEEN 200 AND 299)
);
REVOKE ALL ON bot.broker_effect_receipts FROM PUBLIC;
COMMENT ON TABLE bot.broker_effect_receipts IS 'F16 external-effect fence. Started or unknown is never proof of non-execution. No auto-retry or TTL cleanup. Hashes bind exact operation payload without retaining raw content or bearer URLs. Restricted operational ledger, not a retrieval resource.';
