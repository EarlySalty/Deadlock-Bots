# Gate round 8: fix result

Branch `clips/admin-dashboard`, base `47a3b4fec`. New commits, no amend:

| Commit | Content |
|---|---|
| `4302d23d3` | disclosure mark on every `summary`, distinct labels for unknown keys |
| `706763b6c` | 5xx answers: fixed text, one `tracing` error with the cause |
| `33286f8bd` | LOW 4 and 7: saved reaction role answer carries channel and role name |
| follow-up commit | scrim gate 503 logged in the dashboard; `dl-central-db` change of `706763b6c` reverted |

All three blocking findings are fixed. LOW 4 and 7 are fixed, the other LOW findings are left as they are.

## Class 1: server error reaches the caller raw or nobody logs it

Scope: files under `rust/crates/dl-dashboard/src` that the branch changes against `origin/main` (23 files).

Search patterns:

1. error text in a body: `\b(err|error|e)\.to_string\(\)|format!\([^)]*\{(err|error|e)(:\?)?\}`
2. dropped cause: `Err\(_\) =>|map_err\(\|_\|`
3. 5xx constructors: `(err_text|err_json|import_error_json)\(\s*5xx`, `status: 5xx`, `StatusCode::{INTERNAL_SERVER_ERROR,BAD_GATEWAY,SERVICE_UNAVAILABLE,GATEWAY_TIMEOUT}`, bare `50x,` lines

4. wider status search: `\b50[0-4]\b` over the same files, minus the pattern 3 hits
5. cache headers: `CACHE_CONTROL|max-age|immutable|cache-control`

Pattern 3 gives 143 hit lines in the changed files after the fix (definitions and tests included). Pattern 4 adds one real answer, `public.rs:161` (guild stats 503, see below); the other hits are comments, test values and a timeout.

Pattern 5: no error answer leaves with a public cache header. `with_cors` sends `no-store` for non-2xx, `visual_brain.rs` `private, no-store`, `error_page.rs` and the Twitch link page `no-store`. `fonts.rs` and `vendor.rs` set `public` only on the file itself (the unknown font is a bare 404).

### Fixed

| File | Members |
|---|---|
| `public.rs` | patch notes (finding 1: raw `sqlx` text, not logged, cached 120 s; now fixed German text, logged, `no-store`); `with_cors` sends `no-store` for every non-2xx; `fetch_guild_stats` logs its cause once |
| `audit.rs` | bot user id conversion |
| `deadlock.rs` | hero upsert returning no row |
| `survey.rs` | multipart next field, multipart chunk, upload directory, image write (no path in the log, it contains the token) |
| `insights.rs` | unreadable upload logs `error` when the status is 5xx |
| `oauth.rs` | token exchange (credentials missing, unreachable, status, decode, empty token), profile shape, authorised GET (unreachable, status, decode) |
| `visual_brain.rs` | knowledge status, site root (no repo, unreadable, invalid), retrieval (client, status, send, body read, body size, contract, JSON), graph build; unreachable library error arm removed |
| `web.rs` | OAuth state validate, consume and create; stored user invalid; invalid Discord user id (2); OAuth not configured (6); redirect not allowed; rate limit and failed outcome of the Twitch link page; no-show ban lookup; logout; internal reject >= 500; auth misconfigured (3 paths); redirect builder |
| `scrims.rs`, `web.rs` | scrim gate 503 (12 handler arms and the prefilter) goes through `scrim_runtime_refusal`, which logs `error` with the cause. Before, a read error inside the write transaction was not logged anywhere. The central gate and its callers in `dl-community` and `dl-squads` are unchanged |

### Exempt

| Place | Reason |
|---|---|
| `public.rs:161` guild stats 503 | fixed text already, `fetch_guild_stats` logs the cause; the English text is unchanged from before |
| `scrims.rs:1209` `err.to_string()` | goes into `bot.ai_decision_ledger.payload`; no page reads it (`brain.rs` shows aggregates of source, decision, reason) |
| `scrims.rs:100`, other 500s in `scrims.rs`, `server_stats.rs`, `analytics.rs`, `brain.rs`, `clips.rs`, `reaction_roles.rs`, other `deadlock.rs` sites, `web.rs` sites that already had a log, insights import 500 | already log |
| session check page and guard 500s | `session_from_headers` logs |
| `web.rs` SPA 500 | unreachable (`include_str!`) |
| `page_data.rs:76` | timeout warning, not a 5xx answer |
| `visual_brain.rs` `format!` / `to_string()` hits, `public.rs` `format!("{err:?}")`, `insights.rs:1216-1256` | cause strings for the log or for a function result, not a response body |
| extractor rejections, `survey.rs`, `web.rs`, `scrims.rs`, `analytics.rs`, `audit.rs`, `reaction_roles.rs` `map_err(\|_\|)` hits | 4xx |
| `err_text`, `err_json`, `error_page.rs`, `auth.rs`, `TwitchLinkPage::status` | definitions |
| `web.rs` 202 `oauth_not_completed` | not 5xx |

