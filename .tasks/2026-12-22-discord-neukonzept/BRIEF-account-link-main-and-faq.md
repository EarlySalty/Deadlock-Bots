# Brief: bring `discord-neukonzept/account-link` onto main and drop the static FAQ panel

Worktree: `/home/nathanael/.t3/worktrees/Deadlock-Bots/discord-neukonzept-acco-6458848b32e057e6`, branch `discord-neukonzept/account-link` (HEAD `3ec6bb9a7`). You own this worktree alone. You are a leaf worker: no subagents, no gate, no merge to main, no deploy, no call to any `serversync/*-apply` endpoint, no Discord writes.

## Goal
1. `origin/main` merged into the branch. Main now holds the onboarding split, one banner style per category and persisted moderation case facts.
2. The static question-list panel in server-faq can be deleted from Discord without breaking anything, and no code path posts it again.

## User's words
- "Faq wird der bot sein kein statisches FAQ Panel."
- "Das Coaching Panel wollte ich einfach das gleiche embed in den threads haben die aufgemacht sind keinen nackten text."
- "Coaching, der Kreis mit den Logo sieht hässlich aus" (logo thumbnail stays removed, banner stays)
- "Erstmal keine neuen DMs"

## Merge
- `support_publish.rs`: main compares the monthly goal by a text hash (`support_v2_text_hash`), this branch bumps the format to "4" and edits the same refresh code. Keep both: main's text-hash logic and this branch's one-message layout.
- `FAQ_ANSWER` and `assets/faq_texts.toml`: main's f15 wording wins („Folg einfach dem Server-Guide oben im Kanalbaum, Schritt für Schritt und ohne Zeitdruck. …“), this branch's f7 stays.
- Banner PNGs, `generate.py` and plates: main wins everywhere. If this branch no longer references `rang-guide-schritt-1..4.png` and `rang-guide-hilfe.png`, delete those files and their generator entries.
- Main's serverguide and onboarding builders stay as they are.

## FAQ panel
- Panel to disappear: message `1523251449411403786`, custom id `faq:show`, published by `rust/bin/dl-bot/src/serversync/faq_publish.rs` via `serversync/faq-apply`.
- Stays: "Concierge - Fragen zum Server" with the button „Frage stellen“ (`faq_chat:start`, message `1498461455916339210`, `dl-community/src/faq.rs`), and the channel constant used by `serverguide_build.rs`.
- Remove the publisher, its endpoint, its layout, `faq-hero` if nothing else uses it, and the `faq:show` handler with answers used only by it. Find every consumer of the FAQ texts first (concierge prompt, MCP facts, knowledge export, tests): whatever the concierge reads as knowledge stays.
- `rust/bin/dl-bot/src/mcp/public.rs` `facts_for`: `static_sources` lists the FAQ panel, and one registered message that no longer exists (HTTP 404) fails the whole facts call for the Brain (`let message = message?`). Remove the FAQ source, and treat a proven 404 on any registered message as "not there" (skip plus a warn log naming channel and message id). Every other error keeps failing the call. Look for the same pattern at other readers of registered message ids and report them.
- Stored KV rows of the FAQ panel must become harmless; the integrator deletes the Discord message after the deploy.
- German texts elsewhere that point at a question list in server-faq must fit the concierge button now. List every changed German text in the report.

## Checks
Formatter, clippy and the tests of `dl-bot`, `dl-community`, `dl-voice` as in `report-coaching-thread-cards.md` and the other reports beside this file. Rust only through `cargo-slot`, DB tests only through `test-db-run`. One regression test for the 404 case.

## Handover
Commit, push the branch, clean worktree. Report to `.tasks/2026-12-22-discord-neukonzept/report-account-link-main-and-faq.md`. Final message: result, proof, open points, report path.
