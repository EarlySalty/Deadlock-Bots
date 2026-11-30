# A5: deadline jobs, onboarding, takeaway reminder, launch commands

Worktree `/home/nathanael/.worktrees/coaching-umbau-bot`, branch `feat/coaching-umbau`. Single writer after A3. Rules:
`WORKER-REGELN.md`; read `SPEC.md` 3.5, 3.6, 4, 7, 9, `CONTRACT.md` 1, 2, 6, `HANDOVER.md` hard constraints, `LAUNCH-TEXTE.md`.
You own `rust/crates/dl-community/src/coaching_requests.rs` (and its `coaching_requests/` test folder), `coaching_rework/*`,
the coaching parts of `rust/bin/dl-bot/src/modglue.rs` and `main.rs` (for a subcommand only).

Available from A3 on `CoachingRequests`: `post_card_for(request_id) -> Result<bool, String>`, `ensure_thread_for_claimed(request_id)
-> Result<Option<u64>, String>`, `transfer_to_coach(request_id, coach_id, kind: LogKind) -> Result<bool, String>`,
`silent_close(request_id) -> Result<bool, String>` (status `cancelled`, `silent_closed_at`, session `end_reason='silent_close'`;
`Ok(true)` closed now, `Err` call again on the next tick, `Ok(false)` already finished, cleanup retried while `close_cleanup_done_at` is NULL and skipped once it is set; the tick retries every row with `silent_closed_at IS NOT NULL AND close_cleanup_done_at IS NULL`; the planner must not
re-plan `SilentClose30` once `silent_closed_at` is set, so a retry after `Err` keys on status still open or cleanup pending), `send_coach_duty_dm(coach_id, body) -> Result<DmOutcome, String>` (coach-chat fallback), `now()` (clock). From A4:
`deadlines::plan(&DeadlineSnapshot, now) -> Vec<Action>`, `assignment::next_assignee`, `suggestion_log::*`, `launch_plan::load_launch_plan`
and `render_shadow`, `texts::*` (launch texts byte-exact to LAUNCH-TEXTE.md). Read their source before use.

Deliver:
1. Deadline runner (3.5, AC 12, 13, 14): a DB loader building `DeadlineSnapshot` for every request with `deadline_start_at IS NOT NULL`
   (never touch NULL rows; CONTRACT 1), a periodic tick in the existing `spawn` loop with `now` from the clock bound into SQL, and an
   executor for each `Action`: `StartAssignment` and `AdvanceChain` via `next_assignee` (fewest running coachings, random tie, skip
   vacation, Keine Zeit, tried this cycle, owner) writing a log row `assignment` (or `owner_fallback`) with `respond_by = now + 24 h`
   before the DM (marker first; delete the row on Err/Suppressed as A3 does), assignment DM with „Coaching übernehmen“ and
   „Keine Zeit“ via the coach-duty path; `Reminder14` posts in the thread mentioning coach and player and sets `reminder_14_sent_at`;
   `StartHandoff21` sets `handoff_21_at` and starts a `handoff` chain the same way; accepting an assignment or handoff goes through
   `transfer_to_coach` or the normal claim; `SilentClose30` calls `silent_close` (no message). Every action is at most once
   (markers set in the same statement or transaction that decides it). Open requests never close.
2. Takeaway reminder (3.6, AC 17 second half): sessions with `takeaway_link_sent_at` older than 3 days, no `session_notes` row with
   `visibility='shared_with_user'`, `takeaway_reminder_sent_at IS NULL` get exactly one reminder DM (normal intent, coach-chat
   mention on OptedOut/Closed), marker first.
3. Onboarding (4, AC 19, CONTRACT 1): fill `on_coach_role_gained(user_id)`: upsert `coach_onboarding` (role_seen_at = now) and send
   the welcome DM (new-coach first sentence) only when `welcome_sent_at IS NULL`, marker first; on OptedOut/Closed mention in
   coach-chat and set `welcome_channel='mention'`. Add a reconcile pass in the tick that compares current Coach role members with
   `coach_onboarding` and treats only coaches gained after the launch as new (the launch writes onboarding rows for the existing 9
   with `role_seen_at` = launch time, so a missing row means gained later). Before the launch step ran, the reconcile does nothing
   (check `launch_steps`). One reminder after 7 days when `profile_complete` is false, `reminder_sent_at` marker.
4. Launch commands (7, AC 30, 31, 32, CONTRACT 1): an explicit command, never automatic at start (find how the bot exposes
   operator commands: CLI subcommand of `dl-bot` or an internal endpoint; pick the existing pattern). Steps, each a `launch_steps`
   row with started_at/done_at and per-item idempotency: `close_76` (bot_request_id 76 only), `legacy_cards` (status `analyzed`:
   card via `post_card_for`, `legacy_migrated_at`, `deadline_start_at = launch time`, `is_legacy = true`), `legacy_threads` (hanging
   `matched`: `ensure_thread_for_claimed` plus launch text 3, `claimed_at`/`first_claimed_at` = launch time when NULL), `role_back`
   („Coaching aktiv“ for every player with an open or claimed legacy request), `delete_old_cards` (old cards in 💬coaching-chat by
   legacy `message_id`; after deletion set a marker so a rerun skips; the legacy `message_id` stays untouched for the rollback),
   `collected_dm` (one per coach, `launch_steps` row `collected_dm:<coach_id>`, owner excluded), `welcome_existing_coaches`
   (onboarding rows with existing-coach first sentence). Mode `--shadow` (default) prints `render_shadow()` and touches nothing;
   `--execute --step <name>` runs one step; texts only from `texts.rs`. A restart mid-step must not duplicate cards, threads or DMs.
   Exit codes of `--execute`: 0 for done or already done (manual skips such as a hanging request whose coach is unknown are
   listed as `manual` in the output and in `launch_steps.detail` and do not block later steps), 2 for incomplete (failures listed,
   rerun the step), 64 for usage errors.
5. `end_reason` for the session of a coach who is replaced at day 21: use `released` (provisional, open question with the main
   orchestrator); keep it in one place.

Proof: check, clippy `-D warnings` (the three team_applications lints may be allowed on the command line only), fmt, all coaching pg
tests via test-db-run green, plus pg tests with ManualClock for: AC 12 (day 7 assignment, next after Keine Zeit and after 24 h,
owner at the end, then nothing), AC 13 (open request at day 60: no close, no message), AC 14 (day 14 reminder, day 21 handoff,
day 30 silent close counted from first_claimed_at after a handoff; Freigabe restarts), legacy anchor = launch time, AC 17 reminder once,
AC 19 (welcome once, mention on opt-out, reminder once after 7 days, nothing before launch), AC 30/31 (shadow touches nothing;
execute twice equals execute once: one card, one thread, one collected DM per coach). Commit each green slice (1, 2 to 3, 4).
Report at most 15 lines: SHAs, how to run shadow and execute, ACs and proofs, open points.
