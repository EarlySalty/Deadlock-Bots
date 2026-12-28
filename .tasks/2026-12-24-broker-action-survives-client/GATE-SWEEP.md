# Gate round 1 (BLOCK, 2 medium): twin sweep

Both causes: `spec`. Rules now applied:
1. A detached action loses the bound that cancellation gave it; every resource it holds needs its own bound.
2. A time limit must not turn a non-idempotent call into a failure that a retry repeats.

## Class A: resource held across a Discord call inside a broker action
Search: `\.lock(` / `begin()` / claim calls reachable from the `run_idempotent` closures.

| Member | State |
|---|---|
| `streamer_voice_lock` via streamer invite, streamer invite valid, community invite, community invite valid | fixed: call limit |
| DM claim transaction (`send_gated_dm`) | fixed: at most `GATED_DM_SLOTS` (4 of 8 pool connections). The claim stays held until Discord answers, at most `inflight_ttl`: cutting the send leaves the outcome unknown, releasing the claim lets a DM arrive after an opt-out |
| `IdempotencyStore` inflight entry | only `AcceptedAction::finish` calls `settle`; `begin`/`settle` have no other caller in the workspace |

## Class B: time limit around a remote call
Search: `within_call_limit(`.

| Member | What a cut leaves behind |
|---|---|
| edit_rich_message | nothing; a retry writes the same content |
| streamer voice invite | possibly an unused short-lived invite, or a raised user limit; a retry re-reads the channel state under the lock |
| community voice invite | possibly an unused short-lived invite, no post, no ping |
| both invite valid checks | nothing, read only |
| sends (channel, reply, rich, DM) | no limit; bounded by `inflight_ttl`, unknown outcome is cached and never re-run |

## Class C: two places expiring one inflight entry
`prune` no longer expires inflight entries; the supervisor timeout is the only bound.

## Caller wait and edit limit
Both use `DISCORD_CALL_TIMEOUT_MS`. A stalled edit answers 504 or 502 depending on which timer fires first. Both are safe: after 504 the retry gets the result, after 502 the edit runs again.
