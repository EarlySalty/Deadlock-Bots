# Bots fix, gate round 1 (branch earlysalty/concierge-voice)

## Result

- `brain-client` / `brain-contracts` pinned to `de0b53eea7b6acd2c4c35226b42a879e792f740f`; only these two entries changed in `Cargo.lock`. `BotTaskRequest` literals got `discord_message: None`.
- Direct answers send `x-discord-voice: enabled` when the place allows the voice, and their notices use the same boolean (`DiscordQueryContext::voiced`, decided once by `BrainHandler::direct_voice` in `bin/dl-bot/src/modglue.rs`).
- Banter (`answered`, no citations, `uncited: "banter"`) reaches the channel on the direct path (test `direkte_antworten_und_hinweise_folgen_dem_kanal`).

`direct_voice` rules:

| Place | Voice |
|---|---|
| DM | global switch and lists for the DM channel id |
| Guild channel | lists and global switch for that channel |
| Ticket category (`TICKET_AUTO_HELP_CATEGORY_ID`) | never |
| Channel not in cache | never |
| Thread | category of the parent; voiced only if thread and parent are both voiced |
| Proactive reply, build publication | never |

The category lookup is one cache function (`cached_channel_place`); `FaqPort::channel_category` now uses it and returns the same values as before (threads: `None`, which never matched the ticket category either).

## Callers

| Path | Answer voiced | Notice voiced | In a ticket channel |
|---|---|---|---|
| Mention, reply, implicit follow-up (`answer_discord_event`) | `context.voiced` | same value | serious |
| Proactive (`answer_discord_event`, `BrainAsk::Proactive`) | no | no | serious |
| Build publication (`converse(PublishBuild)`) | no | no | serious |
| `!brain` public (`handle_brain_question`) | `context.voiced` | same value, also the refused path | serious |
| `/brain` (interaction handler) | `context.voiced` | same value | serious |
| `answer_query` via `answer`, `answer_for_discord` (no channel) | no | n/a | n/a |
| `answer_discord_task_with_history`, not a ticket task | no | n/a | n/a, not reached by production |
| Ticket help (`faq.rs` `lookup_ticket`, `/v1/task`) | no | static FAQ texts | serious |
| Concierge conversation (`concierge.rs` `converse`, notices at daily limit and failure) | `VoiceSwitch::active(channel)` | same | does not run there: DM, `#server-bot-fragen`, own fallback channel, pate channels (see below) |
| FAQ conversation (`faq.rs` `lookup_bound`) | `VoiceSwitch::active(channel)` | same | does not run there: FAQ category channels only |
| Other `converse` tasks (passive help, invite lounge, voice hint, build status) | never voiced | existing static texts | unchanged |
| `brain_privacy.rs` wrapper | passes `context` through unchanged, forwards `voice_active` | forwards | unchanged |
| `main.rs` `UnavailableCommunityBrain` | no answers | `voice_active(channel)` | used by the conversation paths above |

The concierge row holds through configuration, not through a ticket check: the fallback category defaults to the FAQ category (`DL_CONCIERGE_FALLBACK_CATEGORY_ID` overrides it) and pate channels live in the pate category. Neither conversation path runs in threads: both match exact channel ids of channels (or a parent equal to the FAQ category), so the exact-id voice lookup there does not contradict the thread sentences in the settings texts.

`answer_discord_task_with_history` for non-ticket tasks: the only production task caller is `lookup_ticket` with the `Ticket` capability; the other callers are `#[cfg(test)]` code in `main.rs` and `examples/discord_task_probe.rs`. It carries a channel id but cannot see the channel category, so it stays serious.

## Own choices

- A thread needs its parent to be voiced too. Without this, a thread under a serious channel would be voiced with the global switch on. Threads are not answered on the message path today (`can_reply` reads `guild.channels` only).
- Settings texts (`settings_catalog.tsv`, three keys) now name the voiced surfaces and what always stays serious (tickets, invite requests, build publications, unasked replies) and the thread rule.

## Checks

Remote through `cargo-slot` on ionos (`CARGO_SLOT_GCP_ENABLED=0`, `SQLX_OFFLINE=true`).

- Tests: `test-db-run dlcentral_test_concierge -- cargo-slot test -p dl-brain -p dl-core -p dl-community -p dl-bot --features dl-community/testing --no-fail-fast -- --include-ignored`. dl-bot 624, dl-brain 45, dl-community 761, dl-core lib 64 passed and the 2 known failures on main, dl-core integration 20.
- Clippy `--all-targets --no-deps` for the four crates: exit 0. One `type_complexity` warning from the new test was fixed afterwards and clippy for dl-bot rerun (exit 0); the test run predates that type alias.
- `rustfmt --check` clean for the touched files, `git diff --check` clean, `cargo metadata --locked` accepts `Cargo.lock`, gitleaks on the staged diff clean.

## Open points

- `/brain` has no test of its own for the voice; it uses the same `direct_voice` as the tested paths.
- `cached_channel_place` is not executed against a real guild cache; the ticket, thread and uncached cases set the fake reply port's fields.
- The header test talks to the answerer directly, without `PrivacyGatedAnswerer`.
- The `voice: enabled` wire assertions cover the scoped client call; the dialog and read-access calls are covered by construction only.
- Merge gate, merge and deploy are not part of this task.
