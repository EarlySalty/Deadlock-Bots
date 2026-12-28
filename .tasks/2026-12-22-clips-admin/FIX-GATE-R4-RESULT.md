# Fix round 3 (FIX-GATE-R4): result

Commits on `clips/admin-dashboard`: `2c5f803f0` (T), `9b690330d` (U), `5a0e9d5a1` (V server), `d47027eee` (V frontend), `09650cdbb` (status wording), `bc1a0d8f1` (Chart.js path), `593181283` (knowledge area sentences).
`D` = `service/static/dashboard.html`, `R` = `rust/crates/dl-dashboard/src`. Line numbers are those of `593181283`.

## Needed in claude-config before the next gate run (not my files)

`tools/sichtpruefung/bots-dashboard-preview.mjs`:

1. Serve `GET /assets/chart-4.4.6.umd.min.js` from `service/static/vendor/chart-4.4.6.umd.min.js` as `text/javascript`. Without it `pruefen.mjs bots-dashboard` reports 2 findings (404 on `admin-entwicklung` at 390 and 1440).
2. Add `scrim_defaults` (fixture `/api/scrims/match-requests/defaults`) and `scrim_runtime` (fixture `/api/scrim-runtime-control`) to `PAGE_DATA`. Without them the scrim tab is loaded after the click instead of from the page.

## Found during verification: the admin proxy swallows `/vendor/*`

The first version served Chart.js from `/vendor/`. Fixed in `bc1a0d8f1` (path is now `/assets/`).

- Mechanism: Caddy on the admin host imports `common_probe_blockers` (`/etc/caddy/snippets/security.caddy:57`), which answers `/vendor/*` with its own 404 before the request reaches the dashboard. Charts would never have loaded live.
- Why possible: the block list lives in the proxy config, outside this repository.
- Why nobody noticed: tests, preview tool and my proxy all talk to the app without Caddy.
- Live check of the new path (read only, 2026-12-23): `GET /assets/chart-4.4.6.umd.min.js` on the admin host answers 404 with `via: 1.1 Caddy` and an empty body, so it reaches the app (not deployed yet). `GET /vendor/…` answers Caddy's own `Not Found` without `via`. `ddc-admin.caddy` has no matcher for `/assets`, and no other route in `rust/crates` uses that prefix.
- Twins: the new test `no_route_sits_behind_a_prefix_the_proxy_answers_itself` checks every route in `AGENT_RULES` against that list. The list in the test is a copy and can drift from the snippet. `tailscale-internal.caddy` carries its own `/vendor/vis-network` exception for another service.

## Class T: no page answer waits for a remote call

Search: `reqwest`, `broker_base`, `.send()`, `names()`, `resolve_with_history` in R. 2 members fixed.

| Hit | State |
|---|---|
| `server_stats.rs` `fetch_public_links`, the only remote call reachable from `page_data::load` | fixed: link read from memory, function removed |
| `public.rs` client built per request | fixed: one `broker_http` client in app state, `/api/server-stats` and guild stats share one cache, a failed refresh keeps the last link |
| `analytics.rs` `resolve_with_history` / `names()` | exempt: API routes only |
| `authority.rs:116` member lookup | exempt: used by `own_login_complete` (`web.rs:1155`) and through `lookup_role_strings` by `consume_result` and `discord_session_impl`; a member's session check only reads the database |
| `dl-webcore/src/agent_access.rs` `AgentIssuer::post` | exempt: authentication of agent sessions. The guard validates every agent request at the issuer, also the page request, before `page_data::load`. Untouched by this branch; members are not affected |
| `oauth.rs`, `names.rs`, `config.rs` | exempt: not reachable from the page answer |
| `operating_config.rs`, `insights_sync.rs`, `visual_brain.rs` | exempt: not reachable from the page answer (see follow-up under Open) |

Tests: `the_page_answer_never_calls_the_broker`, `the_server_link_comes_from_memory_and_survives_a_failed_refresh`, `an_answer_without_a_vanity_code_is_a_known_empty_link_list`. Browser side: `checkServerLink` (unknown, known empty, known link).

