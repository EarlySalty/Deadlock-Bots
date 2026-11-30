# Coaching rework: grill-me interview (state 2026-11-30)

## State

Interview phase only (grillme skill). No product code, no Discord settings and no data were changed.
Replies in this conversation are in German (explicit user request), one question per message with
recommendation, consequences and the appended Entschieden/Annahmen/Offen list.

Question 17 is asked and unanswered:
"Alle Altanfragen am Starttag neu starten?" Recommendation given: every legacy request restarts on
launch day as if fresh.
- Open (9, avg 54 days old, oldest 143): test request no. 76 is closed, the other 8 become cards in
  `🎓coaching-anfragen`, coaches get one collected DM instead of 8, the 7 days until assignment count
  from launch day.
- Hanging (8, claimed, never a shared voice session): bot opens a thread per request in
  💬coaching-chat, mentions coach and player, day 14/21/30 count from launch day.
- Old cards are deleted from 💬coaching-chat.

Answer to question 17 (2026-11-30): "Behalten wie sie sind". Legacy requests keep their state, no
restart, no collected DM, no retroactive threads. Stated interpretation (user may object): open ones
appear as cards in the new channel, new deadlines apply only to requests created after launch.
Rollback decided technically (stated as assumption): additive migrations, previous bot and website
release redeployed, button ids stay compatible.

Revision (2026-11-30, user: "If we can merge them merge them To new"): legacy requests ARE migrated
into the new flow. Open ones (without test no. 76) become cards with one collected DM, hanging ones
get a thread, all deadlines count from launch day.

Question 18 answered (2026-11-30): "klingt gut erstmal". Telemetry as recommended (four headline
numbers, per-coach table for 30 days, owner only).

Interview finished. Spec with acceptance criteria: `SPEC.md` in this folder (German, delivered in chat).

Code checks done for the spec (origin/main `coaching_requests.rs`):
- The active role is granted at card post and expires 168 h later (`ROLE_EXPIRY_HOURS`, `expire_roles`).
  It must last until completion, otherwise players lose thread write access on day 7.
- Card edits use the `REQUEST_CHANNEL_ID` constant, not the stored channel id. The old bot cannot edit
  cards in the new channel, so rollback needs cards reposted in 💬coaching-chat.
- `coaching.request_opt_outs` holds only (bot_request_id, coach_discord_id, created_at). A new
  suggestion log table is needed.
- `CoachingPort` needs thread create, lock/archive and message delete.

## Handover (2026-11-30)

User: "Lasse das einbauen", then "Aber du bist nicht Orchestrator". The build was handed to a new
orchestrator thread in the T3 project Eingang (intent role, claude-opus-5-5, effort medium):
thread id `mcp:launch:ccee5c0e6e0fa0a78d4baa92cff6810a5eaf24968f1ec265536d6fb5dbf7088e`, started by
interview session 3b2920b8-14cd-4835-9759-f0d536c30987, briefing `BRIEFING.md` in this folder.
The interview thread does not orchestrate and is not on the path.

## Next steps

1. The orchestrator thread plans and builds. Approval points with the user: launch-day DM texts,
   thread message and Discord permission diff.

## Decided

1. No tickets; everything stays publicly readable.
2. `🎓coaching-anfragen` (1576601921542688828) is read-only for everyone incl. coaches, shows only
   open requests with "Coaching übernehmen" and "Keine Zeit".
3. Request cards no longer appear in 💬coaching-chat (1461682293105229979).
4. On claim the card disappears; bot opens a public thread in 💬coaching-chat with the panel.
5. In threads only coaches and players with a running request write, as far as Discord allows.
6. Thread is locked and archived directly at completion, not deleted. Anything open = new request.
7. "Freigeben" also after claiming; card reappears, coach listed under "Keine Zeit", thread stays.
8. Every new request is DMed immediately to all matching coaches and all with empty profiles; if it
   matches nobody, to all (about 7 DMs per week is fine).
9. DM states the reason, has "Coaching übernehmen" and "Keine Zeit"; first click wins; suggestion,
   not a claim.
