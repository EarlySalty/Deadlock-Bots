# A2: Discord seam for the coaching rework (single writer)

Worktree `/home/nathanael/.worktrees/coaching-umbau-bot`, branch `feat/coaching-umbau`. Rules: `WORKER-REGELN.md` (same folder).

Goal: give the coaching module every Discord and HTTP capability the rework needs, behind `CoachingPort`
(`rust/crates/dl-community/src/coaching_requests.rs` ~L891) with real implementations in the glue
(`rust/bin/dl-bot/src/modglue.rs`, `CoachingReqGlue`) and the test double (`MockCoachingPort` in `mod pg_tests`).
You do NOT change the coaching business flow (cards, claim, matching, deadlines); A3 does that after you. You may
touch `coaching_requests.rs` only for the trait, the mock, the clock field and the stub hook named below.

Deliver:
1. Card post with Discord `nonce` plus `enforce_nonce: true` (nonce derived deterministically from request id and
   cycle, max 25 chars) on a separate upload HTTP client with its own validated time limit (not the generic
   `runtime.bridges` limit). Fixes OFFENE-URSACHEN row 2026-11-15 for coaching cards (post and edit); follow ABLAUF
   "Ursache statt Symptom" and put an `Ursache:` block (mechanism, why possible, why unnoticed, twins) in the commit.
   Other twins of that row (moderation, router, serversync) stay out of scope; name them in the report only.
   The post returns `(channel_id, message_id)`.
2. Edit and delete a message by explicit `(channel_id, message_id)`. No new code path may use the
   `REQUEST_CHANNEL_ID` constant as the edit target.
3. Threads: create a public thread without starter message in a channel (name given), fetch whether a thread id
   still exists, post a message with components and explicit `allowed_mentions` into a thread, lock plus archive,
   unarchive. Thread create has no nonce, so the caller writes a marker first; your port must let the caller look up
   an existing thread by id before creating.
4. DM with an explicit intent and a typed outcome: `Sent`, `Closed` (Discord 50007 or similar), `OptedOut`,
   `Suppressed` (allowlist). Intents: a coach-duty intent that bypasses the central DM opt-out (`core.dm_optout`)
   for suggestion, assignment and collected DMs, registered as its own intent in the central DM gate (find how
   `DmIntent::Proactive("coaching_request")` is checked and add a sanctioned bypass there, not a raw send around it);
   every other coaching DM keeps the opt-out. Keep the old `send_dm`/`send_dm_embed` working for existing callers.
5. Channel post with components and explicit `allowed_mentions` (for the 🏴‍☠️coach-chat 1500821907031724193 fallback
   mention and the card in 🎓coaching-anfragen 1576601921542688828). Add the two channel ids as constants.
6. Recipient allowlist override: config value (find the bot's runtime config pattern, default off). When on, every
   DM to a non-allowlisted user returns `Suppressed` without a Discord call, and every channel/thread post sets
   `allowed_mentions.users` to the intersection with the allowlist (roles and everyone never pinged). One choke point
   in the glue, used by all new port methods.
7. Pre-check fetch: `GET https://deutsche-deadlock-community.de/api/coaching/platform/internal/requests/{bot_request_id}/precheck`
   (CONTRACT 5) with the bot token from `dl_core::internal_tokens` (find the existing website/coaching token use),
   own short timeout, returns `Option<PrecheckSummary>` (matches, win_rate, avg_kda, top_heroes); any error, 404 or
   `available=false` yields `None`. Base URL from config if one exists.
8. Injectable clock: a `Clock` trait (now as `DateTime<Utc>`) held by `CoachingRequests`, system clock in production,
   settable in tests.
9. Gateway hook for onboarding: forward "member gained role `COACH_ROLE_ID`" (guild member update and the existing
   role sync path, whichever the bot receives) to a new `CoachingRequests::on_coach_role_gained(&self, user_id: u64)`
   that is an empty stub for now (A5 fills it). Find where the glue receives member updates.
10. Any port method the claim flow needs that is missing today: delete card message, member display name exists.

Proof: `cargo-slot check`/`clippy -D warnings`/`fmt` for `dl-community` and `dl-bot`, existing coaching tests green
via test-db-run, unit tests for the allowlist choke point and the nonce derivation. Commit when green.
Report the new port signatures verbatim (they are the contract for A3 and A5).
