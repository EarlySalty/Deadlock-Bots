# Mandatory scope (P4b)

Branch `feat/multi-server-scope`. Nothing here is deployed. `foreign_enabled` stays false and home behaves as before.

## What is in the branch

- `dl-discord/src/dispatcher.rs`: every `subscribe_*` takes a `Scope` and returns a `ScopedReceiver<T>`. Each event type has two broadcast channels, one for home and one for other servers, so a flood elsewhere cannot make a home consumer lag. `recv` asks the gate when the event is read and skips what is denied. Home events are not filtered, delayed or reordered. A home lag is returned to the consumer as before; a lag on the other channel is only logged. `HomeOnly` and `BotOwner` subscribers do not hold the other channel at all.
- Events without a server reach `MessageEvent` and `InteractionEvent` subscribers only when they declare `with_direct_messages()`.
- `dl-discord/src/interactions.rs` and `dispatch.rs`: every `on_*` takes a `Scope`. Commands, components and forms are checked after the route is found and before any defer. A denied one gets one ephemeral message in the language of the server.
- `dl-discord/src/gateway.rs`: the event handler asks the gate. Table in `SCOPES.md`.
- `dl-bot`: one `GuildGate` is created, passed to the dispatcher and the router, and started by the gateway wiring. One log line per scope lists the registrations at start. Denials are counted per scope and reason and logged at most once a minute when they changed; a denial for home is logged as a warning.
- `SCOPES.md` lists all 197 registrations and the 213 ids they resolve to; `check_scopes.py` fails when a call or id is missing, its scope differs, an id cannot be resolved or prefixes of two scopes overlap.
- Review findings and their sweep by class: `SWEEP.md`.

## Features open for other servers one by one

`SERVER_READY_FEATURES` in `guild_gate.rs` lists the features whose code works per server. It is empty. For a feature that is not in it the gate answers `SchemaNotReady` on every other server, even when the switch there is on, so its subscriptions, commands and buttons stay closed.

Reason (merge review, 2027-01-01): a scope only guards the way in. Handlers behind it still share tables, caches and daily jobs. With `ActivityStats` on for another server the retention tracker and the voice tracker would have stored rows that the daily miss-you job reads without a server filter, so members there would have got private messages with links to our server. The `!dlvs` reply would have listed our channels.

A feature package adds its key only after it has checked every table its handlers write, every job that reads them, every cache it answers from, and every message it sends (`check_current` before each send). For `ActivityStats` that includes `sync_activity_data`, `find_inactive_users` and the member count check in `retention.rs`, and the retention key by user only.

## Decisions made while building

All of these are choices of this package, not instructions.

- Events without a server: private messages go to the four readers that handle them (voice feedback, concierge, brain command, owner control). Interaction events without a server count the same way; the only reader of interaction events drops them, so nobody declares for them. `Ready` carries no server and reaches every gateway subscriber. `CacheReady` is split: home on the home channel, other served servers on the other channel. `GuildReloaded` follows its server.
- An interaction without a server counts as home, as before.
- All retired buttons are `HomeOnly`, including the legacy private message opt-out ids that still run the opt-out. Clicks at home and in private messages pass.
- One loop that serves two feature keys, or a feature and home only commands, is `HomeOnly` until it is split: faq and ticket messages, beginner and duo lanes, voice stats commands.
- Reactions on another server need `Feature(ReactionRoles)`, which is stricter than "active".
- Install and outage handling is keyed on "not home", so active other servers keep their outage and removal tracking.
- Refusal texts for reasons without an own text: not installed or removed gives "Dieser Knopf ist nicht mehr aktiv." on components and the setup text on commands; paused, not entitled and budget reached give "Die KI-Antworten pausieren gerade."; outage, stopped, schema not ready, store unavailable and foreign disabled give "Diese Funktion ist gerade nicht verfügbar.".
- `AlwaysOn` still needs a registered server; without a row the gate answers `NotInstalled`.
- A `Dispatcher` or router without a gate (tests, loopback gateway) serves home only.
- After a deploy, installed other servers get answers where they got silence before: refusals, and the `AlwaysOn` handlers (privacy commands, private message opt-out and opt-in). These act on the person. The count only opt-out aggregate is written only for a deletion confirmed at home.

## Entry points without a scope of their own

- `steam:openid` is a second value of the steam link button and follows the steam link feature.
- Reaction backfill and the timer driven jobs (invite sync, qualified invites, streamer suggestion retry, build publisher, server sync jobs, permission audit, audit log, gateway watchdog, AI transparency) have no subscription or route. Privacy commands and the core user sync are keyed on the person; the sync is called from the gateway handler.

## Remaining uses of `GuildScope`

Live, the allowed set holds home only (`main.rs` passes no extra server). None of these records or answers for another server; making them work per server is feature work of a later wave.

| Place | Use |
|---|---|
| `dispatcher.rs` `new`, `gateway.rs` loopback and `Installs`, `dispatch.rs`, `wiring/mod.rs`, `main.rs`, `mcp.rs` | home id only |
| `adapter.rs` `member_access` | allowed set: refuses access data of other servers to feature code |
| `adapter.rs` voice members, name lookup, guild statistics; `scoped_guild_ids` | allowed set: cache sweeps of features |
| `dl-voice/src/glue.rs`, `dl-activity/src/glue.rs`, `wiring/activity.rs`, `master.rs` status, `wiring/mod.rs` channel lookup | allowed set through `scoped_guild_ids`: feature sweeps over the cache |

