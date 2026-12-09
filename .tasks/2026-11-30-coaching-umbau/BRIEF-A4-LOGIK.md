# A4: pure logic and queries for the coaching rework (new files only)

You run in your own isolated git worktree (created for you off `feat/coaching-umbau`). Commit there and report the
branch name and SHA; the sub-orchestrator cherry-picks. Rules: `WORKER-REGELN.md` (read it from
`/home/nathanael/.worktrees/coaching-umbau-bot/.tasks/2026-11-30-coaching-umbau/`, together with SPEC.md, CONTRACT.md).
Another worker (A2, later A3) edits `coaching_requests.rs` and `modglue.rs` in parallel: do NOT touch those files.
You own: new directory `rust/crates/dl-community/src/coaching_rework/` and the one line `pub mod coaching_rework;` in
`rust/crates/dl-community/src/lib.rs`. No Discord calls, no port dependency: functions over plain data or `&PgPool`.

Modules:
1. `labels.rs`: key to German label tables of CONTRACT 3 (experience, coach experience, times); unknown key renders as key.
2. `texts.rs`: home for all new German strings of the rework. Start with the launch texts of `LAUNCH-TEXTE.md` sections
   1 to 3 as formatter functions with the placeholders as parameters, wording byte-exact (status: draft; the main
   orchestrator may replace the wording later, keep each text in one const so that is a one-place edit). Add the
   suggestion DM, wish DM, assignment DM, handoff DM, "bereits vergeben", coach-chat fallback mention, day-14 reminder,
   takeaway link DM, takeaway reminder, player dashboard DM and thread message, onboarding reminder: short natural
   German, du-form, real umlauts, no em dashes. Links per CONTRACT 6.
3. `matching.rs`: `CoachProfile { discord_id: u64, main_heroes, wanted_heroes, rank_min, rank_max, coach_experience,
   time_keys, vacation_from, vacation_until }`, `RequestFacts { hero: Option<String>, rank: String, preferred_coach: Option<u64> }`.
   `select_suggestions(request, coaches, today_berlin, owner_id) -> Vec<Recipient { discord_id, kind: Suggestion|Wish, reason }>`.
   Rules (spec 3.2 and 9): skip owner `662995601738170389` and coaches on vacation (from..=until inclusive, Europe/Berlin
   date; open end when until NULL? treat NULL until as no vacation). Empty profile = no heroes and no rank range: always
   included, reason `empty_profile`. Heroes set and range set: both must match, reason `hero_rank`. Only heroes set: hero
   match, reason `hero`. Only range set: rank match, reason `rank`. Request without hero: hero criterion ignored. Hero
   match = case-insensitive on main ∪ wanted. Rank compare by the bot's canonical rank order (find it, e.g. `RANK_EMOJIS`
   / `combine_rank`; ranks are names like `Oracle`; a range with only one bound treats the other as open). If no coach
   with a non-empty profile matches, everyone not excluded gets it with reason `no_match` (empty-profile coaches keep
   `empty_profile`). The wish coach gets exactly one entry with kind `Wish`, reason `wish`, instead of a suggestion, if
   not on vacation. Deterministic order.
   `profile_complete(profile) -> bool` per CONTRACT 2.
4. `assignment.rs`: `next_assignee(candidates: &[Candidate { discord_id, running_coachings: u32, on_vacation, no_time_for_request, already_tried_this_cycle }], owner_id, rng) -> Next::Coach(u64) | Next::Owner | Next::Done`:
   fewest running first, random tie (rng injectable), skip vacation/no-time/tried/owner; when none left `Owner` once
   (if owner not tried yet), then `Done`.
5. `deadlines.rs`: pure planner. Input snapshot per request: status, `deadline_start_at`, `claimed_at`, `first_claimed_at`,
   `reminder_14_sent_at`, `handoff_21_at`, `silent_closed_at`, active session `voice_started_at`, current `cycle`, the open
   assignment/handoff window (coach, respond_by) if any. Output `Vec<Action>`: `StartAssignment`, `AdvanceChain { expired_coach }`,
   `Reminder14`, `StartHandoff21`, `SilentClose30`. Rules: nothing when `deadline_start_at` is NULL. Day N counts from
   `max(anchor, deadline_start_at)`: open requests anchor = `deadline_start_at` (day 7 = 7 × 24 h), claimed: day 14 and 21 anchor
   = `claimed_at`, day 30 anchor = `first_claimed_at`. Day 14/21/30 only while no voice together (`voice_started_at` NULL).
   Open requests never close. Each action at most once (sent markers). Expired 24 h windows advance the chain.
6. `suggestion_log.rs`: sqlx queries over `coaching.suggestion_log` (insert with ON CONFLICT DO NOTHING returning whether
   inserted, set reaction, open expired windows `respond_by <= now AND reaction IS NULL`, coaches tried in a cycle,
   current cycle of a request) and loaders: coach profiles (`coaching.coaches` new columns), running coachings per coach
   (active sessions), no-time coaches per request (`request_opt_outs`). Use the runtime `sqlx::query` style the crate uses
   (check whether it uses `query!` macros with offline data; match it).
7. `launch_plan.rs`: predicate queries and a shadow report for the launch (spec 7, HANDOVER hard constraints):
   close request 76 (by `bot_request_id` 76; verify it is the test request by reading its row in a test, never live),
   open = status `analyzed` and `legacy_migrated_at IS NULL`, hanging = status `matched` with an active session and
   `voice_started_at IS NULL`, players to give the role back, old cards in 💬coaching-chat (`channel_id = 1461682293105229979`
   and `message_id` set), coaches for the collected DM without a `launch_steps` row `collected_dm:<id>`, existing coaches
   for `welcome_existing_coaches` without `coach_onboarding.welcome_sent_at`. `LaunchPlan` struct plus a `render_shadow()` text
   listing every item it would touch. Read-only; execution comes later in A5.

Tests: unit tests for matching (AC 3 and 4 cases: 9 empty profiles all get it, vacation coach gets nothing; filled profiles
only matching plus empty), assignment order and owner end (AC 12), deadline planner (AC 12, 13 at day 60, 14 incl. legacy
anchor = launch time), and pg tests via test-db-run for the queries and launch plan predicates (seed rows, assert plan).
Proof commands: check, clippy -D warnings, fmt, the tests. Report: module API (signatures), SHA, open points.
