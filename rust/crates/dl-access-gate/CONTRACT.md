# Access gate contract (v1)

The access gate runs inside dl-bot on the loopback MCP listener (`127.0.0.1:8890` by default). It answers who a Discord user is right now and whether a connector may run a capability for that user. The wire format is plain JSON over HTTP; `dl-access-gate` holds the same types and a client.

## Rule for every caller

Anything other than an explicit allow is a refusal. An answer counts as an allow only with a 2xx status (the gate sends 200), `allowed = true` and `reason = "allowed"`. A transport error, a timeout, any non-2xx status, an unparsable body (including a missing `allowed` or `reason`), an unknown reason or `allowed = false` is a refusal. An allow then splits by its flags: with `shadow = true` the caller only logs what it would do and does not act; otherwise with `confirm_required = true` it acts only after the user confirms; otherwise it acts. In every acting case an internal result is shown only where `place_ok = true`. `GateClient::verdict` and `AuthorizeResponse::verdict` return exactly this as `Verdict::Refused`, `Verdict::Shadow`, `Verdict::NeedsConfirmation { place_ok }` or `Verdict::Act { place_ok }`, so none of these flags can be dropped. The client never uses an environment proxy.

## Authentication

Every route needs `Authorization: Bearer <token>`. The token is the Infisical secret `DISCORD_ACCESS_GATE_TOKEN`, loaded through dl-bot's private snapshot like the other MCP tokens. The internal MCP token, the public MCP token and the gate token must each be non-empty and pairwise different, whichever of them are set and in whatever order they are loaded; a reused configured token stops dl-bot at start; the secret snapshot treats blank optional credentials as absent. The gate is on only when the secret is set and all six `runtime.start.access_gate_*` keys (see Operating values) are present. A missing secret or a missing key makes dl-bot log a warning and start with the gate off: every route answers `401`. A present key with a value outside its range is not a gate setting but a config error, see Operating values. A missing or wrong token answers `401`; a malformed body answers `400`.

## Operating values

All timings live in `[runtime.start]` of dl-bot's `bot.toml`. dl-core's config validation is the only place that checks ranges; its single source is `dl_core::runtime_config::START_BOUNDS`, and a dl-core test fails when the range or shipped column below drifts from it or from `config/bot.toml`. A present value outside its range, or a decision timeout below the lookup timeout, rejects the whole `bot.toml`: every binary that loads that file refuses to start, not only dl-bot (today dl-bot, dl-web, dl-community-points-sync, dl-knowledge, dl-central-migrate and dl-config-check). Only a missing key switches a function off, as the last column says.

| Key | Range | Shipped value in `config/bot.toml` | Missing key |
|---|---|---|---|
| `access_gate_cache_ttl_ms` | 1000 to 3600000 | 60000 | gate off |
| `access_gate_lookup_timeout_ms` | 100 to 60000 | 5000 | gate off |
| `access_gate_decision_timeout_ms` | 100 to 180000, at least the lookup timeout | 15000 | gate off |
| `access_gate_reload_ms` | 500 to 3600000 | 5000 | gate off |
| `access_gate_purge_every_secs` | 60 to 604800 | 21600 | gate off, no purge |
| `access_gate_retention_days` | 1 to 3650 | 180 | gate off, no purge |
| `mcp_public_facts_cache_secs` | 5 to 3600 | 60 | `public_server_facts` is not listed; `/mcp/public` answers a call with `503` `{"error":"public_facts_unavailable"}` and the internal `/mcp` with a tool error, both before any Discord lookup |
| `mcp_discord_timeout_ms` | 1000 to 120000 | 60000 | every MCP Discord call of dl-bot and dl-mcp fails before any request leaves the process; every tool that needs Discord, `list_threads` included, answers an error and never an empty result, and gate lookups answer `lookup_failed` |

Rollout order, because `StartOptions` rejects unknown keys in every binary that reads the shared `bot.toml`: deploy all of those binaries first, then add the eight keys to the live `bot.toml` and install `access-gate.toml` next to it, then restart dl-bot. A dl-bot started without `mcp_discord_timeout_ms` refuses every internal MCP Discord tool that used to run with a fixed 60 s timeout; without `access-gate.toml` every decision is `access_file_unavailable`.

## Routes

### `POST /gate/v1/access`

Request:

| Field | Type | Notes |
|---|---|---|
| `user_id` | string | Discord user id, required |
| `channel_id` | string | optional guild channel id |

Ids must be canonical positive Discord ids that fit a signed 64-bit integer (no sign, no leading zero, no spaces); anything else and unknown fields answer `400`.

Answer (always HTTP 200 once authenticated and well formed):