## Class U: no external script before or during the first view

Search: `<script src`, `<link`, `@import`, `https://` in the head of D; `\bChart\b` in `service/static`. 1 member fixed.

| Hit | State |
|---|---|
| Chart.js from cdn.jsdelivr.net | fixed: own host (`vendor.rs`, route and agent rule), same bytes (sha384 checked in the test), licence kept, loaded at the first chart, German sentence on failure, next opening tries again |
| `/api/brain/graph-ui.js`, `/api/admin/betriebskonfiguration.js` | exempt: own host, `defer` |
| `service/static/activity_stats.html:9` Chart.js 4.4.0 from jsdelivr with SRI | exempt: not this dashboard, served by crate `dl-stats` |

## Class V: a tab is visible only when complete

Search: `startLoads`, `activate(`, `firstLoads`, `tab-loading`, `geladen`, `geprüft…` in D, `visual-brain.js`, `operating-config.js`. Members: 10 tab branches and 16 loading places.

Rule for all tabs: the visible tab stays usable, the pressed button is busy, a status names the target; panel, title, description, `document.title` and active button switch together. Last choice wins (click, hash, back). A tab seen once switches at once and refreshes with values kept.

| Tab | First view from | Failure |
|---|---|---|
| overview | page data, finished sentences for missing parts | named "Nicht geprüft" |
| clips | page data, no refetch at start | loader error text |
| scrims | page data (`scrims`, `scrim_defaults`, `scrim_runtime`), else switch after load | error text |
| brain | page data, else switch after load; knowledge map does not hold the tab | error text |
| insights | switch after insights, server stats, retention, leave surveys, charts | error text |
| activity | switch after voice history, co-network, server stats | error text |
| deadlock | switch after heroes and reaction roles | error text, never "keine Einträge" |
| audit | switch after audit log | error text |
| entwicklung | switch after repo activity | error text |
| betrieb | switch after Discord settings; Steam settings do not hold the tab | error text |

The 16 loading places, all fixed: `#tab-loading`; "Noch nicht geladen" on 5 time stamps; "Lade Kennzahlen…"; "Lade…"; heroes; reaction roles; voice history; co-network; knowledge overview status; server figures summary; knowledge map status; operating config count line.

Side areas that load after the tab shows carry a finished sentence: knowledge summary, game knowledge, source state, knowledge map, Steam settings.

Exempt hits:

| Hit | Reason |
|---|---|
| D:3477 "Eingeladen von", D:8797 field label | column and field names |
| D:5239 "Spieler werden eingeladen", D:5243 "Ergebnis wird geladen" | match states from the data |
| D:7870 "geladenen Einträgen" | count of what is shown |
| D:8249 image alt text | description of an image |
| D:8647, D:8681 "Die Projekte werden neu gezählt…", D:9693 upload progress | answer to a user action, values stay |
| D:3652, D:4743 to 9155, D:9861 to 9932, `visual-brain.js:757`, `operating-config.js:258-261` | error sentences |
| D:9938 to 10030 | the tab gate itself |
| D:6757 "Mitglieder werden gesucht…", D:8614 "Wird gezählt…", `visual-brain.js:240` "Das Wissen wird durchsucht …" | answer to a user action |
| D:3582, D:5760, D:6411, `operating-config.js:112` | button label and input placeholders |
| D:4363 | sign-in redirect error |

## My own choices (not from the brief)

- Status wording is `Bereich „X“ wird geöffnet`, because "Einstellungen wird geöffnet" is wrong German.
- The overview is always the first paint, with finished sentences for parts not there yet.
- Clicking the already visible tab refreshes it (as before).
- The audit log is not refreshed on revisit once more pages were loaded.
- The settings tab is not re-rendered on revisit.
- Insights keeps values while a refresh runs; a failed refresh clears them as before (existing test contract).
- A failed chart library shows the sentence on re-render and does not retry; the next opening of the tab does.
- The library is served under `/assets/`.

