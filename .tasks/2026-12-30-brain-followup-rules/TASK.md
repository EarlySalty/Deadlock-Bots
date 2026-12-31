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
  - without `?`: shape and content, both required.
    - Shape: `welche/r/s/n/m` with at least two more words; `wie counter/baue` followed by `ich` or `man`; question word directly followed by `ist/sind/wird/werden/gibt/kann/sollte/lohnt/is/are/does/should/can` (not `which`, not when the message speaks about oneself); or an imperative to the bot (`sag mir`, `erklär mir`, `erzähl mir`, `zeig mir`, `nenn mir`, `kannst du mir`, `tell me`, `show me`, `can you tell me`) without a negation (`nicht`, `nichts`, `nix`, `kein`, `keine`, `keinen`, `not`, `nothing`, `tell me about it`).
    - Content: the message names a game topic (`GAME_TOPICS`: meta, item, build, held/hero, patch and patchnotes, event, counter and its verb forms, rang/rank, lane, ability/fähigkeit, whole words only) and carries no rhetorical particle (`denn`, `doch`, `nur`, `mal`, `halt`, `bloß`, `bloss`, `so`) and no word that points at a member (`dein`, `deine`, `deinen`, `deinem`, `deiner`, `dir`, `dich`, `euer`, `eure`, `your`).
- Not for Brain by rule: no `?` anywhere and every word is thanks, laughter or a pure exclamation (emoji and punctuation aside; thumbs, check and cross emoji count as a possible answer). Reply to or mention of another member and the acknowledgment list are unchanged from main.
- Everything else goes to the classifier, including yes/no answers.
- Public channel, reply permission and requester opt-out run before every rule.
- A follow-up Brain does not answer releases the bare-mention suppression, whatever the reason: rule, classifier no, outage, timeout, history failure, no classifier, or a silent end of the answer path. An outage stays `Unavailable` and is not logged as a "no".

## Limits

- Real history was not replayed: `activity.message_archive` stores content encrypted. The examples come from the exchange in PR #481 and the symptom.
- An adjacent question ending in `?`, meant for a friend and without any room word, is answered by the rules.
- Without `?`, everything that misses the shape or a content condition depends on the classifier and stays silent while the provider is down. That includes short follow-ups ("Und ab Minute 10"), questions that name only a hero ("was ist mit Mirage"; the repo has no hero name list), questions with a particle ("sag mir mal die besten Items") or a second-person word ("welche Items passen zu deinem Build"), compounds such as "Itembuild", most questions about oneself ("Was soll ich bauen") and question words with no listed verb right after them.
- Open, not fixed: the rules read words, not intent. A message without `?` that meets shape and content is answered even when it is a remark or meant for another member, for example "welche Items der wieder baut", "wie kann man solche Items bauen" or "kannst du mir das Item geben". Closing that completely means sending every message without `?` to the classifier, which would leave the symptom question silent during an outage.
- The topic, particle and second-person lists have not been shown to the user.

## Twin sweep, gate round 3

Class: a fixed rule decides `Question` or `NotForBrain` from wording that a remark shares with a question, so the classifier is skipped. Without `?`, `Question` needs shape, topic, no particle and no second-person word.

Pattern: `git diff origin/main...HEAD -- rust/bin/dl-bot/src | grep -nE '^\+.*(Rule::(Question|NotForBrain)|Verdict::(ForBrain|NotForBrain)|fn (asks_with|asks_without|is_chatter|rule_for))'`, then every branch of each hit (test lines excluded). Sixteen paths in twelve rows.

| Path | Result | State |
|---|---|---|
| no `?`: `welche` shape | Question | fixed: topic, no particle, no second-person word |
| no `?`: `wie counter/baue ich/man` shape | Question | fixed: same condition |
| no `?`: interrogative plus verb shape | Question | fixed: same condition |
| no `?`: imperative to the bot | Question | fixed: same condition, more negation words |
| `?`: question word, verb first, request start, imperative, `und`/`and` plus preposition (five members) | Question | exempt: the `?` is the second independent signal; the finding is limited to messages without it |
| `is_chatter` | NotForBrain | exempt: no `?`, no answer emoji and every word is thanks, laughter or a pure exclamation |
| `rule == NotForBrain` in `evaluate_followup_for_brain` | NotForBrain | exempt: only consumes `is_chatter` |
| `rule == Question` in `evaluate_followup_for_brain` | ForBrain | exempt: only consumes `rule_for`, and needs the Brain reply directly before it |
| not public, no reply permission, requester opt-out | NotForBrain | exempt: access gates, not wording |
| classifier `for_brain` true or false | ForBrain, NotForBrain | exempt: the classifier decided |
| `owner == Some(Mention)` in `handle_direct_message_event` | ForBrain | exempt: explicit mention, not a rule |
| cached verdict replay in `followup_verdict` | any | exempt: replays the decision of the same message |

## Proof

- After the round 3 fix: `test-db-run dlcentral_test_followup -- cargo-slot test -p dl-bot -- --test-threads=4`: 681 passed, 0 failed, 11 ignored. `cargo-slot test -p dl-bot brain`: 44 passed. `cargo-slot clippy -p dl-bot --all-targets -- -D warnings`, `cargo fmt --check --package dl-bot`, `git diff --check`: clean.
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

## Adversary pass after the round 2 fix

A read-only agent produced 12 statement lines without `?` that the rule accepted. Added on top: a `welche` message needs the game topic as second or third word and no subject pronoun third; requests with `wenn/when/bescheid/nachher/später/later` and questions with `mir/mein/meine/my`, `even` or `derart` go to the classifier. These conditions override the wider wording above.

Accepted limit: word lists cannot read intent. A complaint shaped like a question about a game topic ("Was ist das für ein Patch") is still answered, but only directly after the Brain answered the same member.

Open product decision: every narrowing sends more questions without `?` back to the AI provider, against the wish that the provider should not decide what the bot does.
