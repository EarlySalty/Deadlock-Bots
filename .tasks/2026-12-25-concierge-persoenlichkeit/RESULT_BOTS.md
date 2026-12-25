# Package B (bot side of the concierge voice)

Branch `earlysalty/concierge-voice`, code commit `5a809d6ff` plus a follow-up fix (`fix(concierge): forward voice state from the brain answerer`). Local only, not pushed.

## Done

- `voice` is set on the concierge and FAQ conversation tasks when the switch is on for the channel. Build publish tasks stay `voice: false`, tickets carry no flag.
- Config, `[runtime.ai]`: `brain_voice` (global), `brain_voice_channels` (voiced even if global is off), `brain_serious_channels` (serious even if global is on). Missing value means serious. An id in both lists is rejected. Settings catalog rows added. Takes effect after restart.
- Voiced fixed texts (exact wording from the briefing) are chosen in one place, `BrainNotice::text` in `dl-brain/src/voice.rs`. Used by FAQ, concierge (including daily limit) and `modglue.rs`. Ticket, opt-out and publication texts are unchanged.

## Not verified

- Nothing was compiled: no build, no clippy, no tests. Only `cargo fmt` and `git diff --check`.
- The branch does not compile against the current pin `2616b4549` (no `voice` field there). The pin was left unchanged, as briefed.
- No new tests were added.

## Second turn

1. Raise `brain-client`/`brain-contracts` in `rust/crates/dl-brain/Cargo.toml` and the lock file to the pushed package A commit. Local package A HEAD when this was written: `ae8be7722`.
2. Add `uncited: None` to the `PublicAnswerResponse` literals in `rust/crates/dl-brain/src/brain_api.rs` (lines 1895, 2025, 2074, 2101, 2129).
3. Run clippy and the tests of `dl-brain`, `dl-core`, `dl-community`, `dl-bot`.

The other contract changes between the old pin and package A (internal client removed) touch nothing the bot uses (grep, not compiled).

## Uncited answers and crisis text (scope 4 and 5)

- The bot shows no source line of its own and has no citation check.
- Conversation path (concierge, FAQ): the contract accepts `Answered` without citations on both the old pin and package A.
- Ticket and `!brain` and `/brain` path (`PublicAnswerResponse`): the old client rejects empty citations. Only the pin raise fixes this.
- Crisis length is at most 563 characters (400 model text, 2 newlines, 161 help lines). Limits on the way: passive help 650, ticket and `!brain` 1800, FAQ 1900, embed 4000. No number filter found.

### Open: passive help can drop a crisis reply

Passive help can return crisis, and `BotReply::Answered` carries no marker for it. `passive_help.rs::has_forbidden_pause` drops the whole reply, help lines included, if the model sentence contains ` - `, ` -- ` or a long dash. The bot cannot exempt it without matching on the text. Suggested fix on the Brain side: reject such pauses in the crisis model text (then only the help lines are sent), or add a marker to the reply.

## Own choices (not decided by the user)

- Key names and the two-list shape of the per-channel override.
- Override matches the exact channel id. Threads and DM channels have their own ids, so DMs and per-user private FAQ and concierge channels follow only the global value.
- The direct `!brain` and `/brain` path gets voiced fixed texts where the channel is voiced, although `/v1/answer` carries no voice flag, so its answers are not voiced.
- Publication daily limit keeps the old text, English texts are untouched.

## Side finding

`cargo fmt --all` on `origin/main` also reformats files outside this package (dl-moderation, dl-voice, dl-activity, dl-verbinder and others, plus three places in `concierge.rs`). Those changes were reverted, so `cargo fmt --all -- --check` stays red for that reason. The repo has no rustfmt config and no toolchain pin; local rustfmt 1.11.0 considers `origin/main` itself unformatted. Which rustfmt version formatted `main` was not checked.

## Deploy note

Brain first, then bots: the task schema rejects unknown fields. No deploy before 2027-01-04.