## Proof

- `node scripts/test_dashboard_ui.cjs`: PASS. Covers T (browser side), U, V: delayed, failing, refused, 401, hanging, two clicks, click back, back and forward, direct and unknown hash, agent and limited member, nothing delivered.
- `dl-dashboard` tests on ionos at `593181283` (`test-db-run`): 219 passed, 0 failed, 2 ignored, plus 1 in `static_xss`. `cargo fmt --check` and `clippy --no-deps --lib -D warnings` clean. `clippy --all-targets` fails on findings in code this branch did not touch.
- T3 preview browser, 2 s delay on every `/api/` answer (preview tool plus a scratchpad proxy that adds the chart file and the two page data parts): every tab by click and by direct hash at 1280 and 390 px plus an unknown hash. One panel shown, no loading text, sideways scroll 0. Focus stays on the pressed button (1280) and returns to the menu button (390). Insights charts have a size after opening their `details`. Chart blocked: sentence in 12 chart areas, drawn on next opening. Failing audit: German error text. Back during a wait cancels.
- Screenshots in `/home/nathanael/.t3/userdata/browser-artifacts/`, each name `browser-screenshot-127-0-0-1-<id>.png`:

| Run | during the wait | after |
|---|---|---|
| click 1280 | `mxzi73sx-1851c079` | `mxzhtqgr-4a574751`, `mxzhud82-e212c4c9` |
| click 390 | `mxzi7tlu-79164990` | `mxzhewrq-ed4170e8` |
| hash 1280 | `mxzi7g73-0c8394b3` | `mxzhmncx-8113f44c`, `mxzhn53a-8bc8df74`, `mxzhr9bf-dc134a1e` |
| hash 390 | `mxzi856n-24cc683a` | `mxzhs8dr-518f0ce7`, `mxzhszxp-abca5865` |

  Each "during" shot shows all ten tabs, taken on `593181283` with the data requests held. The hash 1280 "after" grid shows a chart and a settings error: ten frames shared six browser connections and the requests waited over 15 s and 30 s. Single loads of `#entwicklung` and `#betrieb` (the last two shots in that cell) are clean.

### `domcontentloaded`

`pruefen.mjs bots-dashboard`, no delay, 3 runs per side, 36 shots per side. Before is `61a4833b8`, now is this branch.

| | before | now |
|---|---|---|
| mean, ms | 1170 | 972 |
| median, ms | 1168 | 892 |

| Tab, median ms (390 / 1440) | before | now |
|---|---|---|
| overview | 1114 / 1274 | 896 / 912 |
| clips | 1205 / 1253 | 1346 / 1244 |
| scrims | 1354 / 1134 | 1176 / 729 |
| brain | 1123 / 1078 | 913 / 886 |
| betrieb | 1210 / 885 | 843 / 888 |
| entwicklung | 898 / 1311 | 860 / 765 |

Single shots scatter between about 680 and 1650 ms. Clips shows no gain. The tool covers these six tabs; the others are the same document. The "now" runs had the 404 for the chart file on `entwicklung` (change 1 above).

## Open

- The two preview tool changes above.
- Still open from the `/vendor` finding: no test or preview goes through the admin proxy, and the block list in the Rust test is a copy. claude-config would need a check that requests the dashboard's routes through Caddy, or compares them with `common_probe_blockers`.
- Follow-up outside this package: `operating_config.rs:76`, `operating_config.rs:243` (`SteamBotClient::new`) and `visual_brain.rs:447` build an HTTP client per API request. Older than this branch.
- A settings script slower than 30 s leaves the error sentence above content that loads later. Older than this branch.
- Some error sentences append the server's message.
- `scripts/test_operating_config_ui.cjs` not run: it launches its own Chromium, and the browser rule allows no other browser without approval. `operating-config.js` changed in this round (one sentence, and `loadOperatingConfig` resolves once the Discord part is there); the tab was checked in the preview browser.
- Not merged, not deployed, no gate run.
