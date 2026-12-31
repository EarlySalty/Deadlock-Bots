# Review findings, swept by class

Paths are below `rust/`. None of the three could happen live: `foreign_enabled` is false.

## 1. One server's gateway event resets state of another server

Pattern: a per server handler in `gateway.rs` changes state that is not keyed by that server. Introduced by letting active other servers through handlers that only home reached before.

| Member | State |
|---|---|
| `guild_delete` cleared the invite baselines of every server (`invalidate_all`) | fixed: `InviteSnapshotHealth::invalidate(guild)` |
| `guild_delete` bumped the voice generation of the whole shard and cleared all voice observations (`voice_cache.rs` `guild_unavailable`). Not in the review | fixed: generation and observations are kept per server |

Checked, already keyed by server or person: `member_chunks.forget` and `begin`, voice `guild_loaded` and `observe_voice`, invite `on_invite_create`, `on_invite_delete`, `on_join`, `installs`, `core_user_sync`, reaction roles. `ready`, `resume` and `shard_stage_update` concern the whole connection and still reset everything.

Seen and left: `cache_ready` primes invite baselines in cache order, so with many active other servers home can be primed later at start. No state of home is reset.

What is new:

- Losing a server drops only that server's baseline, home included: a home outage no longer clears the baseline of another server.
- A snapshot started before the removal is still refused for that server, and `invalidate_all` still refuses all of them.
- For home alone the result is the same as before: baseline gone, voice generation higher, observations gone.

Edges tested: foreign outage, foreign removal and home outage through `Handler::guild_gone` with primed baselines (`gateway_install_tests.rs`); snapshot in flight (`invite_tracker.rs`); voice evidence of the other server unchanged, the lost server comes back with a higher generation, a disconnect still moves all (`voice_cache.rs`).

## 2. The checker compared the source text of an id, not the id

Pattern: a row of `SCOPES.md` whose identifier is a constant, a variable or a `format!` was never checked against the real value.

Members: every such row, among them the voice lane, concierge, Steam panel, coaching, supporter, retired button and Steam sync command registrations. Fixed in `check_scopes.py`: every id is resolved and compared with the list "Resolved ids" (213 entries).

What the check now refuses:

- an id, prefix or command name that is new, gone or under another scope,
- an id it cannot resolve (a chained or computed loop, a rebound loop variable, an ambiguous constant),
- one id under two scopes,
- a prefix of one scope that matches an id or prefix of another without a row under "Allowed overlaps" (none today),
- a registration called by path (`InteractionRouter::on_prefix(...)`).

Edges tested by changing the code, running the check (exit 1 each time) and restoring it: `coach_admin_new` added to the voice lane list; `s` added to the coaching prefixes; `nudge_close` renamed to `n`; a `.chain()` loop in the retired buttons; a call by path.

Limit: the check reads source text. A new shape of registration fails it instead of passing silently, and then the script has to learn that shape.

## 3. An `AlwaysOn` handler writes a row keyed by the server it was used on

Members: the seven `AlwaysOn` rows of `SCOPES.md`. There is no `AlwaysOn` subscriber.

| Handler | State |
|---|---|
| `privacy:confirm` wrote the opt out count under the server of the click | fixed: written only for a confirmation at home |
| `datenschutz`, `datenschutz-optin`, `privacy:export`, the three private message opt out routes | checked: keyed by person only |

What is refused now: a confirmation on another server is not counted anywhere. The deletion itself runs as before. A later confirmation at home by the same person finds nothing left to delete and is not counted either. A private message confirmation is not counted, as before.

Edges tested: home confirmation twice counts once; a confirmation on another server and one without a server delete and count nothing (`privacy_ui.rs`).