10. Closed DMs: bot mentions the coach in 🏴‍☠️coach-chat (1500821907031724193).
11. Wunschcoach: optional field, no entitlement, one own DM, no reservation (config 0 h, 24 h later).
12. After 7 days unclaimed: assignment; "Keine Zeit" or 24 h without reaction → next; at the end the
    owner.
13. Open requests never expire; players are not asked.
14. Claimed without coaching: reminder day 14, pass on day 21 with 24 h per coach, silent close day 30.
15. "Keine Zeit" is per request and visible wherever the request appears.
16. Users do not DM coaches. Suggestion DMs cannot be switched off (bypass `core.dm_optout` for
    coach-role holders), except via vacation.
17. Coaches enter vacation on the website; no suggestions or assignments during it.
18. Claiming only in Discord.
19. Steam optional. Pre-check shows numbers and match list only, no AI, coaches only, no match data
    stored, no influence on matching.
20. Coaches give main heroes, wanted heroes, rank range, experience and times; public profile.
21. Form asks experience and times as fixed choices.
22. Onboarding triggered by coach role: welcome DM, cockpit checklist, one reminder after 7 days;
    incomplete profile blocks nothing.
23. Coach FAQ gets its own channel. Knowledge written separately for everyone and for coaches only.
24. Coach tools built cleanly. Goals, milestones and appointment planner stay.
25. Completion stays automatic via voice. Key takeaways voluntary, entered on the website: DM with
    link to the coach after completion; player gets the link to their dashboard.
26. Website gets a fixed left menu: Coaching (all): Coaches, Coaching anfragen, So läuft's. Mein
    Bereich (logged in): Mein Coaching. Coach-Bereich (coach role): Übersicht, Meine Coachings,
    Offene Anfragen, Termine, Mein Profil with vacation, Coach-Hilfe. Leitung (owner): Gesamtübersicht.
    Scrims unchanged as own group. Each page starts with one sentence of purpose; mobile collapses.
    User: "erstmal ja", refinement later.
27. Everything goes live in one package, no stages, the three bugs included ("Alles auf einmal").

## Assumptions (stated, not objected)

- Assignment picks coaches with the fewest running coachings first, random on ties.
- Vacation has an end date, visible in profile and owner overview.
- "Coaching abgeschlossen" button stays as fallback in the thread.
- Auto-completion only fires after 10 minutes of separation.
- Takeaways visible only to the player, their coach and the owner.
- Takeaways missing after 3 days: bot reminds the coach exactly once.

## Bugs in the package

- `total_sessions` never incremented ("0 Sessions", "Neu im Roster" for every coach).
- "Jüngste Sessions" sorted by voice start, sessions without one sink
  (`builds/backend-rust/src/routes/platform.rs:285`).
- Coach name missing and raw `SURVEY_COMPLETED` shown (`dl-coaching/src/pages/MyCoachingPage.tsx:142`).
- Resolved by the rework itself: all players under "Deine Spieler" (`list_coachees` has no coach
  filter), overlapping header.

## Open

1. Legacy requests at launch (question 17, asked).
2. Telemetry and rollback.

## Separate task, not in this package

- Brain with several knowledge areas and central rights management ("Company Brain").

## Pointers

- Bot truth: origin/main `rust/crates/dl-community/src/coaching_requests.rs` (local checkout is far
  behind); glue `rust/bin/dl-bot/src/modglue.rs`. Live unit `deadlock-bot-rust`.
- Website: `/home/nathanael/repos/Website` (`dl-coaching`, `builds/backend-rust/src/routes/coaching.rs`,
  `platform.rs`).
- Coach role 1494372744286965941, coaching voice category 1459526231686119600, guild
  1289721245281292288.
- Live data 2026-11-29: 53 requests in 90 days, 45 claimed, median 8.8 h to claim; 9 active coaches,
  all with empty profiles.
- Full transcript:
  `/home/nathanael/.claude/projects/-home-nathanael-Documents/3b2920b8-14cd-4835-9759-f0d536c30987.jsonl`
