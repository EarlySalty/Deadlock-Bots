# Manual lobbies for scrims and tournaments (2026-12-04)

Goal (user, 2026-12-04): Deadlock Steam lobbies are created by a person clicking, never automatically. Lobby and result count for the teams in scrims and tournaments. The click works from the website and from a button in the Discord message.

Ban-risk rule: no GC lobby request (create/join/leave) against real Steam in tests or live proof. Proof via throwaway DB, fake GC rows and mocks. Live proof stops before any `steam.steam_tasks` insert.

## Inventory (live DB + origin/main, 2026-12-04)

| Surface | Before | Gap |
|---|---|---|
| Tournament, website | `POST /api/admin/tournaments/{tid}/matches/{mid}/create-lobby` (+ group variant), `ModUser` (mods+admins), LobbyLock, duplicate guard, late-lobby adoption, convars in create payload, PENDING cancel on timeout | none |
| Tournament, auto | `auto_lobby.rs` created Steam lobbies on phase change, next round, mini-group end, league tick and admin button when `auto_lobby_enabled` | violates "by hand" |
| Tournament, Discord | no pre-lobby message, no button; lobby embed only after creation | missing |
| Tournament, team credit | bracket winner, standings and leaderboard read `winner_id`, independent of lobby source | none |
| Scrim, website (dashboard) | `POST /api/scrims/matches/{id}/start` returns 409 since e47ca09c; only human-entered lobby code (`lobby_open`) | missing manual create |
| Scrim, driver | `start_scrim_match`: create with `convars: {}`, invite, spectator, separate apply-convars, ready, start; 45 s timeout from enqueue, no PENDING expiry, no leave on failure | causes from scrim-lobby-backoff FINDINGS |
| Scrim, Discord | no per-match message or button | missing |
| Scrim, team credit | `handle_result` only sets `scrim.matches.winner_team_id`; team history (`lagebild.rs`) reads `scrim.selected_match_results`, which needs a `match_result_refs` row plus `match_result_selections`; nothing in legacy mode writes them | results not credited |
| Scrim-Draft (Turniere) | sets lobby_status `angefordert` itself when both teams are ready | automatic path, see decisions |
| steam-core create handler | party leaks on join-code timeout or convar failure (no leave) | twin cause |

Live data: tournament 17 (auto on) is finished; `scrim.matches` 2 rows from June (lobby_state NULL); `draft_sessions` 24 rows all `keine`; only 2 `GC_CREATE_CUSTOM_LOBBY` tasks ever (both FAILED 2026-11-29).

## Plan

Turniere
- Automatic triggers post one Components V2 card "Lobby erstellen" per ready match to the tournament lobby channel (audit action `lobby_ready_card`, stable broker idempotency key). No Steam task from any automatic trigger.
- `POST /internal/turnier/v1/matches/lobby` (internal token + mod role check, same rule as the website `ModUser`). Existing code is returned instead of a second lobby; otherwise the same `steam_ops::create_lobby` path as the website.

Bots
- dl-bot `turnier-lobby:create:` handler calls that route; ephemeral German reply.
- Scrims: dashboard start becomes manual "Lobby erstellen" (`start_requested` from draft/NULL/start_failed only); driver runs create (convars in payload) + invite + spectator, then `lobby_open` so the existing code post runs. No automatic ready/start. PENDING create cancelled on timeout; leave on any post-create failure.
- Scrim Discord card with a button in both team channels, same request path as the dashboard.
- Result credit: successful fetch writes result ref + selection so team history counts it.

Steam-Bot
- steam-core create handler leaves the party on join-code timeout or convar failure (mock-proven).

## Acceptance
- No automatic code path inserts `GC_CREATE_CUSTOM_LOBBY` (tests assert zero tasks).
- Website and Discord click reach the same service and permission rule; a second click returns the existing lobby.
- Scrim result appears in `scrim.selected_match_results` after a fetch.

