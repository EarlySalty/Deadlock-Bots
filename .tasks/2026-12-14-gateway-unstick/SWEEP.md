# Sweep after gate round 1

Scope: `git diff origin/main...HEAD` including the fix commits.

## Class 1: a path added by the branch moves or places a member into a lane

Rule: tempvoice bans in both directions, voice pair counterpart and rather_not apply. Conflicting members never share a lane.

Search on added lines: `move_member|move_user|run_auto_move|create_recovery_lane|recover_[a-z_]+\(|on_join\(|route_new_player\(|join_lane|recovery_groups`

6 members.

| Member | State | Reason |
|---|---|---|
| `recover_waiting_members`, one waiting member, `run_auto_move` | exempt | Normal router routing: `select_lobby_fill_target` with `load_lobby_db_signals` blocks bans, rather_not and the voice pair; a failed query creates an own lane. |
| `recover_waiting_members`, groups, `recovery_groups` | fixed | Conflicting members are split into further lanes. A failed query counts as a conflict with everyone. |
| `create_recovery_lane` and `move_recovered_member` | fixed | Moves only members of one conflict free group into a new lane. The former owner candidate ranking is removed. |
| Adaptive new player routing from `on_join` (live and recovered), `route_new_player` | fixed | `lane_admits` checks members, members placed in the same recovery, lane owner and lane capacity. A failed query gives the member an own lane. |
| `recover_missed_joins`, staging channel, `create_lane` | exempt | Creates a new empty lane for that member only. |
| `recover_missed_joins`, occupied unknown lane | exempt | No move. The member already sits there; only owner and tag filter are restored. A lane that is stored in the database but missing in memory is left alone, so a failed rehydrate cannot overwrite its owner. |

## Class 2: a channel is handled only in `on_join` and stays unhandled after a gateway reload

Search: every channel set `TempVoiceEngine::on_join` dispatches on, and the router entry.

5 members.

| Member | State | Reason |
|---|---|---|
| Router entry 1513468587195633674 | fixed | `spawn_outage_recovery` (package A). |
| Staging casual 1501089974093873232 | fixed | `recover_missed_joins` replays `on_join` with the same channel, so the mode is kept. |
| Staging street brawl 1357422958544420944 | fixed | Same. |
| Staging comp 1412804671432818890 | fixed | Same. |
| Occupied managed lanes (owner backfill and tag filter branch of `on_join`) | fixed | Unknown lane: `on_join` replayed. Known lane: tag filter reapplied. The join time of a known lane is seeded by the lane reconcile that runs on `CacheReady`, which also clears `empty_since` for occupied lanes. |

`NON_LANE_CHANNEL_IDS` other than the router entry are not handled by `on_join`.

## Other join and gateway consumers, outside `on_join`

| Consumer | State | Reason |
|---|---|---|
| `live_dot`, `voice_pair_guard` | exempt | Reconcile on `CacheReady`, which GUILD_CREATE also publishes. |
| `rank`, adaptive sync and sort, `status` routing | exempt | State resync that heals on the next voice or channel event. Nobody is left waiting in a channel. |
| `tracker` | exempt | Keeps sessions from snapshot reconcile; it places nobody. |
| `nudge`, `lfg_panel`, `dl-community` retention, concierge and coaching, journey, invites | exempt | Messages and bookkeeping on joins; no channel waits for them to create a lane. |
| `scrim_record` team channel joins | follow-up | Twin outside the branch files: a join handled during an outage is not replayed there. Not changed here. |
