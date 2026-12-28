# Twin sweep after gate round 1

Run by the integrator on 0d3e73f9b over `git diff origin/main...HEAD`, not only over the fix commits.

| Class | Search pattern | Members | Result |
|---|---|---|---|
| 1. A live Discord object is found by its display name | `\.name\b`, `normalized_name`, `resolve_channel`, `CHANNEL_NAME` in the welcome, team, check and voice publishers | 24 | 20 fixed (19 `[channels]` entries and `WELCOME_CHANNEL_ID`, all through `configured_channel`). Exempt: `welcome_publish.rs:328` and `publish_check.rs:89` only print the name, `welcome_team.rs:151` prints a heading, `welcome_team.rs:196` finds roles through a maintained alias list and reports a missing role |
| 2. A text says Ranked needs a verified rank | `verifi` in added lines of `rust`, `assets`, `docs` | 12 | 2 fixed in `voice_ux_publish.rs`. Exempt: 2 texts that say no verification is needed, 8 texts behind `rank_gate_enabled` or documented as "when the gate is on". Outside the branch: `faq_publish.rs:57`, planned for package 3 |
| 3. A rank is offered or promised that no lane can take | `Mindest-Rang`, `Rang-Bereich`, `Plätze und Rang`, `min_rank`, every reader of `RANK_GATE_ENABLED` | 15 | 7 fixed (guide, intro DM, preset text, preset buttons, `tv_prefs_rank*`, apply preferences, pick preset). Exempt: "Mein Rang" names the lane and has no gate effect, 4 LFG post texts set the rank in the search post, `tv_minrank` and `tv_subrank` belong to a menu that no panel shows, create and claim only log |
| 4. A reply names a state that is not there | `übernommen`, `gesetzt`, `gespeichert`, `gelöscht`, `konnte`, `_FAILED` in added lines | 22 | 3 fixed (preset region, ban without kick, deleted default preset). Exempt: 19 replies whose step really failed as a whole or that already name the part that worked |

Not changed: the gap between posting and storing the message ID (gate LOW 8) and the note about the old embed (LOW 9).

## Checks on 0d3e73f9b

- `test-db-run deadlock_test -- cargo-slot test --no-fail-fast -p dl-voice -p dl-bot`: exit 0, 1120 passed, 0 failed.
- The first workspace clippy run (state before the fixes) ended with exit 101 in the build script of `libopus_sys`: `gmake: invalid --jobserver-auth string 'fifo:...'`. That is the make version on the build host, not this code.

## Compass without the owner's Twitch button, gate round 1 (2026-12-28)

| Class | Pattern | Members | State |
|---|---|---|---|
| A test pins a total derived from the shipped compass | `component_count`, `assert_eq!(... len()/count())` in `welcome_publish.rs`; readers of `welcome_texts.toml` in `rust/` | 1 (`shipped_assets_build_one_v2_message_with_every_target`) | fixed, 21 to 20 |
| Remaining mentions of the removed field | `twitch_earlysalty`, `Twitch: EarlySalty` in `rust`, `assets`, `docs` | 0 | nothing left |

`payload.components.len()` and `attachments.len()` stay 1: one container, one banner.