## Decisions
- `auto_lobby_enabled` keeps its column and default (true) but now means "post the Discord lobby card". Admin texts renamed ("Lobby-Knopf in Discord posten", "Lobby-Karten in Discord posten"). Turning it off hides the Discord card; the website button stays.
- Retry backoff (`RetryMode`, `auto_decision`, 5/15 min delays) removed: no automatic retries exist any more. A failed attempt shows a "failed" notice; the next try is a human click with no cooldown. The LobbyLock and the duplicate/late-lobby guards still stop double creation.
- Discord permission: `RoleSets::is_mod` (admins included), the same rule as the website `ModUser`. Captains are not allowed for tournaments, matching the website.
- Scrim-Draft: completing a draft no longer sets `angefordert`. A claimed captain clicks "Lobby erstellen" on the draft page (`POST /api/draft/lobbies/{code}/lobby/retry`, now also from `keine` when the draft is completed and both teams claimed and ready). A second click while `angefordert` is a no-op.

## Scrim implementation (Bots)

- One service: `dl_squads::scrim_match::request_scrim_lobby_gated` (runtime gate + `SELECT ... FOR UPDATE`). Dashboard `POST /api/scrims/matches/{id}/start` and the Discord button `scrimlobby:v1:create:{id}` both call it. It only moves `lobby_state` to `start_requested`; it never writes `steam.steam_tasks`. Answers: `requested`, `in_progress`, `open` (existing code), 409 otherwise.
- Discord card: dashboard button "Lobby-Knopf in Discord posten" (`POST /api/scrims/matches/{id}/lobby-card`) sets `card_requested`; the bot tick posts the card with the "Lobby erstellen" button into both team channels (`card_posted` / `card_post_failed`). The card is never posted automatically.
- Discord permission: `dl_dashboard::decide_access` with the bot's role list and `is_administrator: false` (fail closed), same rule as the dashboard login (owner, moderator role, dashboard access roles). `dl-dashboard` is now a regular dl-bot dependency for this.
- Driver: `create_scrim_lobby` = create (convars `citadel_allow_duplicate_heroes=0` in the create payload) + invites + spectator, then `lobby_open`; the existing code sync posts the code and removes the button. No ready/start. The tick only claims under the scrim lock and commits; the Steam waits and card posts run after the commit. Every later driver write is a compare-and-set on the expected `lobby_state`; on a lost write the bot leaves its own party, keeps the other state and logs a warning. Create timeout cancels a still-PENDING task; a late or failed lobby is left (`GC_LOBBY_LEAVE`). After a failed create the match becomes `start_failed`; when the leave task was queued, `party_id`/`join_code` are cleared in the same write. When queueing the leave fails, `start_failed` keeps `party_id`/`join_code` and the recovery tick takes over: for every `start_failed` row with a non-blank `party_id` or `join_code` it queues `GC_LOBBY_LEAVE` for the trimmed party (skipped when a PENDING or RUNNING leave for that party exists) and, only after that succeeded, clears both fields with a compare-and-set on `start_failed` and the read values. A failed queue keeps the row for the next tick; the match is requestable again once cleared. A late lobby whose leave cannot be queued is only logged; no match row holds that party. Waits are configurable (`DL_SCRIM_LOBBY_*_TIMEOUT_SECONDS`, `DL_SCRIM_LOBBY_LATE_CREATE_GRACE_SECONDS`, `DL_SCRIM_RESULT_TIMEOUT_SECONDS`, `DL_SCRIM_CARD_POST_STALE_SECONDS`; defaults in `ScrimLobbyTimeouts`).
- Team credit: a fetched result writes a bot `scrim.match_result_refs` row and a `scrim.match_result_selections` row (`bot_fetched_result`; a bot ref replaces an existing bot selection only when it was entered later, compared by `entered_at` and then `id`, a human choice is never overwritten, a result that cannot be counted is logged and reported). Pending, failed or stale fetching refs entered before the selected ref are no longer claimed or used to reclaim the match; each skip and each kept newer selection is logged at info with both ref ids, so `scrim.selected_match_results` and the team history count it.

## Open
- Stale in-flight rows are recovered by the tick: `starting`/`lobby_created`/`invited` older than the summed wait bounds become `start_failed` (pending create task cancelled, leave queued for the recorded party and for the party of a finished create task, then `party_id`/`join_code` cleared by the `start_failed` sweep above). `card_posting` and `lobby_posting` older than `DL_SCRIM_CARD_POST_STALE_SECONDS` become `card_post_failed` and `lobby_post_failed`. `result_fetching` and `result_failed` are reclaimed after the 15-minute result backoff.
- No manual "leave lobby" button for scrims: the bot leaves after the result fetch. Ending the lobby in the Deadlock client (lobby owner leaves) also works.
