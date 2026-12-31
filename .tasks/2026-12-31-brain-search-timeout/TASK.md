# Brain message search times out in busy channels

## Goal
The public `search_messages` tool returns what it found within the caller's limit instead of nothing.

Boundaries: permission and readable channel checks unchanged, no message content in logs, Brain timeout unchanged.

Acceptance: with slow pages the tool returns a partial result in under 4 s (`truncated: true`, real `scanned`); a search that fits still scans up to 500 messages.

## Cause (four layers)

1. Mechanism: the Brain cuts the HTTP tool call after 4 s (`Timeouts::http_tool`, brain-core-v2 `deadline.rs`); `brain-serve` logged `action=messages miss_kind=timeout ms=3851`. `search_messages` read up to 10 pages of 50 one after another. Measured on 2026-12-31 against #allgemein: 0.47 to 0.87 s per page of 50, bucket of 5 requests per about 1 s. `dl-bot` logged repeated `Discord 429` on `/channels/1289721245281292291/messages` with up to 3 attempts per page. Ten pages do not fit into 4 s, and the hits were dropped with the connection.
2. Why possible: the loop was bounded by page count only, not by time. `discord_call` sleeps up to 60 s per 429. The Brain sends no deadline (only request id and user id), so the server never knew the limit.
3. Why nobody noticed: the test mock answers instantly and never rate limits; the miss is logged at INFO by the other service; the member only sees a timeout text.
4. Same pattern elsewhere: `read_messages` and `public_server_facts` in the same file (fixed below); the rest is listed under open points.

## Fix
- `TOOL_BUDGET` of 3 s counted from request arrival (so member and permission lookups count). Every page fetch including its 429 waits is cut at that point, hits so far are returned with `truncated: true` and the real `scanned`.
- Nothing read at all (`scanned: 0`) answers 504 instead of an empty result, so the Brain does not report "nothing found".
- Same class in the file: `read_messages` answers 504 at the budget; `public_server_facts` keeps the channels and bot infos read in time, marks such a result with `truncated: true`, never caches it, and fails when not even the first channel was read. The operator route `/mcp` has no caller limit and keeps the complete result.
- Page size 100 (measured: Discord returns 100, 0.47 to 1.11 s), 5 pages, same 500 message cap, half the calls.

## Sweep after gate round 1
Pattern `discord_call(` in `mcp/public.rs`, 7 sites: message page of `read_messages`, search pages, bot info fetches and the channel permission of both read tools are cut at the budget. Exempt: role and member lookup in `access` (nothing partial to return, see open points), channel permission and POST of `send_message` (a write is not cancelled midway).

## Open points
- The member lookup in `access` is not cut by the budget.
- Deadlock-Brain `community/facts.rs` does not read the new `truncated` field of `public_server_facts`, so a member answer cannot yet tell "not read in time" from "does not exist".
- Deadlock-Brain `community/messages.rs` `shaped`: with no hits it returns `empty` and drops `truncated`, so a partial or capped search without hits reads as "nothing found". Non-success statuses read there as "unavailable".
