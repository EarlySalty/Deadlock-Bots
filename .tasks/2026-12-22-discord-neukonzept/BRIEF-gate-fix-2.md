# Voice panel and onboarding, gate round 1: fix brief

Worktree and branch: this checkout, `discord-neukonzept/umbau`. Read `DECISIONS.md` in this folder first. New
commits only: no merge, rebase or amend. You are a leaf worker: no subagents, no gate run, no push. Never touch
Discord, a live database or another repository.

## Purpose of the branch

One Components V2 panel per temporary voice channel (`dl-voice/src/tempvoice/lane_panel*`, behind a switch in
`config/bot.toml`, off until the owner says yes) and the approved onboarding with server guide
(`dl-bot/src/serversync/onboarding_build.rs`, nothing applied yet). History: `REPORT-voice-panel.md`,
`REPORT-onboarding.md`, ping measurement in `REGISTER.md`.

## Class A: the onboarding promises something no code does (medium)

"Spielersuche" says "Ping, wenn jemand Mitspieler sucht", "Streams" says "Ping, wenn jemand live geht". Nothing
sends either ping. The wording is approved by the owner and only the owner decides between sending pings and
changing the text, so do NOT change the texts and do NOT build a sender.
Rule: an answer whose ping has no sender blocks the apply. Add the builder blocker (the existing `blockers`
list) naming the answer in plain German; the preview still renders everything. Mark it in the answer table as
data (for example a field on the answer), not as a name comparison elsewhere.
Search: every `Ping` description in `INTEREST_ANSWERS`; for each one name the sender in code or evidence in
`REGISTER.md`. An answer without evidence gets the marker too. Report the list.
Also (low, cheap): `Answer::covers` drops extra roles or channels of a live option silently. Make an extra role
or channel a named blocker or a named warning in the preview, whichever matches the existing pattern.

## Class B: a reply claims success for work that is only queued (medium, 2 findings)

`tempvoice/interface/lane_clicks.rs` `lane_rename`: "Name geändert" is sent after a queue insert. The worker may
hold the rename back for up to 360 s or fail. `rename_queue::is_throttled` is true for about two seconds only.
Rule: a reply states only what has happened. Remove `is_throttled` and `RENAME_THROTTLED` (single caller) and
answer: heading "#### Name wird geändert", then "Dein Kanal heißt gleich **X**. Discord erlaubt nur wenige
Umbenennungen, deshalb kann es ein paar Minuten dauern."
Search: every caller of `rename_channel` and `enqueue_or_direct` in the files of this branch and every success
text next to it, the modal path included. Escaping and length checks of the name stay as they are.

## Class C: panel text contradicts the real rule (medium)

`tempvoice/lane_panel.rs:152` says a ban counts "für diesen Kanal". Real rule: it sits on the owner's list and
counts for all channels of that owner until lifted. New text: "Spieler rauswerfen oder sperren. Eine Sperre gilt
für alle Kanäle des Owners, bis sie aufgehoben wird."
Search: every text in the lane panel, in `lane_clicks.rs` and in `voice_ux_publish.rs` about sperren, Bann,
rauswerfen, Limit, Owner, übernehmen; compare each with the code that runs. Report the list.

## Class D: Discord request without a total timeout under a shared lock (medium, 2 findings)

`lane_panel/service.rs` holds the one `panels` mutex across `post_rich` and `edit_rich`. The port in
`dl-voice/src/glue.rs` (about 1553 to 1595, `TempVoiceInterfacePort for CacheSnapshot`) uses `send_raw_public`
and `http.edit_message` without a limit.
Rule: every request of this port is bounded. Use `send_raw_bounded` and `adapter.rest(...)`; also
`recent_bot_messages` and every other request made while the mutex is held.
A timed-out post has an unknown outcome: check what the service does afterwards. It must not post again on every
tick, and "Mein Kanal" must still work.
Search: every `.await` on a port or database call in `lane_panel/service.rs` while a guard is alive.
Also (low, cheap): `post_waiting` removes a lane before `post`; while the restore has not succeeded it must leave
the waiting lanes alone. A failed read in `has_open_search` is logged with the lane id.

## Class E: a test that asserts nothing (low)

`print_panel_samples` in `lane_panel/tests.rs` and the leftover `println!` in the router test: remove them.
Search: `println!` in every test this branch adds.

## Must keep working

- Switch off: no lane panel is posted, edited or stored; the old panel channel works as before.
- A click acts on the channel of the panel; only owner or authorised people may change it.
- The third question keeps every answer separate, the rank question keeps wording and twelve answers.
- At most 40 components and 4000 characters per message; rank gate stays off, its code stays.
- `rename_queue` keeps its window, order and failure states for all other callers.

## Rules and checks

No code comments, no `.unwrap()` in production paths, German text with real umlauts, no dashes as sentence breaks.
Tests only for the concrete bugs: blocker present and apply refused, honest rename reply, timed-out edit frees
the lock, waiting lane survives a failed restore.
`export PATH=$HOME/.cargo/bin:$PATH SQLX_OFFLINE=true CARGO_REMOTE_JOBSERVER=0`; compile only through
`cargo-slot check|clippy|test` in `rust/`. Database tests only as
`/home/nathanael/Documents/claude-config/tools/test-db/test-db-run deadlock_test -- cargo-slot test -p <crate>`
(slots may be busy; retry a few times). Format with
`rustfmt --edition 2021 --config skip_children=true <file>`. Stage files by path, commit in English, trailer
`Co-Authored-By: Claude Opus 5.6 <noreply@anthropic.com>`.

Report: result, proof (commands with exit codes), member list per class (fixed or exempt with reason), open
points, commit SHAs. Write the member lists to `SWEEP-gate-2.md` in this folder and commit it.
