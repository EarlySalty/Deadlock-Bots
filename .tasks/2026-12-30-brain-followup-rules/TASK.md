# Clear Brain follow-ups no longer depend on the AI provider

## Goal and boundaries

The bot decides clear untagged follow-ups by fixed rules. The AI classifier only decides unclear ones. A provider outage never silences a clear question.

Out of scope: provider, model or cost changes, Brain prompts, emojis, Deadlock-Brain, the `!brain` and `/brain` paths (they record no conversation).

## Acceptance criterion

With a failing or missing classifier, the exchange of 2026-12-30 (Brain answer, then an untagged question of the same member with nobody in between) is answered; an unclear follow-up stays silent and is logged as unavailable, not as declined. The tests of 45ce5c80 and 365aab4f pass with unchanged classifier queues.

## Four cause layers

1. Mechanism: `evaluate_followup_for_brain` sent every untagged follow-up to the classifier. 2026-12-30: 15 of 15 `brain_followup_addressee` calls failed with HTTP 412 (bot journal), including the symptom message at 21:33:26 CET.
2. Why possible: `TextGenerator` returns `Option` and `is_addressed_to_brain` returned `bool`, so outage and "no" were the same value, cached as a decision. The test of 45ce5c80 expected silence on `None`.
3. Why nobody noticed: the call site logged nothing on a provider failure, and `dl-ai-provider-check` only reads rows of service `dl-ai-gateway` (`provider_check.rs`), not of `dl-bot`. Fixed here: distinct `brain_followup_classifier_unavailable` warning. Open: the check coverage and the 412 class, `OFFENE-URSACHEN.md` entry of 2026-11-28.
4. Twins: other `TextGenerator` consumers treat `None` as a silent fallback; same entry and account. Not changed here.

## Rules

- For Brain: the newest human or own-bot message before it is the latest Brain reply of this conversation, the text starts like a question or request, and nothing addresses the room (`jemand`, `ihr`, `bock`, `voice`, `kommst` ...).
- Not for Brain: reply to or mention of another member (unchanged), acknowledgment, thanks, laughter, pure reaction.
- Everything else goes to the classifier.
- Public channel, reply permission and requester opt-out run before every rule.

## Limits

- Real history was not replayed: `activity.message_archive` stores content encrypted. The examples come from the exchange in PR #481 and the symptom.
- An adjacent question meant for a friend without any room word is answered by the rules.

## Proof

- `test-db-run dlcentral_test_followup -- cargo-slot test -p dl-bot -- --test-threads=4`: 680 passed, 0 failed, 11 ignored. Default parallelism ran out of Postgres lock memory (25 unrelated failures).
- `cargo-slot clippy -p dl-bot --all-targets -- -D warnings`: clean. `cargo fmt --check --package dl-bot`, `git diff --check`: clean.
- Symptom case, `activity.message_archive` metadata only: no other member wrote between the Brain answer (21:32:22 CET) and the follow-up (21:33:25 CET).
- An unavailable verdict is kept per message id, so the classifier still runs once per message. It is never stored as "no" and does not reset the bare-mention state.
