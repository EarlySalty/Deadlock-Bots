# Clear Brain follow-ups no longer depend on the AI provider

## Goal and boundaries

The bot answers clear untagged follow-ups after its own Brain answer. A question ending in `?` is decided by a fixed rule. Everything else is decided by the AI classifier. Only while the classifier is unavailable, a strict fallback rule answers messages that open like a main-clause question about the game.

Out of scope: provider, model or cost changes, Brain prompts, emojis, Deadlock-Brain, the `!brain` and `/brain` paths (they record no conversation).

## Acceptance criterion

With a failing or missing classifier, the exchange of 2026-12-30 (Brain answer, then an untagged question of the same member with nobody in between) is answered; an unclear follow-up stays silent and is logged as unavailable, not as declined. The tests of 45ce5c80 and 365aab4f pass with unchanged classifier queues.

## Four cause layers

1. Mechanism: `evaluate_followup_for_brain` sent every untagged follow-up to the classifier. 2026-12-30: 15 of 15 `brain_followup_addressee` calls failed with HTTP 412 (bot journal), including the symptom message at 21:33:26 CET.
2. Why possible: `TextGenerator` returns `Option` and `is_addressed_to_brain` returned `bool`, so outage and "no" were the same value, cached as a decision. The test of 45ce5c80 expected silence on `None`.
3. Why nobody noticed: the call site logged nothing on a provider failure, and `dl-ai-provider-check` only reads rows of service `dl-ai-gateway` (`provider_check.rs`), not of `dl-bot`. Fixed here: distinct `brain_followup_classifier_unavailable` warning. Open: the check coverage and the 412 class, `OFFENE-URSACHEN.md` entry of 2026-11-28.
4. Twins: other `TextGenerator` consumers treat `None` as a silent fallback; same entry and account. Not changed here.

## Rules

Checked in this order:

1. Public channel, reply permission and requester opt-out. Failing one is a no.
2. Not for Brain by rule: no `?` anywhere, no thumbs, check or cross emoji, and every word is thanks, laughter or a pure exclamation (custom and other emoji aside). The classifier is not asked.
3. The history is loaded. If that fails or times out, the verdict is unavailable and nothing else runs.
4. "Directly after Brain" means: the newest human or own-bot message before the follow-up is the latest Brain reply of this conversation. Both rule paths below need it.
5. Fast path without classifier, all of:
   - the message ends in `?` (trailing thanks, laughter and emoji ignored),
   - directly after Brain,
   - not quoted (starts with `>`, `*` or a backtick) and no room word (`ROOM_WORDS`),
   - shape, after leading fillers, thanks and laughter: `und`/`and` plus preposition, or at least two words starting with a question word, a listed verb, a request start or an imperative.
6. Everything else goes to the classifier, including every message without `?` and yes/no answers. A classifier "no" is a no.
7. Fallback, only when the classifier is unavailable (provider returns nothing, timeout, invalid JSON, not configured), all of:
   - directly after Brain,
   - the first word is an interrogative (`QUESTION_WORDS` without the welche forms, plus `wer` and `who`) directly followed by a verb from `QUESTION_VERBS`, or it is a welche form or `which` followed by a game topic and then such a verb,
   - at least four words,
   - a game topic (`GAME_TOPICS`) somewhere,
   - no word for the other person, the group or a buddy (`WORDS_AT_A_MEMBER`),
   - no final `!`, no laughter at the end, no laughing or crying emoji,
   - not quoted and no room word.

   There is no `und`/`and` form, no filler skipping and no imperative in the fallback.

A follow-up Brain does not answer releases the bare-mention suppression, whatever the reason: rule, classifier no, outage, timeout, history failure, no classifier, or a silent end of the answer path. An outage stays `Unavailable` and is not logged as a "no".

## Limits

