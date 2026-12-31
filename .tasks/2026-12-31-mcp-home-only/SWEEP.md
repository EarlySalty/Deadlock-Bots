# Review findings, swept by class

## Class 1: a real Discord route refused because of the path grammar

Pattern: `word()` allows lowercase letters, `-`, `@me`, `@original` and ids. A fixed route segment with any other character is refused before the server rules are asked.

| Member | Decision | State |
| --- | --- | --- |
| `oauth2` (`/oauth2/applications/@me`, in use) | exact word, path on the fixed read list | fixed |
| `widget.json`, `widget.png` under `/guilds/{id}/` | exact words, the server rule still applies | fixed |
| template code in `/guilds/{id}/templates/{code}` | token at this position only, the server rule still applies | fixed |
| reaction emoji, webhook token, invite code | already had their own rule | unchanged |
| interaction token, activity instance id | paths without a server, refused either way | unchanged |

The likely cause of the missed path is that the usage search did not read calls written inside Codex scripts. It was repeated over all stored transcripts, and every method and masked path found is now a test case.

Newly accepted:

- `GET /oauth2/applications/@me`
- `widget.json`, `widget.png` and template codes below our own server (also below our own channels, where Discord has no such route)

Refused with another reason than before, still refused:

- `/oauth2/@me`, `/oauth2/token`, writing `/oauth2/applications/@me`, `/widget.json`: "no server" instead of "bad path"
- `/oauth2/guilds/{foreign}`, `/guilds/{foreign}/widget.json`, `/guilds/{foreign}/templates/{code}`: "foreign server" instead of "bad path"

Still a bad path: `/OAuth2/...`, `/oauth3/...`, `widget.jsonx`, percent encoding, a mixed-case word anywhere else, `/v10/...`, `/api/v10/...`.

## Class 2: texts that promise more than the guard allows

Pattern: text returned by `tools/list`, `initialize` or a refusal that does not match `mcp_guard.rs`.

| Member | State |
| --- | --- |
| `api_call` description in `dl-bot` | rewritten, rules from `mcp_guard::api_call_rules` |
| `api_call` description in `dl-mcp` | rewritten, same function |
| `initialize` instructions in both | rewritten |
| `dl-mcp` module header naming full access | clause removed |
| refusal text for a bad path | now says that only known path forms pass |
| `guild_id` argument of the typed tools in both binaries | every one now says that only our own server is accepted |
| repository docs, skills and scripts | searched, no `api_call` promise outside the two sources |

Accepts and refuses nothing new.

## Class 3: a setting the change stopped reading but still offers

Pattern: a config field or environment variable whose only reader was removed or reduced to a warning in this branch.

| Member | State |
| --- | --- |
| `runtime.start.mcp_guild_id` (`MCP_DEFAULT_GUILD_ID`) | removed from the config, the settings catalog and the home catalog; the live config does not set it |
| `DL_MCP_GUILD_ID` | no longer read, warning removed |
| `mcp_host`, `mcp_port`, `mcp_export_dir`, `mcp_verified_role_id`, `OUR_GUILD_ID` | not changed by this branch |

A config file that still sets `mcp_guild_id` starts: the key is in `RETIRED_KEYS` and the settings page removes it on the next save.

## Class 4: a config key removed from a strict struct

Pattern: `git diff origin/main` lines removed from a `section!` struct. One member, `runtime.start.mcp_guild_id`, now retired. No other key was removed.
