# Report

## Cause layers

1. Mechanism: `dl-voice/src/nudge.rs` had its own privacy query ending in `.ok().flatten().unwrap_or(false)`, so a read error meant "not opted out": `handle_event` fired `voice_return`, `send_nudge_inner` went on. `refresh_existing_state` edited stored DMs with no privacy check at all.
2. Why possible: each module carried its own reader although `dl_community::privacy::is_opted_out` (fail closed) exists. Edits go straight over HTTP; the central DM gate only covers new DMs. Privacy was checked when an event arrived, not where data is written or a DM is edited.
3. Why unnoticed: tests covered only the readable opt-out case; the read error was not logged.
4. Same pattern: `dl-activity/src/text_stats.rs` (wired in `bin/dl-bot/src/main.rs`; fail-open reader and a writer without any recheck) and `dl-voice/src/tracker.rs` `co_player_ids` (owner is rechecked under lock, co players were not).

## Fix

- `nudge.rs`: one reader (`dl_community::privacy::is_opted_out`, fail closed) before voice_return, before every new nudge (including the Steam link request) and before editing a stored DM. A blocked edit keeps the stored message reference.
- `tracker.rs`: opted-out co players are removed from the session log and the session-end feedback.
- `text_stats.rs`: privacy recheck under lock in the write transaction, opted-out co participants removed.
- Left unchanged: the event-time readers in `tracker.rs` and `text_stats.rs` still fail open. Failing closed there would drop runtime state or message counts of members who did not opt out; the write paths are now authoritative.

## Own choices

- Privacy opt-out only, not the DM opt-out, gates the edit of an existing DM (no new message is sent).
- With an unreadable state `!nudgesend` answers with the existing opt-out text (no German text changed).

## Proof

- Red before the fix (test DB on ionos): three dl-voice tests and the text_stats test failed.
- dl-voice all targets: 478 passed, 0 failed.
- dl-activity lib: 135 passed, 8 failed. Baseline without the change to `text_stats.rs`: 134 passed, the same 8 failed.
- clippy `-D warnings -A clippy::result_large_err` for both crates: green. Without the allow, `dl-community` (untouched) fails on that lint.
- `cargo fmt --check`: no diff in the three changed files; other files already differ.

## Open points (not changed)

- 8 red dl-activity tests on the base commit (analyzer, lfg_freetext, outbox, survey_pulse).
- Deadlock-Steam-Bot `is_user_opted_out` returns a `Result`; the callers checked propagate or match the error. No change needed there for this finding.
- `deleted_at` with `opted_out = FALSE`: no writer found that produces it (erase sets both, opt-in clears both). Not a bug.
- `nudge.rs` `has_steam_link` and the kv reads still treat a read error as "none"; not privacy related.

## Gate round 1: BLOCK (1 high), fixed

`finalize` ran `feedback.on_session_end` even when the session write was skipped for an opted-out owner, and the feedback writers had no privacy check, so a new `activity.voice_feedback_requests` row was stored.

- Fix: the request and response inserts in `dl-voice/src/feedback.rs` take `lock_user_privacy_and_is_opted_out` in their own transaction (skip when hidden, error when unreadable). Co-player names are filtered by `hidden_privacy_users`.
- Own choices: the modal submit no longer forwards to the owner or acknowledges when the answer was not stored; it replies with the existing "Anfrage nicht mehr offen" text.
- Twin search: every `INSERT` into the two feedback tables goes through these two functions.
- Proof: 2 new tests red before the fix; `dl-voice` 480 passed, 0 failed; clippy `-p dl-voice -p dl-activity --all-targets --no-deps -D warnings -A clippy::double_must_use -A clippy::result_large_err` exit 0 (both lints hit untouched code with this toolchain).

## Gate round 2: BLOCK (2 medium), fixed

- Modal submit answered every storage error with "Anfrage nicht mehr offen". Now a failed insert asks to retry, a failed status update only logs and the answer is still forwarded (also in the DM reply path), and an unreadable request on the start button asks to retry.
- `mark_notified` and the `voice_nudge_first_seen` / `voice_nudge_done` writes in `nudge.rs` now lock and check privacy in their own transaction. The remaining nudge-state statements are `UPDATE`s that create no row.
- Own choice: one new user-facing text, `FEEDBACK_SAVE_FAILED_TEXT`.
- Proof: `dl-voice` 482 passed, 0 failed; clippy as above exit 0. The 2 new tests for this round were not run red first.