## Fields and variants, edge values and readers

| Name | Edge values | Reader |
|---|---|---|
| `Scope` (now `Hash`, `Ord`, `label`, `listens_abroad`) | `HomeOnly`, `BotOwner`: no other-server channel, refused elsewhere. `AlwaysOn`, `Feature`: listen abroad | dispatcher, router, gate, start log |
| `ScopedReceiver::home` | lag is returned unchanged; closed ends the receiver once the other channel is drained | every consumer |
| `ScopedReceiver::home_closed` | false until the home channel reported closed | `recv` |
| `ScopedReceiver::foreign` | none for `HomeOnly`, `BotOwner` and without a gate; set to none after close; lag is logged only | `recv`, `try_recv` |
| `ScopedReceiver::direct_messages` | false: events without a server are skipped; true: delivered | `recv`, `try_recv` |
| `ScopedReceiver::scope`, `stream` | used for the gate question and the lag log | `recv`, `try_recv` |
| `Lanes::home`, `Lanes::foreign` | home takes home and server-less events; foreign takes only served servers | `Dispatcher::route` |
| `Dispatcher::gate`, `InteractionRouter::gate` | none: home only | routing, `admit` |
| `Dispatcher::registrations`, `InteractionRouter::registrations` | empty logs nothing | `log_scope_registrations` |
| `Registration::scope`, `entry` | entry is call, id and source line | start log |
| `Route::scope`, `handler` | a later registration of the same id replaces both, as before | `dispatch`, `admit` |
| `Refusal::reason`, `language` | language German at home and when unknown | `dispatch::refuse` |
| `Surface` | `Command`, `Component` (forms count as component) | `denial_text` |
| `Denials::counts`, `changed` | saturating count; `changed` emptied on each report | `report_denials`, 60 second tick |
| `GuildGate::is_active` | home true; else active, not stopped and foreign enabled | `Dispatcher::serves` |
| `SERVER_READY_FEATURES`, `Snapshot::ready` | empty: every feature scope is refused on other servers with `SchemaNotReady`; home is never checked against it; `AlwaysOn` is not affected | `Snapshot::check` (`check`, `check_current`, `guilds_with`) |
| `GuildGate::language` | German without a row or snapshot | refusal |
| `Shared::gate` | the single instance | router, gateway wiring, privacy home id |
| `PrivacyHandler::home` | the opt-out count is written only when the interaction comes from this id; 0 (private message) never matches | `Action::Confirm` |
| `InviteHealthState::all_invalidated_at`, `guild_invalidated_at` | absent counts as 0; a snapshot started before either mark is refused | `mark_current` |
| `ShardCache::reloaded` | absent counts as 0; the higher of shard and server generation wins | voice snapshot |

## Proof and its limits

Run on merge commit `953060ecd`, which holds the review fixes and `origin/main` at `d22a82bb0`. Everything compiled off this host. `dl-brain` is in the test list because the merge brought changes to it.

| Command (in `rust/`) | Result |
|---|---|
| `cargo fmt --check --all` | exit 0 |
| `cargo-slot clippy --workspace --all-targets -- -D warnings` | exit 0 |
| `cargo-slot test -p dl-discord -p dl-community -p dl-bot -p dl-activity -p dl-bridges -p dl-moderation -p dl-voice -p dl-brain -- --include-ignored` (under `test-db-run`) | exit 0, 21 targets, 2239 passed, 0 failed, 0 ignored |
| the same with `--features <crate>/testing` for the six library crates | exit 0, 21 targets, 2864 passed, 0 failed, 0 ignored |
| `cargo-slot test -p dl-central-db --features testing --test guild_scope_queries` | exit 0, 3 passed, baseline unchanged |
| `python3 .tasks/2026-12-31-mandatory-scope/check_scopes.py` | 197 calls, 197 matched, 213 ids, 0 failures |
| `cargo-slot clippy --workspace --all-targets` with the `testing` features | one `type_complexity` hit in test code that is already on `main` (`coaching_requests.rs`); exit 0 with that one lint allowed |

The run without the `testing` features leaves out the database tests behind them, among them the privacy opt out count. Use the run with the features as proof for those.

Checker output:

```
AlwaysOn: 7
BotOwner: 1
Feature(ActivityStats): 6
Feature(Brain): 2
Feature(ClipStudio): 1
Feature(Coaching): 6
Feature(DmRouterFeedback): 3
Feature(DmRouterIntro): 1
Feature(DmSteamNudge): 2
Feature(DmVoiceFeedback): 3
Feature(Faq): 4
Feature(Feedback): 2
Feature(LeaveSurvey): 3
Feature(Lfg): 17
Feature(LiveDot): 3
Feature(Mentors): 5
Feature(MissYou): 4
Feature(Moderation): 3
Feature(PassiveHelp): 1
Feature(PlaytestInvites): 2
Feature(Pugs): 2
Feature(RankRoles): 2
Feature(RankVoice): 3
Feature(Scrims): 6
Feature(SteamLink): 11
Feature(SurveyPulse): 1
Feature(Tags): 7
Feature(TeamApplications): 1
Feature(Tournaments): 2
Feature(VoiceLanes): 14
Feature(VoiceStatus): 3
HomeOnly: 69
resolved ids: 213, overlaps between scopes: 0
calls: 197, matched: 197, failures: 0
```

The removal of a server is tested through the event handler. No test sends events over a gateway connection, so the other handler checks are verified by reading only. Nothing ran against Discord or the live database.
