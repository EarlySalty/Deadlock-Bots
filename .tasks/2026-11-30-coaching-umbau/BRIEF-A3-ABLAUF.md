# A3: request flow on the new seam (card, suggestion DMs, claim, thread, Freigeben, completion)

Worktree `/home/nathanael/.worktrees/coaching-umbau-bot`, branch `feat/coaching-umbau` (HEAD 6c6965fd). Single writer.
Rules: `WORKER-REGELN.md`; read `SPEC.md` 3.1 to 3.6 and 9, `CONTRACT.md` 1, 2, 6, 7. You own
`rust/crates/dl-community/src/coaching_requests.rs`, `rust/crates/dl-community/src/coaching_rework/*` (A4 is done; extend
its queries and texts there) and the coaching parts of `rust/bin/dl-bot/src/modglue.rs`. Do not build deadline jobs,
onboarding or launch commands (A5 after you), but leave clean entry points for them (named below).

Available seam (A2, `CoachingPort`): `post_card(channel_id, request_id, cycle, body, files, mention_users) -> (channel, message)`
(nonce + enforce_nonce), `edit_card`, `post_message`, `edit_message`, `delete_message` (10008/10003 = Ok), `create_thread`,
`thread_exists`, `lock_and_archive_thread`, `unarchive_thread` (also unlocks), `send_dm_message(user, CoachingDmIntent, body) -> DmOutcome`
(`Sent|Closed|OptedOut|Suppressed`), `member_name`, `precheck(bot_request_id) -> Option<PrecheckSummary>`, `CoachingRequests::now()`
(injectable clock), `ManualClock` in tests. Logic (A4, `coaching_rework`): `select_suggestions`, `profile_complete`, `next_assignee`,
`deadlines::plan`, `suggestion_log::*`, `texts::*`, `labels::*`.

Cross-cutting rules:
- Card location: `card_channel_id`/`card_message_id` when set. Legacy fallback, read-only: if both are NULL and `message_id` is set,
  the location is (`channel_id` or `REQUEST_CHANNEL_ID`, `message_id`); new code never writes the legacy columns. Legacy rows keep
  working with their old card in 💬coaching-chat until A5's launch command migrates them. Existing pg tests that seed `message_id`
  stay green via this fallback; say so in the report.
- DM clicks carry no guild or member: resolve guild as the constant guild id and check the Coach role through the port. Add a
  test that drives a claim and a Keine Zeit from a DM-shaped interaction.
- Cycle: `suggestion_log::current_cycle` derives it from log rows, which breaks when a card claimer without a log row releases.
  Add a new additive migration `20261130130000_coaching_request_cycle.sql` with `coaching.requests.cycle INT NOT NULL DEFAULT 0`
  (sub-orchestrator ok; never edit the first migration), make `current_cycle` read it, and keep all cycle and reaction transitions
  in one module (`coaching_rework/cycle.rs` or in `suggestion_log.rs`): claim sets `claimed` on the claimer's current-cycle row if
  present (no fake row otherwise), Freigabe moves that row `claimed -> released` (a dedicated update, not the first-click
  `set_reaction`), Keine Zeit sets `no_time` and toggle-off clears it back to NULL. Mark this module provisional in the report;
  the reaction semantics are an open contract question with the main orchestrator.
- Marker-first sends: insert the log row before the DM; on `Err` delete the row again (so a retry can send); on `Suppressed` delete
  it too (allowlist proofs must not count as sent); on `Closed` keep it with `channel='mention'` after the coach-chat mention;
  `OptedOut` cannot happen for the coach-duty intent, treat it like `Closed`.
- Allowlist: A2 left panels and legacy sends ungated. Every new post or DM you write goes through the new port methods (which
  are gated); do not add new calls to `send_channel_text`, `send_dm`, `send_dm_embed`, `send_request_message`.
- Commit after items 1 to 2, after 3 to 5, and after 6 to 8, each green, so a lost context costs one slice.

Deliver (spec references in brackets):
1. Card (3.1, AC 1, 10): a new request posts exactly one card via `post_card` in `COACHING_REQUESTS_CHANNEL_ID` and nothing in
   💬coaching-chat. Store `card_channel_id`/`card_message_id`; every card edit/delete uses only the stored location. Before posting,
   skip if a card location is already stored (persisted duplicate guard; the nonce only covers minutes). Card buttons: „Coaching
   übernehmen“, „Keine Zeit“, website link to `/coaching/coach/anfragen#anfrage-<bot_request_id>`. Keine Zeit names stay on the card.
   New code leaves the legacy `message_id`/`channel_id` NULL for new cards; verify (read the old code paths on `origin/main`) that the
   old bot handles a request with NULL `message_id` without crashing or posting into the wrong channel (AC 33 rollback). Report what
   you found. Set `deadline_start_at = now` for every request created by the new flow.