### Outside the branch, not touched

- `operating_config.rs`: 5xx answers without a log (lines 140-230). The error texts it returns are fixed German strings. Not yet in the gate backlog.
- `repo_activity.rs:165` and `dl-stats/src/public.rs:701`: already in `HOOK-BACKLOG`.

`oauth.rs` logs the body of a failed token exchange, as before. An OAuth error answer (RFC 6749 section 5.2) holds an error code and description, no token.

## Class 2: openable sections without a mark

One shared rule in `dashboard.html`: `summary::before` draws a chevron in `currentColor`, right when closed, down when open, `list-style: none` plus the WebKit marker hidden, rotation animated only with `prefers-reduced-motion: no-preference`.

| Members | State |
|---|---|
| 19 static `summary` elements in `dashboard.html` | fixed by the shared rule |
| script-built ones in `dashboard.html` (now lines 6216 and 6620) | fixed |
| `operating-config.js:120` and `:210` | fixed |
| `.brain-map-topic-picker` | fixed |
| `details.directory` | no element uses it; dead CSS removed |

Browser (T3 preview, fixture server): 32 visible summaries over 10 tabs at 390 and 1280 px, all with the mark, no second marker, closed right, open down, no page overflow at 390 px.

One measurement is left as it is: at 1280 px the scrim control "Verwalten" moves left when opened, because its table column grows from 112 to 198 px (auto table layout, vertical position unchanged, not caused by the mark).

## Class 3: constant label merges different entries

Search: every `||`, `??` or ternary fallback with a constant word in `dashboard.html`, `operating-config.js`, `visual-brain.js`.

### Fixed (`unknownLabel(word, key)` keeps the key)

Web survey answers (finding 3: known keys `a1 a2 b1 b2 b3 c1 c2 extra` show the question from the web form, others `Antwort 1` style; a `Map`, so no inherited property is hit), leave survey member name, co-player names, voice channel, reaction role channel and role, team members and missing list, ledger reasons.

### Exempt

| Place | Reason |
|---|---|
| `membership_status` "Mitgliedschaft unklar" | `analytics.rs` produces only `present`, `left`, `banned`, `unknown`, all mapped |
| voice member search button | shows the user id in a `small` below the name |
| audit `displayId` | appends `(ID …)` |
| replacement need "Rolle offen" | the line carries match, team and slot |
| invite source rows (`row.label \|\| …`) | `server_stats.rs` always sets a label; the unnamed personal links are one merged group |
| member and event tables, session and co-player lists | fallback contains the user id |
| login display "Unbekannt", suggestion pill, empty-state texts, chart bucket `unknown`, "Ohne Begründung", "Kein Grund angegeben" | single element, or the source value is empty so there is nothing to tell apart |
| `visual-brain.js` "Dokumente", "Weitere Quellen", "Dokument" | group keys that merge on purpose, or a single hint |
| `operating-config.js` | no constant fallback found |

## Checks

| Check | Result |
|---|---|
| `node scripts/test_dashboard_ui.cjs <jsdom>` | exit 0, all PASS; both new checks were red on the base |
| `node --test service/static/*.test.cjs` | 86 pass, 0 fail |
| `cargo fmt --check --package dl-dashboard --package dl-central-db` | exit 0 |
| `cargo-slot clippy --no-deps -p dl-dashboard -- -D warnings` | exit 0 |
| `test-db-run deadlock_test -- cargo-slot test -p dl-dashboard --features testing -- --include-ignored` | 224 passed, 0 failed, 0 ignored (includes the new patch notes test with a closed pool) |

Ledger: the three round 8 lines were already present in `ledger.jsonl`; none added.

## Open points

1. `dl-central-db` (not changed by this round in the final state): 96 passed, 9 failed, measured on the base of the branch: `core.users` / `core.steam_links` missing in the throwaway DB (6), grant guard count of `20261209120000_clip_studio_rebuild.sql` (1), privacy registry gaps (2).
2. `clippy --all-targets`: 21 `unwrap()` errors in unchanged test code of `insights.rs` and `visual_brain.rs`.
3. Clippy without `--no-deps` fails in unchanged `dl-community/src/team_applications.rs` (`result_large_err`).
4. `operating_config.rs` 5xx without a log (see above).
