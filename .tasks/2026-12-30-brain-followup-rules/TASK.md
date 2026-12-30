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

- Question (answered without the classifier only if the newest human or own-bot message before it is the latest Brain reply of this conversation, nothing addresses the room and the text is not quoted):
  - ending in `?` (trailing thanks, laughter and emoji ignored): question word, question-position verb first, request start, imperative, or `und`/`and` plus preposition.
  - without `?`, strict: `welche/r/s/n/m` with at least two more words; `wie counter/baue` followed by `ich` or `man`; question word directly followed by `ist/sind/wird/werden/gibt/kann/sollte/lohnt/is/are/does/should/can` (not `which`, not when the message speaks about oneself); or an imperative to the bot (`sag mir`, `erklär mir`, `erzähl mir`, `zeig mir`, `nenn mir`, `kannst du mir`, `tell me`, `show me`, `can you tell me`) without a negation.
- Not for Brain by rule: no `?` anywhere and every word is thanks, laughter or a pure exclamation (emoji and punctuation aside; thumbs, check and cross emoji count as a possible answer). Reply to or mention of another member and the acknowledgment list are unchanged from main.
- Everything else goes to the classifier, including yes/no answers.
- Public channel, reply permission and requester opt-out run before every rule.
- A follow-up Brain does not answer releases the bare-mention suppression, whatever the reason: rule, classifier no, outage, timeout, history failure, no classifier, or a silent end of the answer path. An outage stays `Unavailable` and is not logged as a "no".

## Limits

- Real history was not replayed: `activity.message_archive` stores content encrypted. The examples come from the exchange in PR #481 and the symptom.
- An adjacent question meant for a friend without any room word is answered by the rules.
- Without `?`, short follow-ups such as "Und ab Minute 10" depend on the classifier and stay silent while the provider is down.
- Also classifier-only without `?`: most questions about oneself ("Was soll ich bauen") and question words with no listed verb right after them.
- Still answered by rule without `?` although they can be rhetorical or meant for a friend: "wie kann man nur so schlecht sein", "was ist das denn für ein Müll", "Sag mir Bescheid", "zeig mir mal".

## Proof

- After gate round 1: `test-db-run dlcentral_test_followup -- cargo-slot test -p dl-bot -- --test-threads=4`: 681 passed, 0 failed, 11 ignored. `cargo-slot test -p dl-bot brain`: 44 passed. `cargo-slot clippy -p dl-bot --all-targets -- -D warnings`, `cargo fmt --check --package dl-bot`, `git diff --check`: clean.
- Symptom case, `activity.message_archive` metadata only: no other member wrote between the Brain answer (21:32:22 CET) and the follow-up (21:33:25 CET).
- An unavailable verdict is kept per message id, so the classifier still runs once per message. It is never stored as "no". Like every unanswered follow-up it releases the bare-mention suppression.

## Layer four: other consumers of `TextGenerator` returning `None`

Not changed here. Needs an entry in `orchestrierung/OFFENE-URSACHEN.md` (integrator).

- Silent: `rust/bin/dl-bot/src/dev_access/adapters.rs:675` (`.await?`, outage looks like "no intent"), `rust/crates/dl-ai/src/lib.rs:1371` with `rust/crates/dl-bridges/src/matcher.rs:200` (outage looks like "no score").
- Distinct or logged: `turnierglue.rs:558`, `turnierglue.rs:626`, `dl-knowledge/src/main.rs:983`, `content_verifier.rs:96`, `content_analyzer.rs:172`.
- The outage fixed here is visible only as the warn line `brain_followup_classifier_unavailable`. Nothing alerts on it.

## Outward effect

No new send site. The existing Brain reply gets a new trigger.

| Send site | Trigger | Recipient | Block |
|---|---|---|---|
| `BrainHandler::answer_discord_event` (generated answer) | untagged follow-up accepted by rule or classifier | the asking member, public channel | public channel, reply permission, requester opt-out, `brain_command_enabled` |

The trigger itself is the user's request to answer without @. The word lists have not been shown to the user.

Classifier decisions are logged with ids and verdict only, never with message text.

WIRKUNGSPRUEFUNG[WP-1]: 1 Befunde | Zwillingssuche: grep-belegt | Fremddienst-Pfade: 2/2 geprüft | Außenwirkung: 1 Sendestellen, 1 im Inventar, 1 fail-closed, 0/0 Jobs mit Launch-Anker

Finding 1 (F6, fixed): a classifier "yes" was not logged.
