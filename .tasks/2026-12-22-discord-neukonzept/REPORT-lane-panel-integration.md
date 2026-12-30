# Report: package 3 integrated on main (router open panel, lane panel)

Brief: `BRIEF-lane-panel-integration.md`. Sweep: `SWEEP-lane-panel.md`.
Base: main moved during the work (979ff9a2, then 02deff8a). The later main commits touched
`serversync.rs`, `lfg_panel.rs` and `engine.rs`; origin/main was merged into 3a and 3a into 3b without
conflicts and both branches were checked again. After those checks main moved to fecf6e44 (3 commits,
only `dl-activity/src/lfg.rs` and `dl-core/src/ranks.rs`, dry-run merge clean, not merged here).

## Result

| Branch | Content | Diff (`rust config assets`) |
|---|---|---|
| `discord-neukonzept/router-open-panel` (3a, b680f321) | open panel in the manage channel, voice surfaces, serversync and MCP parts | 106,586 bytes |
| `discord-neukonzept/lane-panel-main` (3b, on 3a) | lane panel, lane clicks, "Mein Kanal", switch, configuration | 99,012 bytes |

Not done by design: no gate run, no merge, no deploy, no Discord call. `lane-panel` was not touched.
The switch `runtime.community.voice_lane_panel_enabled` is `false` in `config/bot.toml`. In 3a the
value does not exist yet; 3a passes a literal `false`, so 3a alone cannot turn the panel on.

## Proof

| Check | 3a | 3b |
|---|---|---|
| clippy `-D warnings` (dl-voice, dl-bot, dl-core, dl-central-db, all targets) | exit 0 | exit 0 |
| dl-voice tests | 557 passed, 0 failed, 2 ignored | 583 passed, 0 failed, 2 ignored |
| dl-bot tests | 678 passed, 0 failed, 11 ignored | 678 passed, 0 failed, 11 ignored |
| dl-core tests | 95 passed, 0 failed, 2 ignored | 95 passed, 0 failed, 2 ignored |
| dl-central-db tests (`--include-ignored`, contains the guild scope and registry tests) | 119 passed, 0 failed | 119 passed, 0 failed |
| rustfmt, `git diff --check` | clean | clean |
| gitleaks | no leaks | no leaks |

dl-bot ran with `--test-threads=4`. With the default thread count the shared test database ran out of
locks ("out of shared memory", `max_locks_per_transaction`): 29 (3a) and 43 (3b) tests failed for that
reason only and passed in the rerun.

## Main's rules applied to package 3 code

- Lane rename from a lane panel now goes through `TempVoiceEngine::rename_lane` (write gate and
  revision). The branch called the Discord port directly.
- The lane panel reads the lane chat before every post, so an unclear send is never repeated blindly.
- Main's off texts and the global interface text are restored word for word.
- Lane panel texts used four-hash headings, which Discord shows literally and main had dropped. They
  use three hashes now (8 strings and the rename test), commit 638adde9.
- The gate findings of the old `voice-panel-split` rounds were rechecked: LFG render hash, stats
  save error text, `!punkte` read error and the lurker seats are covered by main; retired panel
  handling is present; the in-memory marker is harmless (sweep, section 4).

## Visible changes with the switch off

| Surface | Change | Proof |
|---|---|---|
| static panels (manage channel, router voice chat) | no new message, no edit at start | `ensure_panel` returns before any call unless the surface is the bot open panel |
| router panel | main edits it with the bot body at every start; these branches write nothing, so the current message stays | `router.rs` `ensure_panel`; see open point 1 |
| LFG | no change | new replies are only reachable from a lane panel button |
| serversync publishers | no change in the published body; new warnings only with the switch on | `voice_surfaces.rs` gives both channels to serversync when off |
| start-up tasks | lane panel service is not created; the old rehydration of per-lane rows is gone | main writes no interface row with a lane id |
| replies to existing buttons | unchanged | lane click handling only reacts to the new `tv_lane:` ids |

