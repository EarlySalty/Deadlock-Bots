# Rebuild brief: server rework, after gate round 3

Branch `discord-neukonzept/umbau`, this worktree. Full verdict with the Gate-Manager's reasoning: `/tmp/claude-1000/-home-nathanael-repos-Deadlock-Brain/04a438f5-6742-4279-9717-69c6ec10c69a/scratchpad/gate7.log`. Read it completely first. This is the last round. Rebuild the two parts, do not patch the reported lines.

## Purpose and background

- The branch replaces the crowded voice panel by a small open panel in `sprachkanal-verwalten` (`ROUTER_TEXT_CHANNEL_ID`) plus one panel per lane in the lane's own chat. All of it sits behind `voice_lane_panel_enabled` (`config/bot.toml`), **off** in production until the owner agrees. Both states must work.
- Earlier rounds patched the same two faults at single sites: rounds 1 and 2 changed owner texts, legacy cleanup and `can_publish`. Read `SWEEP-gate-2.md`, `SWEEP-gate-3.md`, `BRIEF-gate-fix-3.md` and `git log -L` on every place you change.
- Two groups of message surfaces exist: the ones the serversync publisher writes on an operator's `router-apply`, and the ones the running bot writes by itself.

## Rebuild 1: one ownership declaration per Voice-UX surface

One place states for each surface who maintains it with the switch on and off. Exactly one maintainer per surface and state.

| Surface | Switch off | Switch on |
|---|---|---|
| `ROUTER_TEXT_CHANNEL_ID` | serversync | bot, open panel |
| chat of `ROUTER_VC_ID` | serversync | serversync, decided by the integrator: nothing changes there, publishing, editing and forum relink go on |
| lane chats | nobody posts a panel (as today) | bot, lane panels |

- `router_apply`, `cleanup_voice_ux_legacy_messages`, `relink_voice_ux_forum_thread`, the operator warning and the other loops over `VOICE_UX_TARGET_CHANNEL_IDS` (`serversync.rs` around 4663 to 4694, `mcp/public.rs:976`) derive from the declaration, or are exempt with a reason in the member list. No blanket `output.targets.clear()`.
- Order and "last target" logic in `build_voice_ux_publish_output` must still be right with one target.
- The warning names the channel the bot maintains and says the other one is still published here.
- Cleanup deletes only keys and messages the declaration marks as legacy for the current state.
- The panel in the chat of `ROUTER_VC_ID` keeps its buttons with the switch on: every one of them must still answer sensibly, and the guide reply opened from it must not contradict it. Check and record it.
- `open_panel.rs`: try the stored message id first, also when it is not among the last 15 messages. Adopt another message only if it carries the panel's own marker, not any `tv_` button. Both the old and the new panel in this channel must still be recognised at the first start with the switch on, so that it is edited and no second panel appears. An announcement with only a guide button is never adopted.

## Rebuild 2: one permission predicate per lane action

- Button enabled state, click entry (`tempvoice/interface/lane_clicks.rs`) and final handler use the same function.
- "Gesuch posten": lane owner or `manage_channels`, as `handle_post_draft` enforces, plus the one-open-search rules of the database. Do not widen the handler. A live streamer guest never gets the form.
- The refusal names the real reason in short, natural German. Correct `NOT_OWNER` where it promises an action to streamers that they do not get. `LFG_ERR_OPEN_NICHT_DEIN_POST` stays for its own action only.
- Buttons in a shared panel cannot differ per viewer: the enabled state covers what is true for everybody (open search, mode), the entry check covers the person.
- Go through every action of the lane panel once (rename, limit, mode, claim, kick, ban, unban, publish and what else is there) and write a table: action, enabled state, entry check, final check, equal or fixed.

## Fix alongside

- `lane_panel/service.rs` `post_waiting`: leave the waiting list only after a successful post, retry on `Failed`, with a bound. State what happens after a local timeout when Discord accepted the post (possible second panel) and keep that risk no larger than needed. A lane that disappeared leaves the list.
- `router.rs:176`: the label is "Modus" with the switch on.
- One constant for the off-topic category (`service.rs:21`, `engine.rs:2125`).
- `lane_panel.rs:195`: a short hint when "Übernehmen" is grey.
- Doc drift: `WORKFLOW.md:638` and `:660`, `REPORT-voice-panel.md:45-53` and `:225`, `REPORT-onboarding.md:17`.

Leave as is: `serverguide_build.rs:15`, the `link_origin` column, message id lost after timeout or failed store, `my_lane.rs:36`. Do not touch welcome compass, onboarding, server guide or support banner code.

## Must keep working

- Switch off: central panel, `router-apply` for both channels, legacy cleanup, guide text, publish, exactly as today.
- Switch on: panel edit at start, no second panel, surplus messages only reported, never deleted.
- 40 components, 4000 characters, existing custom ids; live messages keep their buttons.
- A failed read never looks like "nothing there".

## Rules and checks

- Global and repo rules apply. No code comments, no `.unwrap()` in production paths, English commits, stage files by explicit path. Hand over with the commit: publishing, gate and live actions belong to the integrator. No subagents. The ledger lines are already written, do not add any.
- `export PATH=$HOME/.cargo/bin:$PATH SQLX_OFFLINE=true CARGO_REMOTE_JOBSERVER=0`, run in `rust/`. Run clippy and tests at the same time.
- `rustfmt --edition 2021 --check --config skip_children=true <changed files>`, `git diff --check`
- `cargo-slot clippy --keep-going -p dl-voice -p dl-bot --all-targets --no-deps -- -D warnings -A clippy::double_must_use -A clippy::items_after_test_module -A clippy::result_large_err -A clippy::needless_range_loop`
- `/home/nathanael/Documents/claude-config/tools/test-db/test-db-run deadlock_test -- cargo-slot test --no-fail-fast -p dl-voice -p dl-bot` (retry only while no slot is free)
- Tests that fail without the fix: each surface has one maintainer in both states; with the switch on `router_apply` still relinks the `ROUTER_VC_ID` panel after a new forum thread and leaves the open panel alone; stored id outside the history wins; announcement not adopted; streamer guest refused at entry with the true reason; `manage_channels` accepted at entry and submit; retry after a failed post.
- Self-review of the full diff against both classes ("one rule, two places": ownership, permission) before the final commit.
- Write `SWEEP-gate-4.md` in this folder: class, search pattern, each member fixed or exempt with a reason, the action table.

Final report: result, proof (commands with results), open points, path of the member list.
