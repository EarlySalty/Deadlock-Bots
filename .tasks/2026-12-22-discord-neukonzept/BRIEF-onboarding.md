# Package 3a: onboarding and server guide

Read `.tasks/2026-12-22-discord-neukonzept/TASK.md`, `DECISIONS.md` and the section "Onboarding: drei Fragen statt vier" of `konzept.html` first (approved wording). Copy this file into that folder with your first commit. You are a leaf worker: do the work yourself, start no agents.

Client: thread d9337aa7-6049-4e40-96af-51cf1c38814a. Branch `discord-neukonzept/onboarding` from `origin/main`.

## Goal
`/serversync/onboarding-preview` and `/serversync/serverguide-preview` build exactly the approved configuration without blockers. Nothing is applied to Discord by you: going live needs the owner's explicit yes.

## Live state (dump of 2026-12-22)
`/tmp/claude-1000/-home-nathanael-repos-Deadlock-Brain/04a438f5-6742-4279-9717-69c6ec10c69a/scratchpad/live/`: `onboarding.json`, `newmember.json`, `channels.json`, `roles.json`. Code: `rust/bin/dl-bot/src/serversync.rs` (`build_server_guide_config` ~5880, native onboarding ~6167 to 6900, `DEFAULT_ONBOARDING_CHANNELS` ~90) and `dl_community::onboarding`.

## Onboarding, three prompts in this order
1. "Was brauchst du gerade?" (required, single choice, as today). "Mitspieler" shows `mitspieler-suche` 1376335502919335936. "Einen Deadlock-Invite" keeps role 1522384960021856368 and also shows the channel deadlock-invite. "Hilfe beim Einstieg" keeps role 1522384961481609236 and also shows the channel Neue Spieler Lane; its description says that a Pate helps.
2. "Wähle hier deinen aktuellen Deadlock Rang aus." exactly as it is live: title, twelve answers, roles, channels, required.
3. "Was interessiert dich noch?" (optional, multiple choice) with six separate answers: Spielersuche, Patchnotes, Streams, Scrims, Custom Games, Turniere. Roles as in the live answers. Descriptions from `konzept.html`, checked against what the role really does.
The extra prompt "Deinen Account verknüpfen" is dropped: it is step 1 of the compass. Keep the existing prompt and option IDs where the meaning stays, so earlier answers survive. Default channels stay as they are live unless one is hidden, archived or missing; report such cases.

## Server guide
- Same three steps as the compass (`assets/welcome_texts.toml`): Account verknüpfen (freiwillig) in 1398021105339334666, Mitspieler finden in 1376335502919335936, Losspielen in the channel "Sprachkanal erstellen". If Discord rejects a voice channel as an action, use sprachkanal-verwalten and say so in the report. No promise of a rank or a rank role.
- Fixed pages: willkommen 1522460852114948166, regelwerk, server-faq 1491953161747955853. The donation channel (server-support 1483136301271355532) leaves the guide.
- The welcome message and its author stay byte for byte as they are live: it speaks in the owner's name. Today the code would overwrite it with another text; take it over from the live configuration instead.

## Must keep working
Everything that reads onboarding answers or roles: search for readers of the option IDs, titles and role IDs (`journeyglue.rs`, `dl-community`, `dl-server-as-code`, `dl-dashboard`, `dl-brain-community`) and list them in the report. Members who already answered keep their roles. The guard that stops an apply when the live state changed since the preview stays.

## Constraints
- Channels by fixed ID, never by name search: there are two channels called mitspieler-suche. Fail closed with a blocker when an ID is missing or not visible to a new member.
- Put new code into new small files; `serversync.rs` is already far too large. Another worker changes the rank guide, FAQ and support publishers at the same time: leave those files alone.
- Text in natural German, no em dashes, only the server's own emojis.
- Compile only through `cargo-slot`; prefix with `CARGO_REMOTE_JOBSERVER=0` if `libopus_sys` fails with "invalid --jobserver-auth". Main carries older clippy findings; only your files must be clean.

## Handover
Existing tests of `dl-bot` green (`test-db-run deadlock_test -- cargo-slot test -p dl-bot`), branch pushed, worktree clean, no pull request, no merge, no deploy, no Discord call that writes. Put the resulting onboarding and guide configuration as JSON into the task folder. Final report: result, proof, open points, detail file. Last line: branch and head SHA.
