# Package 3a: onboarding and server guide

Branch `discord-neukonzept/onboarding-split`, split off `discord-neukonzept/umbau` after gate round 4. Nothing was written to Discord. No merge, no deploy.

## Built

- `rust/bin/dl-bot/src/serversync/onboarding_build.rs`: three prompts (intent, rank, interests). The rank prompt is the live object. Prompt and option IDs are matched from live by role or channel, not hard-coded. Channels and roles by fixed ID.
- `rust/bin/dl-bot/src/serversync/serverguide_build.rs`: three compass steps, three fixed pages, greeting and author taken from the live configuration (blocker if that is not possible byte for byte).
- Server guide apply now refuses when the live guide changed since the preview. It had no such guard before.
- Visibility check for every option, default and guide channel: `@everyone` and Deadlocker.
- The old carry-over of foreign prompts is gone. A live prompt with answers outside the approved set is a blocker instead.

Resulting configuration: `CONFIG-onboarding-guide.json` (also contains the PUT payload).

## Proof

- Both builders on the 2026-12-22 live dump: no blockers, rank prompt equal to live, greeting equal to live, 17 default channels unchanged. Done with a throwaway test that was not committed. The dump model mirrors `dl_server_as_code::import::fetch_live_guild_model` (categories separate, overwrites for all of them); channel kind was not mirrored and no builder or validator reads it.
- This run is older than the gate fixes. Since the gate fixes the answers "Spielersuche" and "Streams" block the onboarding apply while nothing sends their ping, so "no blockers" no longer holds. Not re-run on the dump.
- Not run: the two preview endpoints themselves (needs the deployed bot).
- `cargo-slot test -p dl-bot` through `test-db-run`: 633 passed, 0 failed, 12 ignored. `cargo-slot clippy -p dl-bot --all-targets` clean for the files of this package.

Warnings the onboarding preview will show: the three old questions are replaced, "Deinen Account verknüpfen" is dropped.

## Readers of onboarding answers and roles

No code reads prompt IDs, option IDs or prompt titles. Role readers, all unaffected because role IDs are unchanged:

- `rust/bin/dl-bot/src/journeyglue.rs`: invite, Frischling, Spielersuche, Custom Games, Patchnotes.
- `dl-community`: `concierge.rs` (Frischling), `scrim_signup.rs` and `reaction_roles.rs` (Scrims).
- `dl-server-as-code/src/rules.rs`: invite guest, streams ping role.
- `dl-dashboard/src/reaction_roles.rs`: test only (Scrims).
- `dl-brain-community`: none.
- Outside this repo: `Deadlock--Patchnotes-Bot` `config/bot.toml` pings the Patchnotes role.

## Open points

1. "Streams" (role 1522384962207088773) and "Spielersuche" (role 1411798947936342097, "Spieler Suche Ping") promise a ping for which no sender was found. Both roles are not mentionable in the 2026-12-22 dump; only staff with "mention everyone" could ping them by hand. The approved wording was kept.
   Searched for the two IDs and their constant names: this worktree, and the checked-out state of every git repository directly under `/home/nathanael/repos`. Searched for the name "Spieler Suche Ping" in the same places. No mention of either ID in the channel message dump `live/msgs.json`. Hits are only the onboarding code, `journeyglue.rs`, `dl-server-as-code/src/rules.rs` and tests.
   Not searched: unchecked-out branches, database contents and database-held configuration, third-party bots, systemd and other host configuration, Discord message history beyond that dump.
2. Discord may refuse a voice channel ("Sprachkanal erstellen", 1513468587195633674) as a guide action. Not checkable without a write. The apply would then fail as a whole; switch the step to sprachkanal-verwalten (1513468476365209670).
3. The three former ping option IDs move into the interest prompt. Whether Discord keeps them is not verified; roles do not depend on it.

## Choices made by the agent

- All three guide actions are "view", as live today, although the compass says "Schreib in mitspieler-suche".
- Emojis for question 1: `dl_lfg_sucht`, `dl_logo`, `dl_rang_einsteiger`. Ping answers have none, as live.
- Option descriptions start with a capital letter; the channel names are written plain.
- Page titles in the guide without emoji.
