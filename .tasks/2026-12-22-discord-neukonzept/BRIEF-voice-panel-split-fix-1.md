# Fix brief: voice-panel-split, gate round 1 (BLOCK)

Role: fresh fixer. Worktree `/home/nathanael/.t3/worktrees/Deadlock-Bots/discord-neukonzept-voic-00ca826356f36adb`, branch `discord-neukonzept/voice-panel-split`. Work only there. Start no subagents. New commits, no amend, push the branch. The integrator runs the gate, merge and deploy.

## Background
The branch adds a control panel ("Mein Kanal") for temporary Discord voice lanes behind the switch `voice_lane_panel_enabled` (off at deploy). Owners see and click lane settings; the bot stores presets, tags, lurkers and bans in Postgres. The branch already changed most reads in these files so that a failed read is never taken as "nothing stored" (see `SWEEP-voice-panel-split.md`, `REPORT-voice-panel.md`). The gate found siblings that were left open. Gate output: `GATE-voice-panel-split-round-1.txt` in this folder.

## Class to close (scope is the class, not the sites)
Rule 1: a failed read (DB or Discord) must never become a default that is then stored, written to Discord (name, limit, overwrite, role, message) or shown as a fact.
Rule 2: a failed DB write must never be answered or logged as success, and later steps that rely on it must not run.
Applies to every production line of every `.rs` file in `git diff --name-only origin/main...HEAD`, also lines unchanged from main. "Unchanged from main" and "existed before" are no exemptions.

Search patterns: `unwrap_or`, `unwrap_or_default`, `.ok()`, `Err(_)`, `if let Ok`, `let Ok(`, `let _ =`, `.is_ok()`, `_ =>` on a Result, and functions returning `()`, `bool` or `Option` whose body swallows a sqlx or port error. A prepared candidate list (parse helpers included, so many are harmless): `/tmp/claude-1000/-home-nathanael-repos-Deadlock-Brain/04a438f5-6742-4279-9717-69c6ec10c69a/scratchpad/sweepB.txt`. Then follow each reader function to ALL callers (`rank_pref`, `subrank_from_db`, `active_mod_tags`, `is_enabled`, `remove_lurker`, `set_lane_base`, `lane_owner`, ...).

Known members:
1. `dl-voice/src/rank.rs` `subrank_from_db`: return a `Result`; `rank_tuple`, `first_ranked`, `reconcile_channel` stop without touching anchor, overwrites or name.
2. `rank.rs` `RankStore::set_enabled`: return a `Result`; enable/disable must not continue, the command answers honestly.
3. `dl-community/src/tags.rs` `active_mod_tags`: return a `Result`; `tags_ui.rs` (about 302 to 323) answers with an error sentence, not "Keine aktiven Mod-Tags." Check `cleanup_expired` and `has_active_mod_tag` too.
4. `dl-voice/src/tempvoice/engine.rs` `owner_rank_anchor` (claim path without preset): no rename and no write on failure.
5. `engine.rs` `desired_lane_name` (`set_lane_template`, `refresh_name`): no rename on failure.
6. `engine.rs` `status_base_name` and its user in `glue.rs`: skip the voice status rename on failure.
7. `engine.rs` `toggle_lurker` and every other `remove_lurker` call: report failure, do not reset role, nick or limit twice.

Low findings to fix as well: `main.rs` lanes present before a late tag load are never rechecked; `looks_missing_message` (`open_panel.rs`, `interface.rs`) matches "404"/"10008" as a substring of texts that contain ids or URLs, so classify by the structured error or an exact code; the mock switches `fail_recent`/`fail_edits` in `router.rs` tests are unused, so use them in a test "no post without a readable history" or remove them; `engine.rs` `apply_category_source` may overwrite `source_staging_id` when moving Off Topic to Ranked.

## Must keep working
- With the switch off, normal success paths behave exactly as on main.
- Fire-and-forget Discord calls (delete reaction, voice channel move, ephemeral cleanup) and channel sends to a dropped receiver may stay ignored, but a DB write result may not.
- Parse helpers on user input may keep defaults.
- A transient failure must be retried or repaired by an existing tick or by the next user click; do not remember a failed write as done. A new retry needs a limit or a tick, no hot loop.
- Existing German user texts stay. New ones are natural German with real umlauts and no dashes as sentence breaks, in the style of „Das konnte gerade nicht gespeichert werden. Versuch es bitte gleich nochmal.“
- No new migration, no code comments, no `.unwrap()` in production paths.

## Tests and proof
Add tests only for members 1 to 7 (failing store or mock: nothing written, honest answer). Red first is not required.
Checks (compile only off host): `export PATH=$HOME/.cargo/bin:$PATH SQLX_OFFLINE=true CARGO_REMOTE_JOBSERVER=0`, in `rust/`:
- `rustfmt --edition 2021 --check --config skip_children=true <changed files>`
- `cargo-slot clippy --keep-going -p dl-voice -p dl-bot -p dl-central-db --all-targets --no-deps -- -D warnings -A clippy::double_must_use -A clippy::items_after_test_module -A clippy::result_large_err -A clippy::needless_range_loop`, and the same with `-p dl-community --lib --no-deps`
- `bash /tmp/claude-1000/-home-nathanael-repos-Deadlock-Brain/04a438f5-6742-4279-9717-69c6ec10c69a/scratchpad/dbtest.sh <worktree> <logfile> -p dl-voice --no-fail-fast`, the same for `dl-community` and `dl-bot`

## Report
Update `SWEEP-voice-panel-split.md`: per file the pattern, member count, and each member as fixed or exempt with a concrete reason; correct old rows that called gate findings exempt. List new German texts. Final message: result, proof, open points, path. Then settle your thread.
