# Admin dashboard: fix brief for gate round 3 (BLOCK on 61a4833b8)

Full verdict: `GATE-R4-FINDINGS.md`. Classes A to S (earlier `FIX-GATE-*.md`, `SWEEP-*.md`) stay fixed, except the allowance in `FIX-GATE-R3.md` that a tab may open on the shared loading text: that allowance is withdrawn.
`D` = `service/static/dashboard.html`, `R` = `rust/crates/dl-dashboard/src`.

## Classes

| ID | Rule | Search | Known sites |
|---|---|---|---|
| T | No page answer waits for a remote call. Everything reachable from `page_data::load` reads the database or memory only. Database figures are never lost because a remote service is slow. | `reqwest`, `broker_base`, `.send()`, `names()`, `resolve_with_history` in every function reachable from `page_data::load` | `page_data.rs:19`, `server_stats.rs:217, 653` |
| U | No external script stands before or delays the first view. | `<script src`, `<link`, `@import`, `https://` in the head of `D`; `\bChart\b` in all of `service/static` | `D:7`, `createDashboardChart` (`D:3578`) |
| V | No tab is ever shown as an empty shell. A tab becomes visible only when its first view is complete, or complete with its German error text. Covers all 10 branches of `startLoads()`, by click, by hash, by back button, and every loading text inside the panels. | `startLoads`, `activate(`, `firstLoads`, `tab-loading`, `geladen`, `geprüft…` in `D`, `visual-brain.js`, `operating-config.js` | `D:2615`, `D:9735 ff.`, old sites in #10 |

## Decided direction

**T.** Split the figures from the server link. The page gets the figures plus the link only if it is already in memory. `/api/server-stats` returns the figures and the link from one cache in the app state; reuse the existing guild-stats cache pattern (`public.rs`, `guild_stats_cached`) instead of building a second client. A failed refresh keeps the last known link. No request builds a new HTTP client. If the delivered figures carry no link, opening the insights tab must still get it: absence of the link in the start data means "not known yet", never "Kein Link bekannt".

**U.** Chart.js 4.4.6 is served from our own host like the fonts (`fonts.rs` is the pattern, same cache headers, same bytes as today's integrity hash, licence kept), and it is loaded only when the first chart is about to be drawn, in the way `visual-brain.js` loads its graph library. Not in the head and not with `defer`, because deferred scripts still delay `domcontentloaded`. If it fails to load, the chart area shows one German sentence, the rest of the tab works, and the next opening tries again. Check the route rules and the agent rules for the new path.

**V.**
1. `scrims` and `brain`: their overview data is already in `PAGE_DATA`. Render the first view from it. Add what is missing for a complete first view if it is a plain database read (`scrims` match-request defaults and runtime control). Rights stay those of the API routes.
2. All other tabs, and any part that is not in the page: the view shown before stays in place, fully usable, until the new tab is complete, then both switch at once (panel, title, description, `document.title`, active button). Meanwhile the pressed button shows it is busy (`aria-busy`, small spinner) and a polite status names the tab ("Insights wird geöffnet"). No empty panel, no `#tab-loading` block; remove it.
3. Directly opened hash: the delivered start view is shown and usable until the target is complete, same switch.
4. Last choice wins: a click on another tab during the wait cancels the first switch; a click back on the visible tab cancels it too. Back button and hash follow the same path. A tab that was complete once switches at once and refreshes in the background with its values kept.
5. The wait ends with the existing request limit; then the tab opens with its error text. Slow side parts (brain map, Steam settings) do not hold a tab whose main content is ready, but their own area must then carry a finished sentence, not a bare loading text.
6. Refresh inside an open tab keeps values and shows the state on the button, without replacing the time stamp by "Wird geladen…".

## Edges to test

Broker slow, down, answers without link; figures delivered without link, then insights opened; Chart.js blocked, then available; two quick tab clicks; click back; back button during a wait; hash to every tab; unknown hash; a tab whose request fails, hangs until the limit, or answers 401; agent session; a member without full rights; delivered part missing (falls back to rule 2).

## Acceptance

- `scripts/test_dashboard_ui.cjs` covers T (browser side), U and V, and passes; node tests pass; `dl-dashboard` tests on ionos pass through the usual wrapper, including one that shows the page answer does not call the broker; rustfmt and clippy for the changed crate clean.
- Looked at in the T3 preview browser at 390 and 1280 px: every tab by click and by direct hash with an artificial delay of two seconds on all `/api/` answers, screenshot during and after the wait. No empty panel, no raw loading text, no sideways scroll, keyboard focus stays sensible.
- `domcontentloaded` per tab before and after, from `node /home/nathanael/Documents/claude-config/tools/sichtpruefung/pruefen.mjs bots-dashboard` with `SICHT_BASIS` set to the local preview (`bots-dashboard-preview.mjs --repo <worktree> --port <free port>`). My baseline: 812 to 1672 ms, mean about 1150 ms; without the external script about 100 ms less. The slow `#scrims` value in the verdict did not repeat in four runs, all tabs vary the same way on this busy host.
- `FIX-GATE-R4-RESULT.md` here: per class the search, the member count, each member fixed or exempt with a reason; for class V one row per tab.

## Boundaries

The gate's preview tool lives in `claude-config` and is not yours: if it needs a new route (the chart script) or a new placeholder, write the exact need into the result file. No database on this host, no writing clicks on live pages, no gate run, no integration into the main branch, no deploy. New commits only, pushed to `clips/admin-dashboard`.
