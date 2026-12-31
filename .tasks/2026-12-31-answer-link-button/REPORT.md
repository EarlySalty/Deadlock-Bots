# OLD4E Bots part: link button under a Brain answer

## Result

A Brain answer with `actions` shows "Steam verknüpfen" / "Twitch verknüpfen" under the answer on every Discord path that posts a Brain answer: Concierge replies, public replies, slash command, direct reply, FAQ, passive help and voice change hint. The buttons open the existing linking handlers for the person who clicks. A kind the asker already linked is not offered. Missing, empty or unknown actions leave the answer unchanged.

- The `brain-client` and `brain-contracts` pin stays at `aa797a5`: the Brain sends the actions as plain names (`"steam_link"`), which this revision already reads.
- `/v1/answer` results keep their actions (`BrainOutcome::Linked`).
- The Twitch button uses `twitch_link_panel:open`, so the link is ephemeral for the clicker also in public channels.

## Proof

On the build machine, before the pin went back to `aa797a5` (rerun by the integrator):

- `cargo-slot clippy --workspace --all-targets -- -D warnings`: exit 0.
- `test-db-run dlcentral_test_answerlink -- cargo-slot test -p dl-brain -p dl-community -p dl-bot --no-fail-fast`: exit 0; 703, 62 and 400 passed, 0 failed, 11 ignored.
- New tests cover the button row, the wire form, actions surviving only on a shown answer, and linked accounts getting no button.
- `rustfmt --check` on changed files and `gitleaks` on the staged diff: clean.

Not done: no gate, merge or deploy (brief), no live check in Discord.

The live Brain is `1e541fee` (`/opt/deadlock-brain/current`, Deadlock-Brain `main`), so the newer client matches the server that runs today.

## Open points

1. No deploy order: bot and Brain can go live independently.
2. The branch is behind `origin/main`; rebase or merge before the gate. `rust/Cargo.lock` changed on both sides.

## Own choices, not ordered

- The pin bump pulls every Brain `main` change in `brain-client` and `brain-contracts` since `aa797a5`, not only the actions commit (for example the request deadline header). Covered by workspace clippy and the tests of the three crates only.
- Buttons also appear under public Concierge answers, where they were suppressed before.
- "Already linked" refers to the asker, so in a public channel nobody sees that button then.
- If the link status cannot be read, the button is shown and the existing handler answers.
- No button on ticket auto help (shadow only, internal channel) and on Brain delivered invite messages.
- Labels are the existing ones. The bot adds no URL.

## User words

The only user statement about this button is the one quoted in the brief (2026-12-10), which is covered. The other forwarded messages concern the Brain rebuild and are outside this part. Not forwarded to me: the message of 2026-12-26 15:07 UTC (withheld, credential word or secret) and one attached image or file.