Expected visible changes on deploy: none. This is proven from code and tests, not from a live run.

## Open points

1. With the switch off the manage channel message keeps the body main last wrote. The next manual
   `router-apply` publishes serversync's body instead, which looks different. After switching on and
   off again one `router-apply` is needed, otherwise the open panel stays and "Mein Kanal" answers
   that there is no panel.
2. A lane created seconds before a restart gets no automatic panel; "Mein Kanal" posts or adopts it.
3. Legacy per-lane panel rows are no longer edited or removed with the switch off.
4. With the switch on and no LFG forum configured the text names the search forum next to a greyed
   button.
5. Main's global interface and guide texts about "Owner Claim" are partly outdated against automatic
   succession.
6. Switching on, and how the panel looks, needs the user's yes. Nothing was shown in Discord here.

## Own decisions

- The thread started in a Deadlock-Brain worktree; the work ran in an own worktree of Deadlock-Bots
  (`.claude/worktrees/lane-panel-integration`).
- Cut between 3a and 3b as above. 3a carries the literal `false` instead of the configuration value.
- 3b is one code commit, one heading fix, the task documents and the merge of 3a with current main.
  Both branches need their own gate, 3a first.
- Recheck of the merged main changes (2026-12-30): rank ladder only, nothing to adapt in the package
  (sweep, last section).
- Retired static router panel writer: removed as on the source branch.
- Deleted the own local scratch branch `scratch/lane-panel-tree` (fbb5ca91, never pushed); its package
  content is in cd0a65bc.

## Removed tests

4048 tests on main 02deff8a, 4080 on the integrated tree at that base. 11 tests of this package were removed:

| Removed | Reason or replacement |
|---|---|
| `lane_panel_body_enthaelt_python_lane_embed` | static lane embed is gone; `lane_panel/tests.rs` covers the new panel |
| `idempotent_ueber_kv_gepflegt` | `open_panel_edits_the_stored_message_even_outside_the_history` |
| `adoptiert_v2_panel_aus_history_bei_leerer_kv` | `open_panel_prefers_the_stored_message_over_an_older_candidate`, `open_panel_edits_the_existing_message_and_only_reports_the_surplus` |
| `adoptiert_nur_panel_mit_router_spawn_custom_id` | `open_panel_never_adopts_an_announcement_with_only_a_guide_button` |
| `postet_nicht_blind_wenn_history_scan_fehlgeschlagen` | `open_panel_is_not_posted_without_a_readable_history` |
| `postet_nichts_wenn_die_panel_id_nicht_lesbar` | `open_panel_writes_nothing_when_the_stored_id_is_unreadable` |
| `meldet_eine_nicht_gespeicherte_panel_id` | `open_panel_reports_an_unsaved_message_id_as_an_error` |
| `cleanup_loescht_legacy_panels`, `dry_run_kuendigt_legacy_cleanup` | the open panel never deletes, surplus messages are reported; serversync keeps its own legacy cleanup |
| `router_panel_attachment_validation` | the panel has no banner attachments any more |
| `router_panel_body_ist_components_v2` | `open_panel_is_grey_complete_and_within_limits` |

The other tests that exist only on the old branch were removed by main itself since the merge base.

## The user's words, point by point

| Point | State |
|---|---|
| voice bot embeds clumped and unclear, adjust the UIs, ordered and not overloaded | built (open panel, per-lane panel), switched off; not visible until the user says yes |
| disable the ranked gate but keep the code | `RANK_GATE_ENABLED` stays false, lane presets offer no rank |
| "Erstmal keine neuen DMs" | no new direct message in these branches |
| no static FAQ panel, coaching panel embed in threads, Deadlock-style panel preview | not part of this package |
| image of 2026-12-22 11:23 UTC (ref c7500d33-4fe9-4be3-b2ff-7b1c9caec9da) | was not forwarded to this worker and was not checked against it |