| Field | Type | Notes |
|---|---|---|
| `status` | `member`, `not_member`, `lookup_failed` | `lookup_failed` covers a failed member or roles lookup, a channel lookup error other than `403` or `404`, a single lookup over `access_gate_lookup_timeout_ms` and a whole answer over `access_gate_decision_timeout_ms` |
| `member` | bool | true only for `member` |
| `owner` | bool | the configured owner id; also true for `not_member` and `lookup_failed` when the id is the owner's |
| `timed_out` | bool | an active Discord timeout |
| `permissions` | string[] | server-wide permission names; Administrator expands to every name |
| `channel_permissions` | string[] or null | effective names in `channel_id`; null when no channel was given, Discord answers `403` or `404` for it, or it is not a channel of the guild |
| `role_ids` | string[] | the member's role ids |
| `top_role_position` | int | position of the highest role |

For `not_member` and `lookup_failed` every right field except `owner` is empty or false. One answer may take up to three Discord lookups (member, roles, channel), each bounded by `access_gate_lookup_timeout_ms`; the whole answer is bounded by `access_gate_decision_timeout_ms` and answers `lookup_failed` when it runs over. The diagnostic access route uses bounded caches. Authorization re-resolves asker membership and guild roles; no cached positive grant is sufficient.

`channel_permissions` applies Discord's overwrite order and its implicit denies: without `view_channel` the list is empty, and without `send_messages` it also drops `send_tts_messages`, `embed_links`, `attach_files` and `mention_everyone`. A member with an active timeout keeps at most `view_channel` and `read_message_history` there. Administrator expands to every name.

### `POST /gate/v1/authorize`

Request:

| Field | Type | Notes |
|---|---|---|
| `caller` | string | connector name from the access file (`brain`, `discord`, ...); name rule of the access file |
| `origin` | `discord_message`, `discord_interaction`, `none` | where `user_id` came from |
| `user_id` | string | optional; ignored for the decision unless `origin` is a Discord origin, but always validated and stored in the record |
| `channel_id` | string | optional; with `dm = true` it is the DM channel with the asker |
| `dm` | bool | default false |
| `capability` | string | `area.verb`; name rule of the access file |
| `class` | `read`, `write`, `destructive` | |
| `internal` | bool | default false; the result is internal and needs a safe place |
| `target_user_id` | string | optional member the action targets |
| `target_role_id` | string | optional role the action targets |
| `args_hash` | string | 64 lower-case hex characters (SHA-256 of the tool arguments) |
| `args_redacted` | object | optional; must be a JSON object, anything else answers `400`; keys that look secret are replaced, NUL characters are removed from keys and strings, more than 4096 bytes are stored as a size marker |

Unknown fields, a name that breaks the name rule, a malformed `args_hash` and an id that is not canonical (see the access route) are rejected with `400`.

Answer:

| Field | Type | Notes |
|---|---|---|
| `decision_id` | string | 32 lower-case hex characters |
| `allowed` | bool | |
| `reason` | string | see below |
| `confirm_required` | bool | the capability's `confirm`, default true for any class but `read` |
| `shadow` | bool | true when the connector or the capability is in shadow mode or the capability is not in the access file; true for `access_file_unavailable` and `unknown_caller`, the connector's `shadow` for `connector_disabled`; the caller logs instead of acting for real |
| `place_ok` | bool | the result may be shown where it was asked; false whenever `allowed` is false |

`place_ok` is diagnostic for v1; guild channel disclosure is denied. Internal results require a freshly resolved direct-message channel with exactly the asker as recipient. Non-public v1 decisions are forced to shadow because a shared bearer does not establish the asserted delegated identity. Never use the v1 decision for a protected effect.

Decision order: access file, caller, connector enabled, capability mapping, capability enabled, public, identity, fresh guild membership and verified role, explicit owner_only, exact rights, hierarchy, place, record. No implicit administrator or owner grant. A public capability is allowed right there, without identity, membership, timeout, rights or hierarchy checks. A user id counts as identity only with a Discord `origin`. An explicit owner-only mapping still requires verified membership, timeout and hierarchy checks. Both public and non-public decisions go through place and record. Every step shares one deadline of `access_gate_decision_timeout_ms`. When a step before the record runs over, the answer is `lookup_failed` with `confirm_required = true`, `shadow = true` and `place_ok = false`. When the record write of an allow fails or runs over, the answer is `record_unavailable` with `place_ok = false` and the `confirm_required` and `shadow` the decision had (see Record).

### `POST /gate/v1/outcome`

Request: `decision_id` (32 lower-case hex characters), `caller` (the caller of that decision, name rule of the access file), `status` (`ok` or `error`), optional `detail` (NUL characters removed, then cut at 1000 characters; empty means none). Unknown fields or a malformed `decision_id` or `caller` answer `400`. Answer: `{"queued": bool}`, true only after the matching acknowledged outcome commits. Identical retries are idempotent; mismatches, unavailable database or unknown decision return false.

## Reasons

