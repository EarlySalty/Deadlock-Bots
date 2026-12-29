# Integrator sweep, voice panel split branch, gate round 1 of this branch

Scope: all added lines of `git diff origin/main...HEAD -- rust` outside test files. The branch is the voice panel half of the split the Gate-Manager ordered after round 4 of `discord-neukonzept/umbau`. The onboarding half is `discord-neukonzept/onboarding-split` (ALLOW in round 2).

## Failed read or write treated as "nothing there" (the class of round 4)

Pattern: `unwrap_or`, `unwrap_or_default`, `.ok()`, `Err(_)`, `if let Ok`, `let Ok(`, `let _ =`. 22 hits. The full member list of the crate is in `REPORT-voice-panel.md`, section "Every remaining pattern hit".

| Hit | Result |
|---|---|
| `main.rs` `voice_lane_panel_enabled.unwrap_or(false)` | exempt, missing config key means off |
| `serversync.rs`, `lfg_panel.rs` `panel_message_id`, `open_panel.rs` `stored_open_panel_id`, `lane_panel.rs` id parsing | exempt, the read error is returned before; only a stored value that is no number becomes "none" |
| `lfg_panel.rs` publish click, `lane_owner_and_mode` | exempt, error and missing lane both answer "could not be created" and post nothing |
| `rank.rs` `is_enabled` `unwrap_or(true)` | exempt, column default for a missing row; the read error is returned |
| `rank.rs` status text `.ok()` | exempt, shows "Gerade nicht lesbar" and logs |
| `router.rs` two preset reads, `engine.rs` router lane creation | exempt, logged; a new lane starts with default values and nothing stored is overwritten |
| `open_panel.rs` history | exempt, planning only; `publish_open_panel` refuses to post without a readable history |
| `engine.rs` `initial_owner_id.unwrap_or(owner_id)` | exempt, old rows without the column value |
| `engine.rs` lane announcement channel | exempt, no receiver means the switch is off |
| `engine.rs` region overwrite result ignored | exempt, unchanged from main, set again on every owner change |
| `lane_clicks.rs` `CLICKED_LANE.try_with` | exempt, a click outside a panel has no fixed lane |
| `service.rs` name, category, receiver lock | exempt, display fallback; the category falls back to the one the engine knows |
| `voice_surfaces.rs` `of_channel` | exempt, every other channel is a lane chat |

Fixed in this sweep: a failed tag deny in Discord is no longer remembered as set; `tv_rank_pref_sel` and the router mode buttons no longer report a failed write as saved; the tag service keeps its cache on a failed load, retries, and the tag filter starts only with loaded tags.

## Edge values of new fields

| Field | Values | Readers |
|---|---|---|
| `voice_lane_panel_enabled` | missing, false, true | missing equals false in `main.rs`; settings catalog names the default; serversync, router and lane panels all ask `voice_surfaces.rs` |
| `tv_lane:{channel}:{action}` | no number, 0, unknown action, lane gone | `parse_lane_action` rejects the first two; unknown action and missing lane answer with a sentence |
| panel message ids in the KV store | missing, no number, deleted message | missing or no number: search in the history; deleted: next candidate or a new post |

## Left open, unchanged from main

`feedback.rs` privacy purge, `nudge.rs` DM reads, `rank.rs` `subrank_from_db`: recorded for follow-up, outside this branch.
