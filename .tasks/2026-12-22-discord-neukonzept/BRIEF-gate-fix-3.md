# Fix brief: server rework, after gate round 2

Branch `discord-neukonzept/umbau`, this worktree. The gate left six medium findings (two are the same line) and no high one. Full text: `/tmp/claude-1000/-home-nathanael-repos-Deadlock-Brain/04a438f5-6742-4279-9717-69c6ec10c69a/scratchpad/gate6.log`, numbers 1 to 6.

## Budget, because the gate accepts a small fix without another full review

- Change every file with an open finding: `rust/bin/dl-bot/src/serversync.rs`, `rust/crates/dl-voice/src/router.rs`, `rust/crates/dl-voice/src/tempvoice/interface.rs`, `rust/crates/dl-voice/src/router/open_panel.rs`, `rust/crates/dl-voice/src/tempvoice/lane_panel/service.rs`.
- At most 150 changed lines outside tests. No migration, no new config key, nothing on the side.

## Purpose and background

- The branch replaces the crowded voice panel by one small open panel plus one panel per lane. Everything new sits behind `voice_lane_panel_enabled` (`config/bot.toml`), which is **off** in production until the owner agrees. Both states must work: with the switch off, the live central panel and its texts stay complete.
- `RouterInterface::owns_open_panel()` tells whether the switch is on.
- Ownership rule in the engine: when the owner leaves, the longest connected member becomes owner automatically (`tempvoice/engine.rs`, around 910). `Owner übernehmen` therefore only helps when the owner is gone and nobody was promoted (for example after an outage); `evaluate_claim` refuses in every other case.
- Round 1 corrected that rule in the lane panel and in `ROUTER_PANEL_GUIDE_OWNER`, but left twins. Run `git log -L` on the lines before you touch them. Earlier briefs and member lists: `BRIEF-gate-fix-2.md`, `SWEEP-gate-2.md`.

## Classes

**A. `router_apply` treats the live open panel as a legacy message.** (finding 1)
When the bot owns the open panel, `cleanup_voice_ux_legacy_messages` must neither delete the KV entry `ROUTER_PANEL_KV_NS`/`ROUTER_PANEL_MESSAGE_KEY` nor delete the message it names. Check both: `legacy_cleanup_candidates` are loaded from the same stored id and `is_voice_ux_legacy_cleanup_candidate` matches on custom ids, so the live panel itself may be deleted. Check the dry run too: it must not list the live panel as a candidate. With the switch off, cleanup behaves exactly as today. Decide the LFG key the same way: does anything live still store a message under it?

**B. A text says a member gets the lane through the claim button when the owner is gone.** (findings 2, 3, 5)
Known members: `ROUTER_PANEL_MANAGE_INTRO`, the "Owner Claim" bullet of `global_panel_embed`, the button line in `ROUTER_PANEL_GUIDE_BUTTONS`. Search `Owner`, `übernehm`, `claim`, `weg ist` over every user-facing string in `dl-voice` and `dl-bot`, asset TOMLs and `config/` included, and list each member. Every text states the automatic handover first; the button is only the way out when nobody was promoted. Short, natural German, no em dash in a sentence you rewrite, real umlauts.

**C. The guide describes controls the member cannot find.** (finding 4)
With the switch on, `voice:guide:detail` must not explain saving and loading of lane presets (no new panel has these buttons) and must say that the controls of a lane are in the text chat of that voice channel and that "Mein Kanal" leads there. Check every other button name in the guide against what the open panel and the lane panel really offer with the switch on. With the switch off the guide stays as it is, apart from class B. All callers use the same variant (`router.rs` around 2438, 2619, 2938, and the wording checks in `serversync.rs`).

**D. A button is enabled although the database refuses the action.** (finding 6)
`lfg_posts_owner_active_uidx` allows one post per owner with status `creating` or `open`; `lane_id` is unique as well. `can_publish` has to be false when the owner has an active post anywhere or the lane has one, with exactly the statuses the index uses. Then follow the refusal path: `is_unique_violation` in `lfg_panel.rs` around 2248 answers "Für diese Lane läuft schon ein Gesuch." also when the owner's other post is the reason. Give that case a true answer (for example "Du hast schon ein offenes Gesuch.") by looking at the violated constraint. If the button turns grey because of a post elsewhere, it must become usable again after that post closes or expires: find what refreshes the lane panel today and make sure this case is covered, or state in the member list why it is.

**E. Small and safe, do it in the same files.** (finding 8)
`apply_open_panel` picks the oldest candidate and uses the stored panel id only as a fallback. Prefer the stored id when it is among the candidates.

Leave the other LOW findings as they are.

## Must keep working

- Switch off: central panel, router apply, legacy cleanup, guide text, LFG publish as today.
- Switch on: panel edit at start, no second panel, surplus messages only reported, never deleted.
- Component limits (40 components, 4000 characters) and the existing custom ids; live messages keep their buttons.
- A failed database read never looks like "nothing there" where that leads to a wrong action. State your choice for `can_publish` in the member list.

## Rules and checks

- No comments in code, no `.unwrap()` in production paths, commits in English, stage files by explicit path. Handing the branch over ends with the commit: publishing, the gate and any live action belong to the integrator. No subagents.
- `export PATH=$HOME/.cargo/bin:$PATH SQLX_OFFLINE=true CARGO_REMOTE_JOBSERVER=0`, run in `rust/`. If a `query!` macro changes, the offline data has to match; prefer the runtime `sqlx::query_scalar` form already used there.
- `rustfmt --edition 2021 --check --config skip_children=true <changed files>`
- `cargo-slot clippy --keep-going -p dl-voice -p dl-bot --all-targets --no-deps -- -D warnings -A clippy::double_must_use -A clippy::items_after_test_module -A clippy::result_large_err -A clippy::needless_range_loop`
- `/home/nathanael/Documents/claude-config/tools/test-db/test-db-run deadlock_test -- cargo-slot test --no-fail-fast -p dl-voice -p dl-bot` (retry only while no slot is free)
- Tests: A (switch on keeps the id and the message, switch off cleans up), C (both guide variants), D (owner post elsewhere, status `creating`, refusal text per constraint), E (stored id wins over an older candidate). Each must fail without its fix.
- Write the member list to `SWEEP-gate-3.md` in this folder: class, search pattern, each member fixed or exempt with a reason. Commit everything.

Final report: result, proof (commands with results), open points, path of the member list.
