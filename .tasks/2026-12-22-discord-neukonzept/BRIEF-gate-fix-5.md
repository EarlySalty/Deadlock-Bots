# Brief: failed reads in the voice crate (package B, after gate round 4)

Role: leaf worker (fixer). Worktree `/home/nathanael/repos/Deadlock-Bots/.claude/worktrees/discord-neukonzept`, branch `discord-neukonzept/umbau`. Write only below `rust/crates/dl-voice/` and `REPORT-voice-panel.md` in this folder. Do not merge, push to main, run the gate or deploy.

## Background

The branch gives each voice channel its own panel behind `voice_lane_panel_enabled` (off). `REPORT-voice-panel.md` and `SWEEP-gate-4.md` hold purpose, history and what must keep working. Gate round 4 blocked on one fault in several places: a database error is collapsed into the empty answer, and the code then acts or writes on it. Commit `d3721ee60` fixed only the unban button. The previous sweep missed `set_tag_block`, so do not trust it.

The branch is being split by another worker into onboarding/texts (package A) and this voice package. Your commits are cherry-picked onto the voice branch, so keep them free of files outside the paths above.

## Goal

No path in `dl-voice` treats a failed read of bans, presets, lane state or panel state as "nothing there" when the next step changes a permission, writes a row or tells a member something about that state.

Search patterns, run over the whole crate outside tests: `unwrap_or_default`, `unwrap_or(`, `unwrap_or_else(|_`, `.ok().flatten()`, `.ok()?`, `if let Ok(`, `Err(_) =>`, on any result that comes from a query, the store or a KV read. Also store functions that swallow the error themselves and return a plain value (example: `lane_tag_filter`). Known examples, not the scope: `engine.rs` `apply_owner_bans`, `clear_owner_bans`, `set_tag_block`, `apply_owner_default_preset`, the preset read near line 1117; `interface.rs` `prefs_open_reply`, `current_or_new_default` and its callers; `router.rs` `default_preset`, `ensure_default_mode_if_missing`, `user_owns_tempvoice_lane`; `interface/lane_clicks.rs`.

## Required behaviour

- Permissions keep the stricter known state. `set_tag_block` keeps the connect deny when the ban state is unknown, and the lane's tag-block memory must still allow a later release (today the member is removed from the set before the read).
- `apply_owner_bans` and `clear_owner_bans`: retry a failed read or a failed Discord write with a fixed bound (3 attempts, short growing pause), do not hold `voice_pair_operations` while pausing, and re-check before each attempt that the lane still exists and that the owner is still (apply) or no longer (clear) this member. After the last attempt: one error log line with channel and owner, no further loop. A retry must not delay the lane creation or claim reply. `clear` must not remove a deny that the new owner's bans or the tag filter still need.
- Preset paths never write after a failed read. The stored row stays untouched. The member gets a short German sentence such as "Deine Voreinstellung ist gerade nicht erreichbar. Versuch es gleich noch einmal."; reuse the existing `failed_reply` helper and tone.
- Creating a lane must still work when only the preset read fails: use defaults for the channel, log it, save nothing.
- Reads that only feed statistics, logs or optional decoration may stay as they are. List them as exempt with the reason.

## Low findings from round 4 that belong here

Fix when the change is small, otherwise list as open: `lane_panel.rs:21` duplicate emoji constant; `lane_panel/my_lane.rs:37` imprecise sentence for members in a router or staging channel; `lane_panel/service.rs:446` off-topic state from the stored category; `lfg_panel.rs:2733` old button in off-topic lanes (deliberate, leave).

## Proof

- Tests only for the contract: a failing read keeps the deny, keeps the stored preset, and the bounded retry ends. Use the existing failure injection of `interface.rs` tests from `d3721ee60`.
- `test-db-run deadlock_test -- cargo-slot test -p dl-voice`, the clippy call from `REGISTER.md`, `rustfmt --check` on changed files, `git diff --check`.
- A member table in `REPORT-voice-panel.md`, new section "Failed reads": every hit of the patterns, fixed or exempt, one reason each.

Commit verified states, own files only. Report: result, proof, open points, path. Own decisions listed as own.
