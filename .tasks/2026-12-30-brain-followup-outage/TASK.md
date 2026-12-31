# A follow-up classifier outage is not a "no"

Split branch ordered by the merge gate's Gate-Manager, cut from `earlysalty/brain-followup-rules` (head `b1329758`, kept as reference).

## Goal and boundaries

The follow-up check tells an unavailable classifier apart from a "no", logs it, and leaves the member free to mention Brain again.

This branch does **not** answer the exchange of 2026-12-30 during an outage. Without a classifier "yes" Brain stays silent. The rule that would answer clear follow-ups during an outage is a separate open task (reference `b1329758`) and needs a product decision.

Out of scope: wording rules, question-mark rules, outage fallbacks, prompts, provider, model, config or cost changes, emoji and name code.

## Acceptance criterion

An unavailable classifier (no response, timeout, invalid JSON, not configured, history failure) is distinct from "no", is not stored as a decision, is logged, and releases the bare-mention suppression. Decision behaviour with a working classifier is unchanged from main.

"Not stored as a decision": the per-message cache keeps `Unavailable` as its own value and never as "no". It has to keep it, because one message is evaluated twice (routing check and handler) and must be asked once.

History failures log their own existing warn lines (`brain_followup_history_fetch_*`, "Frist für Folgeverlauf abgelaufen"), not `brain_followup_classifier_unavailable`.

## Four cause layers

1. Mechanism: `is_addressed_to_brain` returned `bool`. On current main the check runs through `dl-ai-gateway` (`.tasks/2026-12-30-brain-followup-gateway/`), and a failed call still came back as `false`, cached like a "no". Seen 2026-12-30 with 15 calls failing with HTTP 412, on the provider path that has since been replaced.
2. Why possible: `TextGenerator` returns `Option`, and the check mapped `None`, timeout and bad JSON to the same value as a "no".
3. Why nobody noticed: a `None` response logged nothing at the call site, and nothing alarms when one use case fails on every call. The log line is fixed here; the alarm is open.
4. Twins: other `TextGenerator` consumers treat `None` as a silent fallback, listed below. Not changed here.

## Edge values of `Verdict::Unavailable`

| Reader | Receives | Result |
|---|---|---|
| routing check (`will_answer`) | not `ForBrain` | message not claimed, as for "no" |
| follow-up handler | not `ForBrain` | silent, suppression released |
| decision cache | `Unavailable` | kept per message id, classifier asked once |
| log | `Unavailable` | warn line with reason, no "decided" line |

Renamed log lines: `brain_followup_classifier_timeout` and `brain_followup_classifier_invalid_json` are now `brain_followup_classifier_unavailable` with `reason`. No reader of the old names in this repository or in `claude-config`.

## Layer four: silent `TextGenerator` consumers

- Silent: `rust/bin/dl-bot/src/dev_access/adapters.rs:675` (`.await?`, outage looks like "no intent"), `rust/crates/dl-ai/src/lib.rs:1371` with `rust/crates/dl-bridges/src/matcher.rs:201` (outage looks like "no score").
- Distinct or logged per the earlier sweep, not re-read here: `turnierglue.rs:558`, `turnierglue.rs:626`, `dl-knowledge/src/main.rs:983`, `content_verifier.rs:96`, `content_analyzer.rs:172`.

## For the integrator: line for `orchestrierung/OFFENE-URSACHEN.md`

| 2026-12-31 | Deadlock-Bots (`dl-bot` untagged follow-ups; `TextGenerator` consumers) | During a classifier outage every untagged follow-up stays unanswered (2026-12-30 exchange); whether clear follow-ups get a rule-based answer is an open product decision (reference `b1329758`). Silent consumers that treat an outage as a result: `dev_access/adapters.rs:675`, `dl-ai/src/lib.rs:1371` with `dl-bridges/src/matcher.rs`. Nothing alerts on `brain_followup_classifier_unavailable`; the missing per-use-case alarm is in the 2026-12-31 `default_provider_for` entry | 15 recorded calls with 412 on 2026-12-30 (gateway report); contract test `unavailable_followup_classifier_is_no_decision_and_releases_the_suppression` | `.tasks/2026-12-30-brain-followup-outage/TASK.md` in Deadlock-Bots |
