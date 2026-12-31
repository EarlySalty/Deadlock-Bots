# Guild gate core (P4a)

Branch `feat/multi-server-guild-gate`. Nothing here is deployed. `foreign_enabled` stays false, and home behaves as before.

## What is in the branch

- `dl-discord/src/guild_gate.rs`: `GuildGate` with `check`, `check_cleanup`, `guilds_with`, `refresh`, `reload`. An immutable snapshot is swapped as a whole; a check never waits for the database. Home is answered by the program. Every other server is closed until a load succeeds, and closed again when a load fails.
- Refresh: `NOTIFY` listener of `dl-guild-settings`, reload of the named server, full load every 60 seconds and after a reconnect. The switches of the clip studio and the patch notes send no notice, so their answer from the snapshot is marked `provisional`; before anything is sent or written for them, a caller asks `check_current`, which reads the server again from the database and refuses when it cannot.
- Start check: program home, `core.home_guild_id()` and the `is_home` row must agree, and the live application accepts only the built-in home. Otherwise other servers are closed, an error is logged and home goes on. A test instance has its own application and its own home.
- `dl-discord/src/gateway.rs`: arrival, outage and removal from the gateway events; reconcile at ready, on resume and every 6 hours. A server counts as gone only when Discord answers 403 or 404 with code 10004 or 50001.
- `dl-guild-settings`: `store::update` refuses a server that is being deleted, a removal closes the waiting jobs of that server, a person who has erased their data or opted out is never stored as owner, installer or editor, the cache publishes its signals, the fallback of `multi_server` to off is logged once.
- Start in `dl-bot`, with one log line about the state of the gate.

## Who asks the gate

Only `guilds_with` calls `check`, and nothing calls `check_current` yet. The event handler does not ask the gate in this package: member records, invite snapshots, member chunks and reactions stay behind `GuildScope`, so only home gets them. The mandatory `Scope` for subscriptions and handlers is the next package.

## Fields and variants, edge values and readers

| Name | Edge values | Reader |
|---|---|---|
| `Scope` | `HomeOnly`, `BotOwner`: denied on every other server. `AlwaysOn`: ignores setup, outage, stop, pause and the global flag. `Feature`: all rules | `Snapshot::check` |
| `Denied` | `NotInstalled` no row; `SetupIncomplete` pending setup; `Removed` removed, deleting, deletion requested or unknown status; `Paused` Brain only; `StoreUnavailable` never loaded, load failed or home not accepted; `SchemaNotReady`, `NotEntitled`, `BudgetReached` have no source yet | callers from the next package on |
| `GuildContext` | home: active, German, revision 0. Other: revision of the switch for a feature, else of the server settings (0 without a row); language English only for `en`; `provisional` true only for another server's clip studio or patch notes answer from the snapshot, false for home, for `check_cleanup` (it does not depend on the switch) and after `check_current` | none yet |
| `GateError` | id above `i64::MAX`, load slower than the acquire limit of the database pool, store error | `follow`, `refresh_logged` |
| `Signal::Changed` | with server id: reload that server; without one (global row, unreadable payload): full load; negative id: ignored until the 60 second load | `GuildGate::follow` |
| `Signal::Resync` | listener connected or reconnected: full load (a lost listener is covered by the 60 second load) | `GuildGate::follow` |
| `gate_state::Server` | `unavailable`, `paused`, `stopped`, `deletion_requested` false or true; `language` empty | gate snapshot, reconcile, start log line |
| `gate_state::FeatureSwitch` | missing row means off; patch notes count as on only with `sender = 'master_bot'` | gate snapshot |
| `GateState::home_rows` | none, the home id, another id | start check |
| `GateState::multi_server` | missing or unreadable means off | gate snapshot |
| `GateState::unknown_features` | logged once per new key, treated as off | gate log |
| `State::multi_server_off` | set on fallback, cleared by the next good read | `SettingsCache::multi_server` log |
| `Membership` | `Member` keeps the row, `Gone` removes, `Uncertain` marks unavailable | `Installs::left` |

## Proof and its limits

Workspace clippy, all tests of `dl-discord`, `dl-guild-settings` and `dl-bot` including ignored ones, and the query guard of `dl-central-db` run against throwaway databases. No test sends gateway events through the event handler, and the branch of the reconcile that reads the gateway cache has no test; both are checked by reading only. Nothing ran against Discord or the live database.

## Removal

`observe_removed` suppresses the pending rows of the server in `bot.action_outbox`, in the same transaction and only when the state really changes. It changes no setting, so a server that returns has what it had. The patch notes switch stays as the admin left it; while the server is removed the gate answers `Removed`, and the master bot sender of a later package has to ask the gate before it queues or sends. That sender also has to decide which patches published during the absence it skips. Handed on, because these have their own dispatchers: `patchnotes.guild_dispatch` rows, `bot.notification_queue`, `bot.brain_dm_origin`, the team application status messages (home only). `core.guild_job_runs` has no writer yet.

## Decisions made while building

- `AlwaysOn` on another server is also allowed while setup is pending and on a stopped server, because the privacy commands use it. Every command with that scope answers there; the next package has to assign it with this in mind.
- A feature on the global stop list answers `SwitchedOff`.
- A rejected home answers `StoreUnavailable` for every other server.
- The reconcile takes presence from the REST list and the gateway cache, absence only from a complete REST list plus a second request per server.
