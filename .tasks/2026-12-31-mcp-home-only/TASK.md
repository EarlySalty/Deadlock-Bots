# MCP tools reach only our own server

## Goal

The bot can sit on more than one server. The MCP tools (`dl-bot` MCP module and the standalone `dl-mcp` binary) reach only our own server. Both use the same guard, `dl_discord::mcp_guard`.

## Rules the guard enforces

- The default server is our own. It no longer comes from the gateway cache, from `MCP_DEFAULT_GUILD_ID` or from `DL_MCP_GUILD_ID`. The setting `runtime.start.mcp_guild_id` is removed, also from the settings page, and `DL_MCP_GUILD_ID` is no longer read. A given `guild_id` that is not ours is refused, not replaced.
- Typed tools resolve a given channel before they act on it.
- `api_call` accepts a closed path grammar only: canonical ids, lowercase words, the route words `oauth2`, `widget.json` and `widget.png`, `@me`, `@original`, webhook tokens, invite codes, server template codes and one reaction emoji. Percent encoding (except the emoji), dot and empty segments, query strings in the path, absolute URLs, version prefixes and capital letters are refused. The path sent to Discord is rebuilt from the checked segments.
- Every server id after `guilds` must be ours. Channel, webhook and invite targets are resolved first. A lookup that fails refuses the call.
- Query and body: every key that names a server must be ours, every key that names a channel, thread or category is resolved.
- Private messages go only to members of our server, also for an existing private channel. Group messages are refused.
- `/users/@me/guilds` returns our server only.
- Paths without a server run only from the fixed list below. Everything else without a server is refused, including writes to global commands and application settings.

`mcp/public.rs` already asks Discord for the channel and requires our server, and `mcp/self_invite.rs` reads our own database rows with our server id. Both are unchanged.

## Fixed list and its source

Collected before the change, the transcript row redone after review over every stored transcript.

| Source | Result |
| --- | --- |
| This repository: skills, scripts, hooks, docs | no `api_call` path named |
| `claude-config`, personal skills | no `api_call` path named |
| Other repositories under `repos` | one consumer, it uses `/mcp/public` only |
| Bot journal, last 14 days, MCP lines | only `/channels/{id}/messages` and `/channels/{id}/messages/{id}` |
| Agent transcripts, all stored Claude, Codex and Gemini files: direct `api_call` calls and calls written inside Codex scripts, method and masked path only | table below (no hit in the Gemini files) |

All calls found were `GET`. None carried a query string in the path, percent encoding, a version prefix or an absolute URL. Query keys seen: `limit`, `before`, `around`, `with_counts`. Paths built in a script from a fixed prefix and an id were resolved by reading the call. Calls written by hand over HTTP would not show up in this search.

| Path in use | How it passes now |
| --- | --- |
| `/applications/@me` | fixed list |
| `/oauth2/applications/@me` | fixed list |
| `/applications/{id}/commands` | fixed list |
| `/applications/{id}/emojis` | fixed list |
| `/users/@me` | fixed list |
| `/users/@me/guilds` | allowed, cut to our server |
| `/applications/{id}/guilds/{id}/commands` | our server in the path |
| `/guilds/{id}/roles`, `/emojis`, `/members/{id}`, `/members/@me` | our server in the path |
| `/channels/{id}`, `/channels/{id}/messages`, `/messages/{id}`, `/threads/archived/public`, `/threads/archived/private` | channel resolved first |

Reading paths that were not found in use (for example `/users/{id}`, `/gateway`, `/voice/regions`, a single global command) are refused. A new need means one more line in `FIXED_READ_PATHS`; a route word with a character outside lowercase letters and `-` also needs a line in `IRREGULAR_ROUTE_WORDS`. Every row of the table is a case in `home_calls_pass_with_the_validated_path`.

## Values and who reads them

| Field or variant | Edge values | Read by |
| --- | --- | --- |
| `McpState.home` | built-in id, replaced by the id from `with_public_source`; 0 refuses everything | `tools_call`, typed tools, `authorize` |
| `AppState.home` (`dl-mcp`) | `OUR_GUILD_ID`, then `MAIN_GUILD_ID`, else built-in id | same |
| `AppState.discord_api` | Discord v10 URL; a test points it at a mock | `discord_call` |
| argument `guild_id` | missing, null, empty: ours; our id as text or number: ours; anything else: refused | `tools_call` |
| argument `channel_id` | canonical id text only | `channel_call` |
| `Cleared.path`, `Cleared.query` | rebuilt path; server list gets `after` and `limit` | both `api_call` tools |
| `Cleared.only_server` | set for the server list only | `Cleared::answer` |
| `Refusal` | `Method`, `Path`, `ForeignServer`, `ForeignTarget`, `Unresolved`, `NoServer`, `Recipient`, `Value` | tool error text |
| `Call.method` | exactly `GET`, `POST`, `PUT`, `PATCH`, `DELETE` in capitals; callers upper case it first | `classify` |
| `Call.path` | with or without leading slash; anything outside the grammar is refused | `parse_path` |
| `Call.query` | may be empty; only keys naming a server or a channel are checked | `reference` |
| `Call.body` | missing, object or array; any other JSON value is refused | `body_references` |
| `Check::PathChannel` | channel from the path; server channel must be ours, a private one needs members of ours only | `verify` |
| `Check::ServerChannel` | channel named in query or body; a private channel is refused | `verify` |
| `Check::Webhook`, `Check::Invite` | unknown or without server is refused | `verify` |
| `Check::Member` | recipient of a new private channel; not a member or lookup failure is refused | `verify` |
| `Plan.parts`, `Plan.checks` | checked path segments; checks are deduplicated and may be empty | `authorize` |
| `Plan.server_list` | true only for reading `/users/@me/guilds` | `authorize` |

## Notes

- The `api_call` tool description comes with the rules from `mcp_guard::api_call_rules`, which lists the fixed paths from the same constant the guard reads.

- `dl-mcp` was not a workspace member and had never been checked by the workspace gates. It is one now; one standard library call above the declared Rust version was replaced. No service on this host runs it.
- The `dl-mcp` source was formatted in its own commit so the change stays readable.
- Ends the earlier low finding about `dl-mcp` naming all servers when it could not pick one.
- The guard has to read the recipient of a private channel request. The existing DM gate contract test allows that field only in `dm_gate.rs`, so the body builder and the reader live there and the gate itself uses the builder. This is one file outside the planned set.
- `api_call` could already open and write private channels before this change and does not ask the DM opt-out gate. This change limits the recipients to members of our server and leaves the rest as it was.

## Proof

- `rustfmt --check` on the changed source files: clean.
- `cargo-slot clippy --workspace --all-targets -- -D warnings`: passed.
- Tests of `dl-discord`, `dl-mcp` and `dl-bot` with `--include-ignored`: 844 passed, 0 failed.
- `dl-central-db` `guild_scope_queries` with feature `testing`: 3 passed. No query added or moved, baseline unchanged.

## Found on the way

`http_client_limits` was red on main since the P3 split: the scan only knew inline test modules and flagged `wiring/tests.rs`. It now follows `#[cfg(test)] mod name;` into its own file. The P3 and P4a runs did not include dl-core tests; package checks run the source scans of dl-core from now on.
