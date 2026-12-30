# Report: three-way split of voice-panel-split (PR #494)

Source: `c84969f67`. Merge base of all three branches: `f64b56c94`. Nothing merged, no gate run, nothing deployed; `voice-panel-split` and `account-link` were not touched.

## Result

| Order | Branch (`discord-neukonzept/...`) | Head | Code diff to its base (rust, config, assets) | Files |
|---|---|---|---|---|
| 1 | `reliable-reads-stats` (on main) | `e379f21cf` | 105,393 bytes, +908/-450 | 12 |
| 2 | `reliable-lanes` (on 1) | `d5a194d25` | 196,429 bytes, +2607/-638 | 9 |
| 3 | `lane-panel` (on 2) | `010341dd6` plus the docs commit with this report | 197,022 bytes, +2968/-1084 | 24 |

The switch stays off: `config/bot.toml` has `voice_lane_panel_enabled = false`.

## Proof

`git diff lane-panel c84969f67 -- rust config assets`:

```
 rust/crates/dl-voice/src/tempvoice/engine.rs | 2 +-
-            return true;
+            return true; // wie Original ohne TagService-Cog
```

Test names (`#[test]` / `#[tokio::test]` in dl-voice, dl-community, dl-core, bin): merge base 2289, package 1 2297, package 2 2324, package 3 2354. None lost from base to 1 or from 1 to 2. From 2 to 3 only main's nine static panel tests go, as in `c84969f67`. The set at package 3 is identical to `c84969f67`.

Packages 1 and 2 contain no `lane_panel`, `lane_clicks`, `open_panel`, `my_lane`, `voice_surfaces` or switch identifier, except main's own static `lane_panel_body*` / `lane_panel_embed` in `interface.rs`.

## Checks

| Branch | clippy `-D warnings` | Tests (passed / failed / ignored) | rustfmt, `git diff --check`, gitleaks |
|---|---|---|---|
| 1 | dl-voice, dl-bot, dl-central-db (all targets), dl-community (lib): ok | dl-voice, dl-bot, dl-community with `testing`: 1859 / 0 / 54 | ok |
| 2 | dl-voice, dl-bot, dl-central-db: ok | dl-voice, dl-bot: 1156 / 0 / 13 | ok |
| 3 | dl-voice, dl-bot, dl-core, dl-central-db (all targets): ok | dl-voice, dl-bot, dl-core: 1273 / 0 / 15 (two single-test reruns with 66 filtered out not counted) | ok |

## Files per package

Package 1: `dl-bot/src/main.rs`; `dl-community/src/{tags,tags_ui}.rs`; `dl-voice/src/{glue,rank,stats,status,tracker}.rs`; `dl-voice/src/tempvoice/{engine,interface}.rs`; `tempvoice/engine/{reconcile,reconcile_tests}.rs`.

Package 2: `dl-voice/Cargo.toml`; `dl-voice/src/{glue,lfg_panel,router}.rs`; `dl-voice/src/tempvoice/{engine,interface,logic,store}.rs`; `tempvoice/engine/reconcile.rs`.

Package 3: `config/bot.toml`; `dl-bot/src/{main,mcp,serversync}.rs`, `mcp/public.rs`, `serversync/voice_ux_publish.rs`, `supporter/roles.rs`; `dl-core/src/{runtime_config.rs,settings_catalog.tsv}`; `dl-voice/src/{glue,lfg_panel,lib,router,voice_surfaces}.rs`, `router/open_panel.rs`; `tempvoice/{engine,interface,lane_panel,mod}.rs`, `interface/lane_clicks.rs`, `lane_panel/{engine_tests,my_lane,service,tests}.rs`.

## Deviations from the brief's boundaries

- Package 1 also holds what its signature changes force elsewhere: the `Result` form of `rank_gate_active` and its callers in `tempvoice/engine.rs`, `reconcile.rs`, `interface.rs`.
- Package 1 also holds `recheck_tag_filters` (used by the tag rehydrate block in `main.rs`) and `gone_is_done` with its use in `RankGlue`.
- Package 2 keeps main's router panel as it is: `register()` and `RouterPanelHandler { router }` stay in main's form; package 3 brings the final form.
- Package 2 has `handle_publish_from_lane` in `lfg_panel.rs` as one function without the panel presence check; `c84969f67` splits it for the lane panel.
- Transitional code, checked line by line: every line of the code, config and asset files changed in packages 1 and 2 also exists in the same file at the merge base or at `c84969f67`. No new line was written; only the arrangement in the two items above is specific to the split.
- Tests that go through panel code paths sit in package 3 although they also cover rework behaviour: `rename_replies_do_not_claim_the_name_has_changed`, `off_topic_lane_gets_its_reason_at_entry_and_submit`, `lfg_lane_panel_draft_is_refused_after_leaving_the_lane`, and `lane_panel/engine_tests.rs`.
- Pure panel copy changes (router panel intro, owner and button guides, global panel "Owner Claim" text) sit in package 3.

## Open points

1. `origin/main` moved to `bff20df6d` after the cut base. A test merge of each branch conflicts in one hunk of `dl-voice/src/stats.rs`: both sides added an opt-out read to the community points reply (main: `dl_community::privacy::read_opted_out`, branch: `self.tracker.is_opted_out`). The conflict is already in package 1. Not resolved here, because package 3 had to stay equal to `c84969f67`. The checks above ran on the old base.
2. The round-4 fixes (in `4a1ebda7a`) have not been seen by any gate reviewer.
3. Packages 2 and 3 are above the 150 KB guide. Possible further cuts, neither compiled nor done:
   - Package 2: engine, store, logic, reconcile (about 111 KB) before interface, lfg_panel, router, glue (about 85 KB).
   - Package 3: router open panel with its serversync parts (router.rs, open_panel.rs, serversync; about 85 KB) before the lane panel.
4. Notes from gate round 3 are unchanged by this cut and were not re-checked: possibly unused `dl-core` dependency (`dl-voice/Cargo.toml`), cache mutex held across database reads (`dl-community/src/tags.rs`), in-memory-only marker (`tempvoice/lane_panel/service.rs`), documentation lines in SWEEP/REPORT files.
5. The user's reference image of 2026-12-22 11:23 (ref `c7500d33-4fe9-4be3-b2ff-7b1c9caec9da`) was not forwarded to this worker.
6. The task folder `.tasks/2026-12-22-discord-neukonzept` is taken over from `voice-panel-split` onto `lane-panel` together with this report (own choice, so that it does not get lost if the old branch is deleted).