| Reason | Meaning |
|---|---|
| `allowed` | the only allow |
| `access_file_unavailable` | no valid access file has been loaded |
| `unknown_caller` | `caller` is not a connector in the access file |
| `connector_disabled` | the connector is disabled |
| `capability_disabled` | the capability is disabled |
| `no_identity` | no Discord user and the capability is not public |
| `not_member` | the user is not a guild member |
| `lookup_failed` | Discord lookup failed or timed out |
| `timed_out` | the user is timed out and the class is not `read` |
| `owner_only` | only the owner holds the capability |
| `unmapped` | the capability is not in the access file; all callers are refused |
| `missing_right` | no granting permission bit or role |
| `hierarchy` | a target member or role is at or above the asker's highest role, or the target is the owner; a target user who is not a guild member is not ranked and passes |
| `target_lookup_failed` | the target could not be resolved |
| `record_unavailable` | the allow could not be stored before the answer, so it is refused |

`lookup_failed`, `target_lookup_failed`, `record_unavailable` and `access_file_unavailable` can pass on their own. A caller that retries sends a new request and gets a new `decision_id`; the refused decision stays refused.

Callers must treat an unknown reason as a refusal; new reasons may be added.

## Access file

`access-gate.toml` next to dl-bot's operating config (`bot.toml`). Only the gate reads it; it is reloaded within `access_gate_reload_ms` of a change. A malformed, missing or unreadable file invalidates the current policy on reload; decisions then return `access_file_unavailable` until a valid file is loaded. The v1 polling interval still bounds detection, not effect-time revocation. Template: `config/access-gate.toml`.

```toml
schema_version = 1

[connectors.brain]
enabled = true
shadow = true

[areas.moderation]
channels = ["<channel id>"]

[capabilities."discord.moderation.ban"]
area = "moderation"
permissions = ["ban_members"]
roles = ["<role id>"]
owner_only = false
confirm = true
enabled = true
shadow = true
public = false
```

Administrator and owner status do not confer a capability. An explicit owner_only mapping still requires fresh verified membership. Unmapped capabilities are denied for both. A nonempty permission mask requires every named bit, or an explicitly listed role. These legacy shortcuts are not a protected-resource authorization contract. `schema_version` must be 1 and unknown keys are refused. A connector must set both `enabled` and `shadow`. A capability's `shadow` and `enabled` default to true, `owner_only` and `public` to false, and `confirm` to true for any class but `read`. A capability may name only a declared area and known permission names, never `administrator`; a public capability may not be `owner_only` and may not list permissions or roles. Role and channel ids must be canonical positive Discord ids that fit a signed 64-bit integer; names are 1 to 128 characters of `a-z`, `0-9`, `.`, `_` and `-`, the same rule the record table checks.

## Record

Decisions are rows in `bot.access_gate_decisions`. V1 authorize returns a refused proposal (`allowed=false`, `reason=record_unavailable`, `place_ok=false`, `receipt_required=true`) only after its pending audit record commits. A client must POST /gate/v1/receipt with the exact original request and decision_id. That endpoint compares the complete request digest, caller, current policy epoch and original decision deadline; it atomically acknowledges the proposal and returns the final decision. Old clients that do not implement receipts see a refusal. A matching retry within the same deadline is idempotent. A late insert, cancellation or restart does not promote a pending row: pending records stay refused. Acknowledgement proves that a matching receipt was submitted and committed, not that the proposal or final HTTP response was received or that an operation was executed. A caller must fail closed on uncertain final response. V2 authority_issued records are not delivery or execution proof. A process-local admission budget of 1024 slots is shared by pending proposal writes, V2 audit precondition writes, receipt promotion/lookup and outcome attachment. Exhaustion refuses immediately, without waiting for a database connection. Refusals have a separate best-effort queue of 1024 waiting entries plus at most one in-flight writer; full and closed queues reject the audit enqueue (the authorization still refuses). These ceilings bound admitted work, not sustainable request rate or durable refusal coverage during an outage. A V2 authority_issued audit row records a successful audit precondition, not proof that a permit was actually issued. Outcomes are attached only to acknowledged decisions; identical retries are idempotent, conflicts are refused. The legacy queued field is true only after the database write completes. The schema checks decision and receipt invariants. Retention deletes old rows and subject erasure removes both actor and target rows; audit insert serializes with privacy opt-out. Subject export uses a strict column allowlist. New opaque argument JSON is reduced to a presence-only marker before entering the recorder queue or persistent storage; the original exact wire digest still binds the receipt. Outcome details are normalized using the existing NUL-removal and length bound, then stored only as a domain-separated SHA-256 commitment. A matching normalized detail remains idempotent; changed detail is refused. A commitment is not anonymous or an execution proof. Historical raw fields are not mass-deleted: exact known subject references are withheld by the existing privacy erasure, exports project only the presence of a subject reference, and unidentified legacy personal data or commitments require owner/privacy review. Migration 20261126194500 must be deployed only together with the matching minimized writer, after separate owner approval; legacy raw writers fail closed.

## Planned without a break (G0b, confirm click)

An optional `confirmation_id` request field, a nullable `confirmation_id` column and a pending-action table bound to asker, capability and `args_hash`, single use and expiring. Existing callers keep working because the field is optional.
