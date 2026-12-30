# Discord server redesign

Source of truth for the look: `konzept.html` (German mockups). Status: approved by the owner on 2026-12-22 with the changes in `DECISIONS.md`; those win over any older line here.

## Goal
A calm, ordered server: grouped grey buttons, one message per job, every useful channel linked.
Reference: a RobRun panel supplied by the owner (small status card, then titled sections with one line of help and 2 to 5 buttons).

## Acceptance criterion
With a fresh test account that has only the default member role: every panel, compass, onboarding and server guide link opens a visible channel, no placeholder text is shown, and each redesigned channel holds exactly the messages drawn in `konzept.html`.

## Out of scope
Channel order, categories, names, moves and merges (owner: stay exactly as they are). Clip submissions and admin dashboard (own thread, see `REGISTER.md`).
Scrims, Moderation, VIP, Streamer and Archive areas; PUG logic; voice engine behaviour; AI features.

## Findings with evidence (live state 2026-12-22, origin/main 394c1a3fe)
- Two owners for one voice panel: `dl-voice/src/router.rs` (`router_panel_body_for_attachments`, startup `ensure_panel`) and `dl-bot/src/serversync/voice_ux_publish.rs`. Texts diverge (is Ranked open or verified only).
- Lane panel code is dead: `lane_panel_body_for_cutover` is reached only by `rehydrate_lane_interfaces`, and no lane rows exist. The central panel replaced it on 2026-07-03 (c9f5ac86e).
- A self-reposting lane overview in mitspieler-suche was rolled back on 2026-10-22 (89d1a5bb9). New panels edit in place and never repost on a failed edit.
- Compass: 5 messages, 3 live "Beschreibung folgt." placeholders, one link to hidden dev-updates.
- The voice guide and the Pate panel link to an archived forum. No publisher checks link targets.
- Raw errors reach users (`Rename fehlgeschlagen: {err}` in `tempvoice/interface.rs`).
- `route_segment_looks_like_id` masks ids longer than 15 characters, so mode buttons cannot be counted.
- About 13 copies of the Components V2 helpers and about 20 accent colours.

## Build order
1. Shared Components V2 kit (container, section, buttons, one accent) plus a publish check that rejects placeholders and links hidden from the panel's audience.
2. Voice: one owner in `router.rs`, retire the panel part of `voice_ux_publish.rs`, new open panel, lane panel in the lane chat, modals and replies. Reuse the existing engine calls.
3. Compass as one message from `assets/welcome_texts.toml`.
4. Onboarding and server guide.
5. Account linking (channel deadlock-rang), donation page, FAQ, coaching, tickets.
6. New banner set, file names unchanged.
7. Clean-up, only after an explicit yes.

Separate branches and pull requests: Deadlock-Steam-Bot (link without friend request and rank role), Deadlock-Brain (complete server knowledge, after the wording is final). New "no friend request" wording goes live only after the Steam bot change.

## Constraints
- Keep every live `custom_id` working. The rank gate (`tv_rank_gate*`) is switched off by one constant or config value: button and advert hidden, old buttons answer that it is off, engine code stays.
- Do not remove the empty categories Ranked (1412804540994162789) and Street Brawl (1357422957017698478): the voice code refers to them.
- `mitspieler-suche` 1376335502919335936 is hard-wired in `dl-activity` (`LFG_CHANNEL_ID`).
- `so-läufts-hier` 1562083323507900517 is used by `config/bot.toml`; keep it.
- The rank question also grants the base role Deadlocker, so it stays required.
- The archived legacy panels are still edited at startup; remove their rows together with the messages.
- Drafts go to the internal log channel first. Deletions and the greeting in the owner's name need an explicit yes.
