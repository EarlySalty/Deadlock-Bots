# Scrim lobby auto-create backoff: findings (2026-12-04)

Status: option (a) chosen. No production change in Bots; tracked in claude-config OFFENE-URSACHEN.md (7afd9d7) as "fix before re-enabling auto-create".

## Evidence

- Trigger is disabled: `dl-dashboard/src/scrims.rs` `scrims_start_match` returns 409 "Automatische Lobby-Erstellung ist deaktiviert; Lobbycode im Dashboard setzen." since e47ca09c (2026-07-23). No Rust, SQL, trigger or static dashboard code writes `lobby_state = 'start_requested'` (checked origin/main fd5c946d, live DB `pg_trigger`/`pg_proc`).
- Live release `/opt/deadlock/bots/releases/fd5c946d...` contains e47ca09c.
- No retry loop: `scrimglue.rs` `handle_start` sets `start_failed` on any error; `claim_next_match` never re-selects `start_failed`, and the dashboard treats it as bot-owned (409). One attempt per request, no loop to back off.
- Convar scaling does not transfer: Bots creates with `convars: {}`; convars go in a separate `GC_LOBBY_APPLY_CONVARS` task (30 s, one convar).
- Live data: `scrim.runtime_control` = legacy/dl-bots; `scrim.matches` 2 rows, `lobby_state` NULL. `steam.steam_tasks` retention starts 2026-06-30 (before the scrim code); only 2 `GC_CREATE_CUSTOM_LOBBY` rows ever, both FAILED on 2026-11-29, which the Turniere fix b1d437f attributes to Turniere.
- `GC_CREATE_CUSTOM_LOBBY` is enqueued only by `dl-squads/src/scrim_match.rs` in Bots (plus its constant test).
- The `OFFENE-URSACHEN.md` row "dl-squads scrim_match.rs" does not exist (HEAD, index and working tree of claude-config).

## Four layers, as found

1. Mechanism: dormant. If something set `start_requested`, `start_scrim_match` would enqueue one create and wait 45 s measured from enqueue (queue wait included). steam-core never expires PENDING tasks, so a timed-out create still runs later and leaves a party on the bot account. Any failure after `update_lobby_created` (invite, spectator, convars, ready, start) also leaves the party, because no `GC_LOBBY_LEAVE` is sent on the error path.
2. Why possible: the orchestrator was written as Slice A (22967b90) and switched off at the dashboard instead of removed; the error path only flips the state.
3. Why unnoticed: the path never ran in production.
4. Where else: no other create enqueuer in Bots. The steam-core side (no leave on join-code or convar failure, PENDING tasks never expire) is the Steam-Bot twin already tracked from the Turniere fix.

## Options

- (a) Recommended: no production change; record "fix before re-enabling auto-create" (orphan on late create and on post-create failure).
- (b) Delete the dead Start path (`start_scrim_match`, the `Start` driver action, `start_requested` claim).
- (c) Small orphan guard in the dormant path using the existing `GC_LOBBY_LEAVE` task.

Re-enabling automatic lobby creation in Bots is a product decision with GC ban risk.
