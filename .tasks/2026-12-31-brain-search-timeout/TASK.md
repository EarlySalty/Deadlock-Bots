# Brain message search times out in busy channels

## Goal
The public `search_messages` tool returns what it found within the caller's limit instead of nothing.

Boundaries: permission and readable channel checks unchanged, no message content in logs, Brain timeout unchanged.

Acceptance: with slow pages the tool returns a partial result in under 4 s (`truncated: true`, real `scanned`); a search that fits still scans up to 500 messages.

## Cause (four layers)

1. Mechanism: the Brain cuts the HTTP tool call after 4 s (`Timeouts::http_tool`, brain-core-v2 `deadline.rs`); `brain-serve` logged `action=messages miss_kind=timeout ms=3851`. `search_messages` read up to 10 pages of 50 one after another. Measured on 2026-12-31 against #allgemein: 0.47 to 0.87 s per page of 50, bucket of 5 requests per about 1 s. `dl-bot` logged repeated `Discord 429` on `/channels/1289721245281292291/messages` with up to 3 attempts per page. Ten pages do not fit into 4 s, and the hits were dropped with the connection.
2. Why possible: the loop was bounded by page count only, not by time. `discord_call` sleeps up to 60 s per 429. The Brain sends no deadline (only request id and user id), so the server never knew the limit.
3. Why nobody noticed: the test mock answers instantly and never rate limits; the miss is logged at INFO by the other service; the member only sees a timeout text.
4. Same pattern elsewhere, see open points.

## Fix
- `SEARCH_BUDGET` of 3 s counted from request arrival (so member and permission lookups count), every page fetch including its 429 waits is cut at that point, hits so far are returned with `truncated: true`.
- Page size 100 (measured: Discord returns 100, 0.47 to 1.11 s), 5 pages, same 500 message cap, half the calls.

## Open points
- `read_messages`: single call, nothing partial to return, but a 429 wait in `discord_call` can exceed the caller's 4 s.
- `public_server_facts` (`facts_for`): sequential channel reads plus up to 64 bot info fetches without a time budget; 429s are visible in the log. No Brain timeout for this tool seen in the last 48 h.
- Deadlock-Brain `community/messages.rs` `shaped`: with no hits it returns `empty` and drops `truncated`, so an incomplete search reads as "nothing found".
