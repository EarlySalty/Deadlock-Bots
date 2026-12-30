# Report: follow-up check through the gateway, one Brain block

Branch `earlysalty/brain-followup-gateway`. Not merged, not deployed, nothing posted.

## What changed
- `brain_followup_addressee` runs through `dl-ai-gateway`; the Fireworks path for it is gone, no switch left.
- `config/dl-ai-gateway.toml` has one `[software.brain]` block with one ordered provider list: claude_plan, anthropic_api, antigravity_plan.
- All online Brain labels share that list. Forum extract and synthesis sit in the same block as background jobs with their old models, deadlines and concurrency pool; a paid provider is never used for them.
- `brain_core_v2_shadow` dropped: removed in Deadlock-Brain commit d585c7064, not in the live `brain-serve.json`, last record 2026-12-13.
- New header `x-dl-ai-provider-timeout-ms` sets one time limit per provider (queue wait, all tries and backoffs), so a slow or hanging first provider leaves time for the next. A retry only starts if it can begin before that limit.
- Privacy text in `assets/regelwerk_texts.toml` and its compile default corrected. Publishing stays manual and was not done.

## How to change the provider order
Edit the `[[software.brain.providers]]` rows in `config/dl-ai-gateway.toml` (block at line 54, rows at 61, 69, 75).
There is no live reload: the gateway loads the file once at start (`rust/bin/dl-ai-gateway/src/main.rs:44`). The Discord release installer copies the file to
`~/.config/deadlock-bots/dl-ai-gateway.toml` and restarts the gateway. A hand edit of the live file takes effect after
`systemctl --user restart dl-ai-gateway`, but the next Discord release overwrites it.
Removing the claude_plan row also stops the forum jobs: they are logged, not sent to a paid API.

## Measured latency (synthetic German text, live gateway)
| Provider | Model | Time |
|---|---|---|
| claude_plan, single | claude-haiku-5-5 | 2.46 to 3.45 s |
| claude_plan, 5 in parallel | claude-haiku-5-5 | up to 6.19 s |
| anthropic_api | claude-haiku-5-5 | 0.43 to 1.04 s |
| antigravity_plan | gemini-helium-high | 38 s (one journal sample) |

The 34 test calls are recorded in `llm_usage` under `moderation_text` and `brain_bot_task`.

## Choices made by the worker (not the user's)
- Follow-up budget default 12000 ms (was 5000); per-provider cap 3/5 of it, 7200 ms.
- The new provider timeout header.
- A `[slots.brain_*]` entry next to the block is a config error.
- A background job without a free provider is not served.
- The `request_timeout_seconds` setting for this use case is read-only and unused.
- Wording of the privacy text.

Ordered by the orchestrator: forum jobs inside the Brain block, other use cases not moved, no Discord bot block.

## Where the brief is narrower than the user's words
- "alles über unser zentrales AI Gateway" and "erstmal kein fireworks": only the follow-up check moved. The use cases in the table below stay on Fireworks and outside the gateway.
- "ohne @ direkt antworten": this branch restores the provider call only. The decision rules are in the parallel branch `earlysalty/brain-followup-rules`.

## Limits
- Gemini cannot answer the check within the budget. In practice it is Claude plan, then Anthropic API; a message can still be sent to Google when both fail.
- The check now uses claude_plan places (3, shared with Brain answers).
- The bot's 12 s starts before the privacy check and the history read, the gateway's limits start when the request arrives. The second provider gets 4.8 s minus that earlier time.
- The 7.2 s limit also holds for the last usable provider.

## Deploy notes
- Use the release installer: binaries and config change together. An old gateway binary does not start with the new config (`deny_unknown_fields`).
- It restarts dl-bot before the gateway, so the check's label is unknown for those seconds.

## Use cases that still bypass the gateway (all Fireworks)
Live wiring from the dl-bot startup journal and the code. List only, nothing moved.

| Use case | Live caller | Last recorded call |
|---|---|---|
| turnier_vorschlag | yes | 2026-11-01 |
| streamer_matcher | yes | none |
| coaching_anfrage | yes | none |
| brain_antwort (dev access intent) | yes | none |
| verbinder_match / verbinder_kritik | yes (`dl-verbinder.timer`) | none |
| scrim_lagebild | off (`DL_SCRIM_LAGEBILD_ENABLED`); dashboard path `crates/dl-dashboard/src/web.rs:108` exists | 2026-11-04 |
| lfg_freitext | off (`DL_LFG_FREITEXT_ENABLED`) | none |
| voice_hint | no | 2026-10-30 |
| bot_pate | no (tests only) | 2026-10-17 |
| faq, ai_onboarding | no | none |

## Proof
Checks on `dl-ai`, `dl-core`, `dl-ai-gateway`, `dl-bot`, after merging `origin/main`:
- `cargo fmt --all -- --check`: pass.
- `cargo-slot clippy --workspace --all-targets -- -D warnings`: pass.
- `test-db-run ... cargo-slot test --no-fail-fast -- --test-threads=4`: dl-ai 246, dl-ai-gateway 17, dl-bot 681, dl-core 70 passed, 0 failed.
- With full test parallelism 77 dl-bot tests fail with Postgres "out of shared memory" (already listed in `OFFENE-URSACHEN.md`, 2026-12-30).

Fault evidence: 15 journal warnings with HTTP 412, 15 recorded calls, last 2026-12-30T20:37Z.

## Open
- Cause layer 3: nothing alarms when one use case fails on every call.
- Cause layer 4: the use cases above are still on Fireworks.
- Both need an entry in `claude-config/orchestrierung/OFFENE-URSACHEN.md`. Not written from this worker branch; line for the integrator:

```
| 2026-12-30 | Deadlock-Bots (`dl-ai` `default_provider_for`, bot AI use cases) | Mechanism (seen live): `brain_followup_addressee` called the suspended Fireworks account and got HTTP 412 on every call. Possible: the provider per use case is fixed in code; unnoticed: nothing alarms when one use case fails on every call (not fixed); twins: the use cases still on Fireworks (not fixed). Next: move them to a Discord bot block in the gateway and alarm per use case | 15 recorded calls with 412, last 2026-12-30T20:37Z | `.tasks/2026-12-30-brain-followup-gateway/REPORT.md` in Deadlock-Bots |
```
- Seen in passing: `dl_bridges::matcher` logged "gespeicherter Stand nicht lesbar ... Is a directory" four times on 2026-12-28/29.
