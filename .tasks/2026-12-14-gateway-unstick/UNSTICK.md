# Package A: group unstick in the voice creator channel

Goal: after a bot restart or a gateway outage, everyone stranded together in `ROUTER_VC_ID` is moved automatically, as a group, into one new casual lane.
Out of scope: commands and buttons.
Acceptance: four people in the router channel at reload end up in one new lane.

## Cause layers

1. Mechanism: `prime_auto_move` armed one timer per user, and each timer required that user to be alone. Journal 2026-12-14 22:18:14: `wartende=4`; 22:19:14: four skips with `not_alone`.
2. Why possible: recovery reused the live-join rule, which deliberately leaves groups alone. It also ran once per process, on the first `CacheReady`. The same process logged READY at 06:37:37, 06:39:53 and 06:41:18 without any recovery.
3. Why unnoticed: the skips are logged at info level as a normal decision, and no test covered more than one waiting member or a second gateway session.
4. Same pattern elsewhere: the staging channels (casual 1501089974093873232, ranked 1412804671432818890, street brawl 1357422958544420944) create a lane in `TempVoiceEngine::on_join` only. Members already sitting there after an outage stay there. Fixed after gate round 1: the staging channels are replayed through `on_join` after a reload, see `SWEEP.md`.

## Behaviour

- `GatewayEvent::GuildReloaded` is published on GUILD_CREATE only. It marks a fresh session or a guild returning from an outage, so voice events may be lost. RESUMED replays events and does not trigger recovery.
- `LaneRouter::spawn_outage_recovery` listens for the process lifetime. A newer reload replaces a pending recovery. A lagged receiver also triggers recovery.
- Snapshot, existing auto-move delay, re-check. Nobody left: nothing. One left: unchanged `run_auto_move`. Two or more: balanced groups of at most `MAX_LANE_MEMBERS` (seven become 4 and 3), one new lane each.
- Members with a ban or rather_not between them in either direction, or the voice pair, go into separate lanes. A failed query separates that member from everyone.
- Staging channels and occupied managed lanes are recovered through the TempVoice engine on the same reload event and after a lagged receiver.
- New players routed from a staging channel (live or recovered) are only put into a lane that has no conflict with them and has room.
- If the owner left or their move fails, the next member becomes owner. Other failed moves are logged per user and do not stop the group.

## Choices made by the worker

- Group lanes ignore the owner's personal preset (name, limit, minimum rank), so a personal limit of two cannot block a group. Region and ban list of the owner still apply.
- Someone who leaves and rejoins within the delay is still moved with the group.

## Known limit

A member whose move is rejected by Discord stays in the channel until they rejoin or the next reload. There is no retry. If lane creation fails for every member of a group, the whole group stays until then.

## Proof

- Tests after gate round 1: `dl-voice` 472 passed, `dl-bot` 564 passed. `dl-discord` is unchanged since its run with 87 passed.
- With the old per-user timers put back, the four-member and the seven-member tests fail.
- The package A test runs used a local, uncommitted rename of one of the two migrations with version 20261212150000. Without it every database test on `origin/main` fails (worker B owns that fix).
- Not checked against live Discord; that needs the deploy.
- `fmt` and `clippy -D warnings` are already red on `origin/main` in files this branch does not own. `dl-knowledge` cannot be built on this host because the OpenSSL headers are missing.
