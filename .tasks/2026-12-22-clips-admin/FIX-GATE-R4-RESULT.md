# Fix round 3 (FIX-GATE-R4): result

Commits on `clips/admin-dashboard`: `2c5f803f0` (T), `9b690330d` (U), `5a0e9d5a1` (V server), `d47027eee` (V frontend), `09650cdbb` (status wording).
`D` = `service/static/dashboard.html`, `R` = `rust/crates/dl-dashboard/src`.

## Needed in claude-config before the next gate run (not my files)

`tools/sichtpruefung/bots-dashboard-preview.mjs`:

1. Serve `GET /vendor/chart-4.4.6.umd.min.js` from `service/static/vendor/` as `text/javascript`. Without it, `pruefen.mjs bots-dashboard` reports 2 findings (404 on `admin-entwicklung` at 390 and 1440).
2. Add `scrim_defaults` (fixture `/api/scrims/match-requests/defaults`) and `scrim_runtime` (fixture `/api/scrim-runtime-control`) to `PAGE_DATA`. Without them the scrim tab is loaded after the click instead of from the page.

## Class T: no page answer waits for a remote call

Search: `reqwest`, `broker_base`, `.send()`, `names()`, `resolve_with_history` in R.

| Member | State |
|---|---|
| `server_stats.rs` `fetch_public_links` (only remote call reachable from `page_data::load`) | fixed: link read from memory, function removed |
| `public.rs` client built per request | fixed: one `broker_http` client in app state, `/api/server-stats` and guild stats share one cache, a failed refresh keeps the last link |
| `analytics.rs` `resolve_with_history` / `names()` (6 sites) | exempt: API routes only, not reachable from `page_data::load` |
| `oauth.rs`, `names.rs`, `authority.rs`, `operating_config.rs:76`, `insights_sync.rs`, `visual_brain.rs:447` | exempt: not reachable from `page_data::load`. Several build a client per call (observation, not part of this class) |

Tests: `the_page_answer_never_calls_the_broker`, `the_server_link_comes_from_memory_and_survives_a_failed_refresh`, `an_answer_without_a_vanity_code_is_a_known_empty_link_list`. Browser side: `checkServerLink` (unknown, known empty, known link).

## Class U: no external script before or during the first view

Search: `<script src`, `<link`, `@import`, `https://` in the head of D; `\bChart\b` in `service/static`.

| Member | State |
|---|---|
| Chart.js from cdn.jsdelivr.net | fixed: own host (`vendor.rs`, route and agent rule), same bytes (sha384 checked in the test), licence kept, loaded at the first chart, German sentence on failure, next opening tries again |
| `/api/brain/graph-ui.js`, `/api/admin/betriebskonfiguration.js` | exempt: own host, `defer` |

## Class V: a tab is visible only when complete

Rule applied to all tabs: the visible tab stays usable, the pressed button is busy, a status names the target; panel, title, description, `document.title` and active button switch together. Last choice wins (click, hash, back). A tab seen once switches at once and refreshes with values kept. `#tab-loading` is gone.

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

Loading texts found and replaced: "Noch nicht geladen" (5 time stamps), "Lade Kennzahlen…", "Lade…", "Wird geladen…" (brain map summary, heroes, reaction roles, voice history, co-network, KPI, attention), "wird geprüft…" (operating config, brain map).

Exempt: "Ergebnis wird geladen" (match status label), upload progress and "Die Projekte werden neu gezählt…" (answers to a user action), error sentences.

## My own choices (not from the brief)

- Status wording is `Bereich „X“ wird geöffnet`, because "Einstellungen wird geöffnet" is wrong German.
- The overview is always the first paint, with finished sentences for parts not there yet.
- Clicking the already visible tab refreshes it (as before).
- The audit log is not refreshed on revisit once more pages were loaded.
- The settings tab is not re-rendered on revisit.
- Insights keeps values while a refresh runs; a failed refresh clears them as before (existing test contract).
- On a failed chart library a chart re-render shows the sentence and does not retry; the next opening of the tab does.

## Proof

- `node scripts/test_dashboard_ui.cjs`: PASS (includes `checkChartLibrary`, `checkTabGate`, `checkServerLink`; delayed, failing, refused, 401, hanging, two clicks, click back, back and forward, direct and unknown hash, agent and limited member, nothing delivered).
- `dl-dashboard` tests on ionos (`test-db-run`): 218 passed, 0 failed, 2 ignored, plus `static_xss`. `cargo fmt --check` and `clippy --no-deps --lib -D warnings` clean. No Rust change after that run. `clippy --all-targets` fails on findings in code that this branch did not touch.
- T3 preview browser with 2 s delay on every `/api/` answer (preview tool plus a scratchpad proxy that adds the vendor route and the two page data parts):
  - every tab by click at 1280 and 390 px, and by direct hash at both widths plus an unknown hash: one panel shown, no loading text, sideways scroll 0;
  - insights charts have a size after opening their `details`;
  - focus stays on the pressed button (1280) and returns to the menu button (390);
  - chart blocked: sentence in 12 chart areas, drawn on next opening; failing audit: German error text; back during a wait cancels.
  - Screenshots during a wait: `/home/nathanael/.t3/userdata/browser-artifacts/browser-screenshot-127-0-0-1-mxzgsvli-53d772f8.png` (1280), `...-mxzgt0rx-8c2b2a8e.png` (390).
- `domcontentloaded` via `pruefen.mjs bots-dashboard` (no delay), mean of 12 shots: 1144 ms at `61a4833b8`, 830 ms now. The tool covers overview, clips, scrims, brain, betrieb, entwicklung; the other tabs are the same document.

| Tab (390 / 1440, ms) | before | now |
|---|---|---|
| overview | 1485 / 987 | 667 / 793 |
| clips | 832 / 842 | 964 / 1162 |
| scrims | 1202 / 947 | 972 / 523 |
| brain | 1240 / 1526 | 499 / 632 |
| betrieb | 962 / 1374 | 945 / 907 |
| entwicklung | 1036 / 1297 | 718 / 1183 |

## Open

- The two preview tool changes above.
- `scripts/test_operating_config_ui.cjs` not run (needs playwright and Chromium); the settings tab was checked in the preview browser.
- Not merged, not deployed, no gate run.
