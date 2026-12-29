# Package A: sweep before the gate run (2026-12-29)

Origin: the Gate-Manager split `discord-neukonzept/umbau` after round 4. This branch holds onboarding, server guide and FAQ answer F15. The voice panel is `discord-neukonzept/voice-panel-split`.

| Class | Pattern over `git diff origin/main...HEAD` and the repo | Members | State |
|---|---|---|---|
| Text that repeats the steps of the server guide | `Checkliste`, `Server-Guide`, `Server Guide`, `Sag Hallo` in `assets`, `rust` | `assets/faq_texts.toml` F15, `FAQ_ANSWER_F15` | fixed, both point to the guide without naming its steps |
| same | same, in `docs/` | drafts below `docs/onboarding-redesign/` | exempt, dated planning documents that no code reads |
| Failed read shown as empty | `unwrap_or`, `.ok()`, `Err(_)`, `if let Ok` in added lines | `live_welcome_message` `.ok()` | exempt, ends in a blocker instead of an empty greeting |
| same | same | `mode` falls back to the parsed live mode | exempt, same source object |
| Promise without a sender | ping option texts | "Spielersuche", "Streams" | blocked at apply in code until a sender exists |

Nothing changes in Discord with the merge or the deploy except the F15 click answer. Onboarding and server guide change only through their apply endpoints.

## Gate round 1 (2026-12-29): one medium finding

Class: a guard or preview compares live state after parsing it into a type that drops unknown fields. Pattern: `from_value` on a live response in `serversync.rs`, `serverguide_build.rs`, `onboarding_build.rs`.

| Member | State |
|---|---|
| `ensure_live_serverguide_unchanged` | fixed, compares the raw response |
| `serverguide_diff` | fixed, stores and compares the raw response, also top-level fields the bot does not know, except `guild_id` |
| `live_welcome_message` | exempt, already refuses a greeting that does not survive the round trip |
| `ensure_live_onboarding_unchanged`, `onboarding_diff` | exempt: questions and answers keep unknown fields in `extra`. The unknown top-level fields of the live response are member bookkeeping (`responses`, `onboarding_prompts_seen`, `onboarding_responses_seen`, `below_requirements`), a raw comparison would block without a reason |

Live check: the guide carries no `emoji` or `icon` today, so nothing was lost. Previews stored before the deploy no longer match the raw response and ask for a new preview.

Low note on "Custom Games": answered with live data. The role is mentionable and was pinged 23 times by hand in the custom games chat, the last time on 2026-12-19. The other low notes stay as they are; they need an owner to merge answers in Discord first.