Accepted outage trade-off (set by the gate manager's rebuild instruction, not yet seen by the user): a question without `?` waits for the classifier and stays silent during an outage unless it meets the fallback.

- Silent during an outage, among others: "Und ab Minute 10", "Und was ist mit dem Build", "Was ist mit Mirage" (no game topic, the repo has no hero name list), "Wie kontere ich Haze", "Welche Items passen dazu" (verb not listed), "sag mir die besten Items", "Was soll ich bauen", "Was ist die Meta digga", and compounds such as "Itembuild".
- Answered during an outage although they are remarks or may be meant for a friend, only directly after Brain answered the same member: "Was ist der Held stark", "Was ist mit dem Build", "Wie ist mir egal, der Held ist broken", "wie kann man nur solche Items bauen", "Was gibt es Schlimmeres als die Meta".
- An adjacent question ending in `?`, meant for a friend and without any room word, is answered by the fast path.
- Real history was not replayed: `activity.message_archive` stores content encrypted. The examples come from the exchange in PR #481 and the symptom. The symptom message has no `?`.

Open product decision: while the AI provider is suspended, how many questions without `?` may stay silent against how many remarks may get a public Brain answer. The fallback's word lists have not been shown to the user.

## Twin sweep, gate manager rebuild round

Class: a fixed rule returns `ForBrain` or a final no from wording that a remark shares with a question, so the classifier is skipped.

Pattern: `git diff origin/main...HEAD -- rust/bin/dl-bot/src | grep -nE '^\+.*(Rule::(Question|NotForBrain)|Verdict::(ForBrain|NotForBrain)|fn (asks_|opens_a_question|is_chatter|rule_for))'`, then every branch of each hit (test lines excluded).

| Path | Result | State |
|---|---|---|
| old fast path without `?` (`welche`, how-to, question word plus verb, request to the bot) | removed | fixed: these go to the classifier |
| `?` fast path | ForBrain | exempt: the `?` is the structural signal; shape check unchanged |
| fallback, two question shapes | ForBrain | only when the classifier is unavailable; accepted outage trade-off |
| `is_chatter` and its consumer | NotForBrain | exempt: no `?`, no answer emoji and every word is thanks, laughter or a pure exclamation |
| not public, no reply permission, requester opt-out | NotForBrain | exempt: access gates, not wording |
| classifier `for_brain` true or false | ForBrain, NotForBrain | exempt: the classifier decided |
| `owner == Some(Mention)` in `handle_direct_message_event` | ForBrain | exempt: explicit mention, not a rule |
| cached verdict replay in `followup_verdict` | any | exempt: replays the decision of the same message |

## Proof

- After the rebuild: `test-db-run dlcentral_test_followup -- cargo-slot test -p dl-bot -- --test-threads=4`: 683 passed, 0 failed, 11 ignored. `cargo-slot clippy -p dl-bot --all-targets -- -D warnings`, `cargo fmt --check --package dl-bot`, `git diff --check`: clean.
- The symptom sentence with a failing classifier: classifier called, unavailable, answered by the fallback. With a classifier "no": silent (`followups_without_a_question_mark_go_to_the_classifier_first`).
- The five statements of the gate finding and "Welche Items gut sind hängt vom Gegner ab" reach the classifier and are silent on "no" and on failure (same test).
- Symptom case, `activity.message_archive` metadata only: no other member wrote between the Brain answer (21:32:22 CET) and the follow-up (21:33:25 CET).
- An unavailable or fallback verdict is kept per message id, so the classifier runs once per message. An outage is never stored as "no".

## Layer four: other consumers of `TextGenerator` returning `None`

Not changed here. Needs an entry in `orchestrierung/OFFENE-URSACHEN.md` (integrator).

- Silent: `rust/bin/dl-bot/src/dev_access/adapters.rs:675` (`.await?`, outage looks like "no intent"), `rust/crates/dl-ai/src/lib.rs:1371` with `rust/crates/dl-bridges/src/matcher.rs:200` (outage looks like "no score").
- Distinct or logged: `turnierglue.rs:558`, `turnierglue.rs:626`, `dl-knowledge/src/main.rs:983`, `content_verifier.rs:96`, `content_analyzer.rs:172`.
- The outage fixed here is visible only as the warn line `brain_followup_classifier_unavailable`. Nothing alerts on it.

## Outward effect

No new send site. The existing Brain reply gets a new trigger.

| Send site | Trigger | Recipient | Block |
|---|---|---|---|
| `BrainHandler::answer_discord_event` (generated answer) | untagged follow-up accepted by fast path, classifier or outage fallback | the asking member, public channel | public channel, reply permission, requester opt-out, `brain_command_enabled` |

The trigger itself is the user's request to answer without @.

Classifier decisions are logged with ids and verdict only, never with message text.

WIRKUNGSPRUEFUNG[WP-1]: 1 Befunde | Zwillingssuche: grep-belegt | Fremddienst-Pfade: 2/2 geprüft | Außenwirkung: 1 Sendestellen, 1 im Inventar, 1 fail-closed, 0/0 Jobs mit Launch-Anker

Finding 1 (F6, fixed): a classifier "yes" was not logged.
