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
