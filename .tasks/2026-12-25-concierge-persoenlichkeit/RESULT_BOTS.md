# Package B (bot side of the concierge voice)

Branch `earlysalty/concierge-voice`, compiled, tested and pushed. Code commits `5a809d6ff`, `6e49ec921`; contract pin `22e968d58` (own commit); test literals `859314f10`. Not merged, not deployed.

## Done

- `voice` is set on the concierge and FAQ conversation tasks when the switch is on for the channel. Build publish tasks stay `voice: false`, tickets carry no flag.
- Config, `[runtime.ai]`: `brain_voice` (global), `brain_voice_channels` (voiced even if global is off), `brain_serious_channels` (serious even if global is on). Missing value means serious. An id in both lists is rejected. Settings catalog rows added. Takes effect after restart.
- Voiced fixed texts (exact wording from the briefing) are chosen in one place, `BrainNotice::text` in `dl-brain/src/voice.rs`. Used by FAQ, concierge (including daily limit) and `modglue.rs`. Ticket, opt-out and publication texts are unchanged.

## Contract pin

`brain-contracts` and `brain-client` are pinned to `0671dd8e0838d41fbc0143674b31a85779c0cd80`, the merged state on Deadlock-Brain `main`. The only breakage against the old pin was the missing `uncited` field in five test literals in `dl-brain/src/brain_api.rs`.

The help-line reply for people in distress is now an ordinary cited answer (label `TelefonSeelsorge`), German or English by question language; `uncited` only ever says `banter`. The deployed bot can read it too.

## Checks (remote through `cargo-slot`, baseline `origin/main` `e59fe95b3`)

Tests: `test-db-run dlcentral_test_concierge -- cargo-slot test -p dl-brain -p dl-core -p dl-community -p dl-bot --features dl-community/testing --no-fail-fast -- --include-ignored`

| Suite | Passed | Failed |
|---|---|---|
| dl-bot | 623 | 0 |
| dl-brain | 43 | 0 |
| dl-community | 760 | 0 |
| dl-core lib | 64 | 2 |
| dl-core integration | 20 | 0 |

Rerun on pin `0671dd8e0` (2026-12-26, same command): 17 suites, 1513 passed, 2 failed, 0 ignored; the two failures are the ones named below.

TESTNACHWEIS[TW-1]: 1510 passed, 0 ignored | Baseline: 2 rot

Both failures also occur on `origin/main` (dl-core lib there: 64 passed, 2 failed, same tests):

- `runtime_config::discord_brain_secret_tests::privater_discord_snapshot_im_kindprozess`
- `token_snapshot::tests::child_fifo_contract`

The panic message is the same on both sides for both tests: the private test fixture reports `Private Infisical-Momentaufnahme konnte nicht geladen werden.` Why the fixture fails on the build host was not investigated.

Lock file: only `brain-client` and `brain-contracts` moved. The new `brain-client` no longer depends on `uplink-infisical-transport 0.1.1`, so that entry is gone. `origin/main` `e59fe95b3` is merged in.

Clippy, same four packages with `--all-targets --no-deps`: with `-D warnings` it is red on `double_must_use`, `unwrap_used` and `result_large_err`. With these three lints as warnings, branch and `origin/main` both exit 0 with 70 warning locations each, identical by file and message. The branch adds none.

Other: `git diff --check` clean, `gitleaks git --redact` over `origin/main..HEAD` without findings, `rustfmt --check` per touched file adds no hunk (`concierge.rs` has 3 on both sides).

No new tests were added. No live check: nothing is deployed.

## Uncited answers and crisis text (scope 4 and 5)

- The bot shows no source line of its own and has no citation check.
- Conversation path (concierge, FAQ): the contract accepts `Answered` without citations on both the old and the new pin.
- Ticket and `!brain` and `/brain` path (`PublicAnswerResponse`): the old client rejected empty citations. Fixed by the new pin.
- Crisis length is at most 563 characters (400 model text, 2 newlines, 161 help lines). Limits on the way: passive help 650, ticket and `!brain` 1800, FAQ 1900, embed 4000. No number filter found.

### Resolved: passive help could drop a crisis reply

Fixed on the Brain side in `4d69cf831`: if the crisis model text is empty or contains ` - `, ` -- `, ` (en dash) ` or `(em dash)` (the same four patterns as `passive_help.rs::has_forbidden_pause`), only the help lines are sent. Effective once Brain is deployed.

## Own choices (not decided by the user)

- Key names and the two-list shape of the per-channel override.
- Override matches the exact channel id. Threads and DM channels have their own ids, so DMs and per-user private FAQ and concierge channels follow only the global value.
- The direct `!brain` and `/brain` path gets voiced fixed texts where the channel is voiced, although `/v1/answer` carries no voice flag, so its answers are not voiced.
- Publication daily limit keeps the old text, English texts are untouched.

## Side finding

`cargo fmt --all` on `origin/main` also reformats files outside this package (dl-moderation, dl-voice, dl-activity, dl-verbinder and others, plus three places in `concierge.rs`). Those changes were reverted, so `cargo fmt --all -- --check` stays red for that reason. The repo has no rustfmt config and no toolchain pin; local rustfmt 1.11.0 considers `origin/main` itself unformatted. Which rustfmt version formatted `main` was not checked.

## Deploy note

Brain first, then bots: the task schema rejects unknown fields. No deploy before 2027-01-04.
