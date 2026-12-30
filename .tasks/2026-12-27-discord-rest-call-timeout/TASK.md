# Discord REST call timeout enforced in one place

## Goal and boundaries

Enforce `DISCORD_CALL_TIMEOUT_MS` (45 s) centrally in `dl-discord` (`DiscordAdapter`) for every Discord REST call in the workspace, and make the raw `serenity::http::Http` client unreachable outside `dl-discord` so no new call can bypass the timeout. Also configure the underlying HTTP transport client with `DISCORD_REQUEST_TIMEOUT_MS` (15 s).

Out of scope: Brain addressee logic (rebased onto this branch afterwards in `fix/brain-discord-addressee-v2`), deploys and service restarts (deploy pause until 2027-01-04).

## Acceptance criterion

1. `DiscordAdapter.http` is `pub(crate)`, so no crate outside `dl-discord` can access the raw `Http` client; search confirms zero raw `.http` accesses on `DiscordAdapter` outside `dl-discord`.
2. Every Discord REST call inside `dl-discord`, `dl-bot`, `dl-voice`, `dl-bridges`, and `dl-activity` runs through `DiscordAdapter`'s bounded wrappers (`rest`, `rest_until`, `rest_with_timeout`, `with_http`, `run_with_http`, or `within_call_limit`).
3. Tests prove stalled Discord REST calls (including Concierge startup `pinned_message`, `existing_pate_request_cards`, `role_member_ids`, `send_channel_v2`, `edit_channel_v2`, `pin_message`, plus `send_raw_public`, `add_reaction`, `edit_raw_public`, `open_dm_channel`) end at `call_timeout` with an error so startup logs and continues instead of hanging.

## Four cause layers

1. **Mechanism:** `DiscordAdapter::new` built a plain `Http::new(token)` with no request timeout, exposed `pub http: Arc<Http>`, and only wrapped 5 methods in `within_call_limit`. Any stalled Discord REST call or indefinite 429 rate-limit wait on `role_member_ids`, `send_channel_v2`, `edit_channel_v2`, `pin_message`, `pinned_message`, `existing_pate_request_cards`, `send_raw`, `add_reaction`, or Brain calls hung indefinitely.
2. **Why it was possible:** `pub http: Arc<Http>` let every module bypass `within_call_limit`, and `within_call_limit` was private and manually opt-in per method.
3. **Why it went unnoticed:** A stalled TCP connection or long rate-limit wait produces no error log and only surfaces under Discord outages; startup callers already handled `Err` by logging and continuing, so an unbounded await masked the failure completely.
4. **Twins:** Every direct `adapter.http` call across `dl-bot`, `dl-voice`, `dl-bridges`, `dl-activity`, and unwrapped `self.http` calls inside `dl-discord`. Making `http` `pub(crate)` fixes the whole class at compile time.
