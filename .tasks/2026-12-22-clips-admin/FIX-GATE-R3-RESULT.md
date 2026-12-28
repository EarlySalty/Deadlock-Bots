# Fix after gate round 3: classes R and S

`D` = `service/static/dashboard.html`, `R` = `rust/crates/dl-dashboard/src`.

## Cause (four layers)

| Layer | Finding |
|---|---|
| Mechanism | `/admin` was the raw template with three replaced placeholders. All data came from requests after load, so the start view showed "Wird geladen…". All header links were visible by default and hidden by script only after `/api/auth/me`. |
| Why possible | `R/web.rs` `index` knew the session but rendered neither header state nor data. |
| Why unnoticed | `scripts/test_dashboard_ui.cjs` loaded the raw template and answered `/api/auth/me` at once, so no test ever saw the delivered first paint. |
| Where else | Searched below. The other tabs load on open by design. |

## Class R: first view comes with the page

Search: `runNow()`, `startLoads(`, `ensureAuth()`, `activateTab(` at script end of `D`. 9 members.

| Member | State |
|---|---|
| `startLoads('overview')`: attention poller (clips, scrims, brain) | fixed: rendered from the data block, not started for a complete tab |
| `serverStatsPoller.runNow()` (figures) | fixed: first run consumes the delivered figures, no `/api/server-stats` request |
| `startLoads('clips')`: clips poller | fixed: counts rendered from the data block |
| `activateTab(...)` | fixed: moved to the script end, no `setTimeout`, skips delivered tabs |
| `ensureAuth()` | exempt: header is delivered; the answer confirms it and brings the CSRF token for writes |
| `userRetentionPoller.runNow()` | exempt: not part of start view or clip counts |
| `leaveSurveysPoller.runNow()` | exempt: insights tab |
| `member-events` inside the server stats run | exempt: insights tab |
| `message-activity` inside the server stats run | exempt: activity tab |

### Refresh and polling after the first view

Search: every loader that can overwrite something the delivered page shows. 3 members.

| Member | State |
|---|---|
| `loadAttention` (clips, scrims, brain) | fixed: a temporary failure keeps the rows and marks each source as old; a refused read removes them |
| `loadClips` | fixed: same rule through `showLoadProblem` |
| server stats run | already correct through `loadPart`, unchanged |

This replaces the earlier rule in the UI test "a failed clip request never shows numbers": it now holds for refused reads, while passing failures keep marked numbers (classes A and P).

### Member without full access

`AccessLevel::TurnierOnly` exists only in imported old sessions; `authority.rs` grants `Full` or nothing. Probed in JSDOM: the three refused parts are left out, the page asks for them once each and shows "Nicht geprüft". Exempt: same end state as before, no data leaks, not reachable by a new login.

Not load requests and unchanged: poller timers, visibility handlers, refresh buttons. The deferred scripts (chart.js, `graph-ui.js`, `betriebskonfiguration.js`) are not needed for the first view.

Server side: `R/page_data.rs` reads server stats, clip counts, scrim overview and brain overview through the same functions the API handlers call, in parallel, 3 s per part. Rights are those of the routes (read for stats, full for the rest). `<`, `>`, `&`, U+2028, U+2029 are escaped. The page answer is `Cache-Control: no-store`.

## Class S: header shows the true state

Search: the placeholders and `auth*Link` / `authUserLabel` in `D`, plus `"{{` in `R`. 10 members (9 fixed, 1 exempt).

| Member | State |
|---|---|
| `{{AUTH_USER_LABEL}}` | fixed: real label, escaped |
| `{{DISCORD_LOGIN_URL}}`, `{{AUTH_LOGOUT_URL}}` | fixed: filled in one pass; the JS copies of the tokens are gone (hook twin) |
| three link visibilities | fixed: delivered per state |
| logout link hidden by script at load | fixed: removed |
| `applyAuthHeader` | fixed: hrefs only from the answer, label fallback "Unbekannt" |
| `ensureAuth().catch` | fixed: only 401 or an agent refusal changes the header |
| `showAgentHeaderMessage` (called by `syncAgentHeader`) | exempt: runs only after a real agent refusal, shows one link |

Placeholder replacement is single-pass, so inserted values are never replaced again. LOW finding (code comment in `R/web.rs`) removed.

## Sweep and twins

Searches run over the added lines of the whole branch (`git diff origin/main...HEAD`, limited to `D` and `R`): `runNow(` 8 lines, `startLoads(` 2, `{{NAME}}` 13, `.replace("{{` 0. No member beyond the tables above.

Outside this page: `service/static/activity_stats.html` and `agent_access/login.html` hold no placeholders and no session header. No other crate replaces `{{...}}` in HTML. No follow-up from this sweep.

## Edge values

| Field | Edges | Reader |
|---|---|---|
| `PAGE_DATA` | `{}`, one part missing, zero clips, empty attention list, hostile strings | `readPageData` (invalid JSON gives `{}`), missing part loads the old way |
| `AUTH_USER_LABEL` | empty name ("Unbekannt"), `</script>`, quotes, placeholder text | HTML, escaped |
| three `*_DISPLAY` | `none` / `inline-flex` only | inline style |

## Checks

| Check | Result |
|---|---|
| `node --test service/static/*.test.cjs` | 86 pass, 0 fail |
| `node scripts/test_dashboard_ui.cjs` | pass, now includes the delivered page |
| `dl-dashboard` with `--include-ignored` on ionos | 216 passed, 0 failed |
| rustfmt on changed files, clippy `--lib --no-deps -D warnings` | clean |
| clippy `--all-targets --features testing --no-deps` | 21 `unwrap_used` errors in test code of `insights.rs` and `visual_brain.rs`; this branch changes both files but adds no `unwrap` line |
| `git diff --check` | clean |

Preview browser (measurements in iframes plus screenshots: member 390 px, agent `#clips` 1280 px, not signed in `#clips` 390 px, failed refresh 1280 px), 390 and 1280 px, `#overview` and `#clips`, against a local fixture server that serves the template with the same substitution as `render_spa` and stubbed APIs (not the Rust server, no real data):

| Case | Result |
|---|---|
| member, agent, anonymous x `/api/auth/me` ok, 500, 401, hanging (48 loads) | one link, no `{{`, no "Wird geladen", no sideways scroll; 401 switches to "Nicht angemeldet" |
| `/api/auth/me` past its 30 s timeout | header unchanged |
| one part missing, and all four missing | other parts visible at once, the missing one shows a German message |
| refresh after first view, and refresh with three sources failing | values stay, the failed ones are marked as old |

UI test only (JSDOM): two failures in a row leave one mark each; after a passing failure, a refused read or a first read that failed, the next successful refresh brings fresh values without marks.

Gate ledger: both findings already have lines from round 2, none added.

## Own choices

1. 3 s limit per part (`PART_TIME_LIMIT`); no existing page-load limit was found.
2. A missing attention source shows "Wird geprüft: X." and is loaded the old way; missing figures show "Wird geladen…".
3. `auth_enforced()` is hard-coded `true`, so the anonymous viewer cannot occur live. Kept as a defensive branch, covered by a unit test.
4. One test in `service/static/dashboard-auth.test.cjs` now expects the delivered header to survive 500, 502 and network errors (required by class S).

## Open points

- Not seen on the live server: deploy and merge are outside this job.
- A member without full access (old imported sessions only) still sees "Nicht geprüft ... Bitte neu laden" for parts they may not read.
- The browser check used a fixture server, not the Rust server with real data.