2. Suggestion DMs (3.2, AC 3, 4, 6, 7, 18, 24 DM part): right after the card, run `select_suggestions` over `load_coach_profiles`,
   insert the `suggestion_log` row first (ON CONFLICT DO NOTHING; skip send when not inserted, so a retry never doubles), then
   `send_dm_message` with the coach-duty intent. DM: reason line, request facts (hero, rank, experience and time labels), pre-check
   summary numbers when `steam_linked`/precheck returns Some, buttons „Coaching übernehmen“ and „Keine Zeit“ (custom ids routed to
   the same handlers as the card). Wish coach: own wish DM, no priority. On `Closed`: mention the coach in 🏴‍☠️coach-chat
   (`COACH_CHAT_CHANNEL_ID`, allowed_mentions only that user) and set the row's `channel='mention'`. `Suppressed` = log nothing sent
   further. Owner never gets suggestions (A4 already excludes).
3. Claim (3.3, AC 5, 8): keep and extend the existing atomic claim (test `parallele_claims_lassen_nur_einen_coach_gewinnen` or its
   equivalent must still prove first click wins at DB level). Winner: set `claimed_at = now`, `first_claimed_at = COALESCE(first_claimed_at, now)`,
   set `reaction='claimed'` on the claimer's log row of the current cycle if one exists. Later clicks from card or any old DM get the
   ephemeral „bereits vergeben“ text. Then delete the card and clear the stored card location, then thread: if `thread_id` is set and
   `thread_exists`, unarchive and reuse it; otherwise `create_thread` in `REQUEST_CHANNEL_ID` (public, name from player and hero) and
   store `thread_id` immediately. Post the panel (Coaching abgeschlossen, Freigeben, Abbrechen (User meldet sich nicht)) with mentions
   of coach and player only. Provide `pub(crate) async fn ensure_thread_for_claimed(&self, request_id)` that is idempotent (A5 reuses it
   for hanging legacy requests and a reconcile of claimed rows with NULL `thread_id`).
4. Keine Zeit (AC 10): write both `request_opt_outs` and `reaction='no_time'` on the coach's current-cycle log row if present. Keep
   the existing toggle semantics for the card.
5. Freigeben (3.4, AC 11): after claim from the thread panel: running session ends as aborted with `end_reason='released'`, coach goes
   into `request_opt_outs`, log row `reaction='released'`, `cycle += 1`, `claimed_at = NULL`, `deadline_start_at = now`
   (`first_claimed_at` stays), card is posted again (new cycle nonce) and the thread stays (reused at next claim). Freigeben reposts
   only the card; it sends no new suggestion DMs. Before claim: the existing reserved-coach release path keeps working.
6. Role (3.1): „Coaching aktiv“ is given at creation and kept until completion or close. Remove the 168 h expiry for requests of the
   new flow (keep behaviour for nothing else; check what `expire_roles` touches and that legacy rows do not lose the role either,
   spec 7 gives it back at launch).
7. Completion (3.6, AC 15, 16, 17 first half): voice completion only after 10 minutes of separation (5 minutes apart keeps it running);
   the button stays as escape. At completion: post the player dashboard link (`/coaching/mein-coaching`) in the thread, then lock and
   archive the thread, remove the role, reward role and survey as today, coach DM with takeaway link
   (`/coaching/coach/coachings/<sessionId>`), player DM with dashboard link; set `takeaway_link_sent_at`, `end_reason='completed'`.
   Coach DM uses the normal intent (opt-out respected); on `OptedOut` or `Closed` mention the coach in coach-chat instead (spec 9).
   The 3-day takeaway reminder is A5.
8. Abbrechen: keep the no-show flow; also lock and archive the thread, `end_reason='no_show'`.

Proof: check, clippy `-D warnings` (the three pre-existing lints in `team_applications.rs` may be allowed on the command line only),
fmt, all coaching pg tests via test-db-run green, plus pg tests that guard AC 1 (one card, none in coaching-chat, stored location),
AC 3/4/6/7 (who gets a DM, mention on Closed, opt-out bypass), AC 5 (parallel claims), AC 8 (card deleted, thread + panel, mentions),
AC 11 (Freigeben: card back, opt-out, cycle, thread reused), AC 15 (5 vs 10 minutes with ManualClock), AC 16/17 (lock, archive, DMs,
link in thread before lock), and a retry test that a second run of the creation path sends no second card or DM. Commit when green.
Entry points for A5 besides `ensure_thread_for_claimed`, all `pub(crate)` and idempotent: `post_card_for(request_id)` (stored-location
guarded), `transfer_to_coach(request_id, coach_id, kind)` for day-21 handoff and assignment acceptance (ends the old session with
`end_reason='released'`, keeps `first_claimed_at`), `silent_close(request_id)` (status closed, role removed, thread locked and archived,
no message, `silent_closed_at`), `send_coach_duty_dm(coach_id, body) -> DmOutcome` with the coach-chat fallback.
Report: SHA, entry points for A5 (signatures), the rollback finding from item 1, open points.
