# Home guild guard

## Goal

The master bot's admin login and all modules act only on the home guild until features are multi-server ready.

Acceptance: an admin of a foreign guild gets no facts from `member_access`, and no event of a foreign guild reaches a subscriber. Direct messages still do.

Out of scope: per-server registry, tables, dashboard or settings UI.

## Cause

- Mechanism: `member_access(None)` OR-ed `administrator` over all cached guilds, so dashboard login granted full access. Gateway and `Dispatcher` had no guild filter. Fallbacks took the first cached guild, jobs iterated all.
- Why possible: single-guild assumption without a central guild concept, while the app is public with Administrator as default install.
- Why unnoticed: the bot sits in one guild, no test used two guilds, a foreign install left no log line.
- Same pattern: broker fallbacks, voice and activity cache glue, voice state backfill, channel info, MCP guild resolution. All routed through `GuildScope` now.

## Change

- `GuildScope { home, allowed }`, built in `main.rs` from `OUR_GUILD_ID` / `MAIN_GUILD_ID`, default `community::GUILD`. Home is the only member.
- Enforced in the adapter (access, fallbacks, iteration), in every `Dispatcher::publish_*` and at gateway handler entry (core user sync, interactions, reactions, invites, voice cache, member chunks).
- New warning when a foreign guild connects.

## Choices made by the worker

- A foreign interaction is ignored without a reply.
- `member_access` with an explicit foreign guild returns "not found" instead of an error.
- `!master status` keeps the raw guild count, so a foreign install stays visible. Its user count covers allowed guilds only.
- `channel_info` with an explicit guild id answers as before.
- The bot-hosted MCP server now defaults to the home guild when `MCP_DEFAULT_GUILD_ID` is unset.

## Open points

- `dl-mcp` (standalone) has no home default; with two guilds it asks for `guild_id` unless `DL_MCP_GUILD_ID` is set.
- Token-protected internal APIs (broker, MCP) still accept an explicit foreign guild or channel id for reads and writes.
- Database-driven jobs are not filtered by guild. The gateway no longer writes foreign rows.
- Command sync with a global scope would publish commands to every guild.
- Many modules hold their own home guild literal next to the configured id.
- `auth_guild_ids` is parsed but unused.
- Gateway handler guards have no direct test.

## Second guild in use today

None found. No feature was cut off.
