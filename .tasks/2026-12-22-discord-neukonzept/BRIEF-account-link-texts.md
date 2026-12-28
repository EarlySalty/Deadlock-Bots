# Package 3b: "Account verknüpfen" and the remaining panels

Read `.tasks/2026-12-22-discord-neukonzept/TASK.md`, `DECISIONS.md` and the section "Alles andere" of `konzept.html` first. Copy this file into that folder with your first commit. You are a leaf worker: do the work yourself, start no agents.

Client: thread d9337aa7-6049-4e40-96af-51cf1c38814a. Branch `discord-neukonzept/account-link` from `origin/main`.

## Goal
Every text of this bot describes linking as the owner decided: "Account verknüpfen", voluntary, friendly, no friend request, no rank role. Its purpose: we can estimate a member's MMR and see where people fit. The channels deadlock-rang, server-faq, server-support and the coaching panel use the same calm layout as the compass.

## New behaviour of the Steam bot (branch not live yet)
Read the report `.tasks/2026-12-22-account-link-no-friend/REPORT.md` and the diff to `origin/main` in `/home/nathanael/.t3/worktrees/Deadlock-Steam-Bot/account-link-no-friend--f6dc97e1e9cc4346` (read only). In short: the Steam sign-in alone verifies, no friendship, no role from a new link. Members linked earlier keep friendship and role. A playtest invite still needs the friendship, requested only when the member asks for an invite. The friend code proves nothing on its own.

## Work
1. Channel deadlock-rang (`assets/rang_guide_texts.toml`, `serversync/rang_guide_publish.rs`): one card "Account verknüpfen" with purpose, the one step, what is stored, and how to unlink. Take the statements about stored data from the Steam bot's code and linking page, do not invent any. Keep live `custom_id`s working and drop buttons from the card that have no purpose any more. The channel name stays.
2. Every other text about linking, rank roles, access to Ranked or friend requests in this repo: `assets/faq_texts.toml`, `faq_publish.rs` (`FAQ_ANSWER_F8` ~57 wrongly promises access to Ranked), `dl-bridges/src/steam.rs`, `dl-dashboard/src/web.rs`, `dl-community/src/concierge_community.rs`, `regelwerk_publish.rs` ~65, `serversync.rs`, `dl-voice/src/lfg_panel.rs` (two unreachable "brauchst du einen verifizierten Rang" texts: `ranked_allowed` always returns true, so remove the dead check and texts). Find the rest by search and list every hit in the report as changed or exempt with a reason. Texts of the switched-off rank gate stay.
3. Links to the archived forum 1522769149208821881: `assets/faq_texts.toml` ~89 and the voice guide in `dl-voice/src/router.rs` point to `mitspieler-suche` 1376335502919335936 instead. Find twins. In `router.rs` change only that link: another branch is rebuilding the panel there.
4. server-support (donations): one message instead of three (`support_publish.rs`, `assets/support_texts.toml`). FAQ and coaching: same layout, content only corrected where it is wrong.
5. Banners `rang-guide-schritt-2`, `-3`, `-4`: only if the new card still needs them, with `rust/scripts/welcome-banners/generate.py`. Otherwise stop using them and list the files as unused; delete nothing.
6. German texts for the panel of the foreign Ticket Tool bot (channel support-ticket 1459628609705738539): deliver them as a text file in the task folder; the owner enters them.

## Order of going live
Published texts (deadlock-rang, FAQ, support, coaching) change only on an explicit call and may already describe the new behaviour. Replies the bot sends by itself go live with the next bot deploy, maybe before the Steam bot: word them so that they are true before and after, or list them as "only together with the Steam deploy".

## Constraints
- Use the shared kit `dl-discord/src/components_v2.rs`, `validate_limits` and `serversync/publish_check.rs`: no placeholder, no link to a channel the audience cannot see. Grey buttons, one accent, only the server's own emojis, natural German, no em dashes. Links for members go to `https://deutsche-deadlock-community.de`.
- Editing keeps the existing message and never deletes; surplus messages are only reported.
- Another worker changes onboarding and the server guide in `serversync.rs` at the same time, a third the voice panel: leave those parts alone.
- Compile only through `cargo-slot`; prefix with `CARGO_REMOTE_JOBSERVER=0` if `libopus_sys` fails with "invalid --jobserver-auth". Main carries older clippy findings; only your files must be clean.

## Handover
Existing tests of the touched crates green (`test-db-run deadlock_test -- cargo-slot test -p ...`), branch pushed, worktree clean, no pull request, no merge, no deploy, no Discord call that writes. Put the final German texts into one file in the task folder. Final report: result, proof, open points, detail file. Last line: branch and head SHA.
