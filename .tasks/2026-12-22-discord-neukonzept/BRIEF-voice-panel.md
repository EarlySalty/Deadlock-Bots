# Package 2: voice panel in the voice channel's own chat

Read `TASK.md`, `DECISIONS.md` and the first section of `konzept.html` (approved mockup, exact German wording) in this folder first. You are a leaf worker: do the work yourself, start no agents.

Base: branch `discord-neukonzept/umbau` (package 1, not on main yet). Work on a new branch `discord-neukonzept/voice-panel` from the commit you start on, and use that commit as the base for diffs and reports, not `origin/main`.

## Goal
Every new TempVoice lane carries one calm panel in its own voice text chat, showing that lane's real state. The channel `sprachkanal-verwalten` keeps one panel "Sprachkanal öffnen".

## Background
- `c9f5ac86e` (2026-07-03) replaced per-lane panels with one central panel. It can never show the state of a particular lane, and it lives twice: `dl-voice/src/router.rs` (`apply_panel`, run at startup) and `dl-bot/src/serversync/voice_ux_publish.rs`. The texts have drifted apart.
- `89d1a5bb9` (2026-10-22) rolled back a lane panel that reposted itself whenever its message was gone. That must not come back: edit in place, and never post again because an edit failed.
- The lane panel code in `tempvoice/interface.rs` (`lane_panel_body_for_cutover`, `rehydrate_lane_interfaces`, store functions `record_interface_message`, `lane_interface_messages`, `remove_lane_interface_record`) exists but nothing creates a lane row, so it is dead. Reuse or replace it, do not add a third version.
- Last 30 days: rename 171 clicks, limit 49, kick, ban and unban 12 together.

## Behaviour
1. Lane panel: name, owner, "4 von 6", mode. Then "Kanal verwalten" with the sections Kanal (Umbenennen, Limit, Modus), Owner (Übernehmen), Moderation (Kick, Ban, Entbannen), and "Mitspieler gesucht?" with "Gesuch posten", which uses the existing LFG flow into `mitspieler-suche`. Buttons that cannot work right now are disabled.
2. If the owner left and others remain: "Dieser Kanal ist frei" with only "Übernehmen". The claim rules in `evaluate_claim` stay as they are, so the text must not promise more than they allow.
3. Exactly one post per lane, without a notification ping, after the owner was moved in. Remember the message id with the existing store. A failed post is logged and must not disturb lane creation.
4. Edit in place on rename, limit, mode, owner change and member count change. Bundle quick changes per lane, skip edits when nothing visible changed, and keep edits of one lane in order so an older state never wins. A message that is gone drops its row and is not posted again. A deleted lane drops its row.
5. After a restart, rows of living lanes are refreshed, dead rows removed. Existing lanes without a row get no panel (no burst of posts on deploy).
6. No panel in lanes of the rank voice manager (`crate::rank::MONITORED_CATEGORY_ID`), in cleanup-excluded channels, or in staging and router channels.
7. Rename modal "Kanal umbenennen" with "Neuer Name", replies "Name geändert" and "Das hat nicht geklappt" as in the mockup. No raw error text to users. The throttle sentence only when Discord really throttled.
8. `sprachkanal-verwalten`: one panel "Sprachkanal öffnen" (Casual, Ranked, Street Brawl, Voreinstellungen, Anleitung). `router.rs` or a new small module owns it; the panel part of `voice_ux_publish.rs` is retired, the forum part and the readers in `mcp/public.rs` keep working. The existing first message is edited. The surplus second message is only reported, never deleted: that needs the owner's yes.
9. The lane panel and the new open panel sit behind one switch in `config/bot.toml`, off by default. While it is off, live behaviour does not change. The owner turns it on.

10. Target of a click: today `lane_of` in `interface.rs` takes the voice channel the clicker sits in. Someone in lane A who opens the chat of lane B would rename A. A click on a lane panel, including its modals and select menus, acts on the lane that panel belongs to, and refuses anyone who is not in that lane right now. Panels in other channels keep today's behaviour. Test this.
11. Way back for lanes without a panel (older than the switch, failed post, deleted message): "Sprachkanal öffnen" gets one more button that posts the panel of the clicker's own lane once, on that click only, and answers with a link if a panel already exists. Suggested label: "Mein Kanal". This is the only way a second post can happen.
12. Creation paths: router entry, staging channel, `lfg:open_lane` and any other caller of the engine's create functions (`create_lane_inner` and the second `upsert_lane` site near engine.rs:1141) share one hook. The owner backfill in `on_join` and outage recovery post nothing by themselves; button 11 covers them. List the paths you found in the report.
13. Every viewer sees the same message, so a button can be disabled only by lane state, never by who looks at it. Permission checks stay in the handlers.

## Must keep working
- Every `custom_id` that is live today: `router_spawn_*`, `tv_*`, `tv_prefs_open`, `voice:guide:detail`, `lfg:*`. Old panels must stay clickable.
- `RANK_GATE_ENABLED` stays the only switch of the rank gate.
- Permission rules for owner and live streamer, and the protection of the owner from kick and ban.
- Lane creation, cleanup, presets and the LFG lane hooks.

## Constraints
- Use the shared kit `dl-discord/src/components_v2.rs` and check limits with `validate_limits`. Buttons grey, red only for Kick and Ban at most as drawn in the mockup, only the server's own emojis, no banner in the lane panel.
- Put new code into new small files; `router.rs` and `interface.rs` are already far too large.
- If a schema change is needed, add a new migration.
- Do not touch Discord, live services or live databases.
- Repository rules: `CLAUDE.md`, `AGENTS.md`, `CODE-REVIEW.md` sections 9 and 12. Rust compiles only through `cargo-slot`; `cargo` is in `~/.cargo/bin`. DB tests: `/home/nathanael/Documents/claude-config/tools/test-db/test-db-run deadlock_test -- cargo-slot test -p dl-voice -p dl-bot`.
- `cargo fmt --check` already fails on 19 files on main. Format only files you change.

## Tests worth having
One post per lane; no repost after a missing message; stale edit does not overwrite a newer state; owner left and claimed; switch off means no post and unchanged payload; disabled buttons; payload within limits.

## Handover
Commit small verified steps on your branch and push it. Do not merge, deploy or run the merge gate. Write `REPORT-voice-panel.md` in this folder: result, proof (commands with exit codes), own decisions, open points, one JSON sample of each panel state. Reply with those four points in short form, plus branch and SHA.
