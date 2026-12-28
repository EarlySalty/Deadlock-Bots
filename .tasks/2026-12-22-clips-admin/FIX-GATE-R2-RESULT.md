# Admin dashboard: result of the fixes after gate run 2

`D` = `service/static/dashboard.html`, `R` = `rust/crates/dl-dashboard/src`. All commits after `8e29e3bed` on `clips/admin-dashboard`. Model: Claude Sonnet 5.6 (as given; the global rules say not to use Sonnet, so the integrator should know).

## Check results

- `scripts/test_dashboard_ui.cjs`: PASS (tab gate, stale answers, labels, change wording, expired login; 9 script-driven tabs, `betrieb` has no fixture there).
- `node --test service/static/*.test.cjs`: 86/86.
- ionos, `cargo-slot test -p dl-dashboard --features testing` via `test-db-run`: 211 passed, 0 failed, 2 ignored; `static_xss_escaping` 1 passed.
- `cargo fmt --check --package dl-dashboard`: clean. `clippy` lib with `-D warnings`: clean.
- `clippy --all-targets`: fails with 15 `unwrap_used` in test code (`insights.rs:1469-1502`, `visual_brain.rs:768-873`). `git blame` puts all of them in the base, not in this branch. Not changed.

## L: no bare text on browser navigation

Search: every `err_text(` and plain response in `R/web.rs`, traced to its route, including helpers.

- Members (26 page answers): dashboard page and insights page (missing configuration, session check failed, load error), login (role missing, missing configuration, `next`), Discord callback and own callback (too many attempts, misconfigured, expired, store failure, cancelled, profile failed, no role), login completion, logout failure, failed redirect. All answer with `R/error_page.rs`, escaped, status unchanged.
- Logout failure now says the person is still signed in.
- Exempt: the remaining `err_text` in `web.rs` are API guards, the session error inside the guard (page routes turn it into a page), `/api/auth/me`, the scrim runtime API, `invalid_input` and the internal reject. Also exempt: agent login redeem/finish (read by fetch), `/twitch-verknuepfen/fertig` (already designed), AgentGuard refusal (styled by dl-webcore), `/fonts/{name}` 404, leave-survey image API, unknown-route 404.
- Contract tests: `browser_routes_answer_errors_with_a_designed_page`, `logout_failure_says_the_person_is_still_signed_in`, `session_store_failure_on_the_dashboard_offers_a_retry`.

## M: no English 4xx body

Search: every `err_text(4..` and every `format!` ending in a response in `R`.

- Members fixed (8): three build row errors (`deadlock.rs`), internal reject (`auth.rs`), two range hints (`analytics.rs`), retrieve JSON rejection (`visual_brain.rs`), multipart rejection (`insights.rs`).
- Exempt: the other 4xx texts were German already; `err_json` machine codes on internal and public survey APIs; framework path/query rejections and the 413 body are not reachable from the UI.

## N: labels for every written code

Search: `new Map(`, `*_LABELS`, `*_REASONS`, `SOURCES`, `switch`/`match` to text, `plainText(`, fallbacks `Unbekannt`, `Weiterer Wert`, `Ohne Klartext`. After the fix no `plainText(`, `Weiterer Wert` or `Ohne Klartext` is left.

Shared helper `unknownLabel(word, value)`: empty value gives `word`, each different unknown value gives `word 1`, `word 2`, and so on.

| Map | Codes | Writer |
|---|---|---|
| `SCRIM_STATUS_LABELS`, added `new, assigned, bench, waitlist, fetching, user, assistant` | participant, fetch, chat role | `dl-squads` `store.rs:51-53`, `seed.rs:10`, migrations 2026072406/07 |
| `SCRIM_RUNTIME_LABELS` | `legacy, dl-bots, draining, turniere` | migration 2026072408 |
| `scrimLagebildOccasion` | `weekly, match:<id>, correction:<id>` | `dl-squads` `lagebild.rs:16,1003`, `R/scrims.rs` |
| `LEDGER_SOURCES` | `brain.activation`, `agent.verbinder(.kritik, .auswertung)`, `scrim.lagebild.{generate,refresh,correction,channel_history}` | `dl-brain-community/lib.rs:88,117`, `dl-verbinder/lib.rs:14-16`, `dl-squads/lagebild.rs`, `R/scrims.rs` |
| `LEDGER_REASONS` (added `llm_timeout, ok, beanstandet, lagebild_korrigiert, erklaerung_ohne_lagebild, keine_operativen_daten`) and `LEDGER_PREFIXES` (`antwort_unlesbar:, llm_fehler:`, added `lade_t1:` to `lade_t4:`; `llm:` and `anchor:` are handled before the lookup) | fixed codes and prefixes | `dl-verbinder/main.rs:172-387`, `dl-squads/lagebild.rs`, `R/scrims.rs:1106-1233` |
| `CHANGE_LABELS` (67 keys) | Discord audit change keys | external (Discord); unknown gives `Weitere Einstellung N` |
| audit action names | 66 names in `R/audit.rs`, all in the filter options | unknown gives `Unbekannte Aktion N` |
| `UNNAMED` (added `webhook, emoji, integration, sonstiges`) | target kinds | `R/audit.rs:52-72` |
| `MEMBER_EVENT_LABELS` | `join, leave, ban, unban` | `dl-activity/analyzer.rs:517,538,550,560,791,1042` |
| `formatDmStatus` | `sent, blocked, failed` | `dl-community/retention.rs:589-671` |
| `LEAVE_DELIVERY` | `sent, blocked, failed`, plus `unknown` | `dl-community/leave_survey.rs:140-142` |
| `LEAVE_REASONS` | `onboarding_failed, confusing, not_found, wrong_server, technical, other, mood_changed, conflict, inactive_server, stopped_playing, moderation, personal, never_warmed_up, low_activity, no_time, disliked`, plus `unknown` | `leave_survey.rs:32-63` |
| `LEAVE_GROUPS` | `A, B, C` | `leave_survey.rs:110-125` |
| build `sync_status` | `ok, queued, missing, error, deleted` | no writer in this repository; unknown gives `Unbekannter Stand N` |
| join buckets (`SOURCES`, series, `bucket_labels`) | `public, vanity, website, twitch, personal, bot_invite, unknown, pretracking` | `dl-activity/join_source.rs:21`, `pretracking` computed |
| `IMPORT_KINDS`, `IMPORT_METRICS` | 11 kinds, known dimensions | Discord import; unknown dimensions are data and shown unchanged |
| `visual-brain.js` relation, provenance, gap reason | knowledge graph values | unknown gives a numbered label |

Exempt: `SCRIM_DAY_LABELS` and website subpage slugs (closed sets), operating-config choices (closed set in `settings_catalog.rs:444-468`, all labelled), German free text (`need.reason`, `override_reason`), domains, channel and invite names (data).

Also: a top invite without a code showed `discord.gg/?`; it now says "Kein Link bekannt".

## O: a text says what happened

Search: every action name in `R/audit.rs` against `D`; `compact(`/`formatChange(` with null, equal and different values; hints with Punkt, Linie, Balken against the chart type.

- Actions 110 to 112 are "Thread erstellt/geändert/gelöscht"; "Thema" is only the channel topic. The noise hint says "Threads".
- Image changes say "Bild hinzugefügt", "Bild entfernt" or "Bild ersetzt"; equal values say "unverändert".
- Bar-chart hint no longer says "Punkt".
- "Server-Link" is used for vanity everywhere. The two join charts use the same names and colors.

## P: a tab appears once its first loads have settled

Search: `Wird geladen`, `wird geprüft`, `Lädt` under `service/static`; every loader started on tab open.

- One mechanism in `D`: `startLoads(tab)` and `firstLoads`, reveal after `Promise.allSettled`, one loading state until then. All 10 tabs. Loaders without a timeout got one (30 s for reads; writes are not timed).
- Exempt: hero and reaction-role empty rows (one request, hidden on first load); voice history, co-player, brain overview and repo header status lines and the audit summary on paging (refresh status with data kept); `Wissenskarte wird geladen …` and the semantic search `durchsucht` (status after a user action or reload); the `result_fetching` value; `Noch nicht geladen` header labels; `activity_stats.html` (not in the branch diff).

## Q: an older answer never writes over a newer one

Search: every async loader in `service/static` that writes to the page and can start twice.

- Guarded: heroes, reaction roles, scrim runtime, scrims, server stats, retention, leave surveys (`latestRuns()`); voice search and history, clips, attention, co-players, repo activity, audit log including paging counters, brain overview, insights (sequence numbers); visual brain retrieval, status and map; operating config (`state.busy`).

## Edges covered in `test_dashboard_ui.cjs`

- N: empty, null, one unknown and two different unknown values through `unknownLabel`. The `lade_t*` labels have no own assertion.
- O: image added, removed and replaced, plus equal values.
- P: every part fails (every tab, 401, 403, 503, agent failure), one request hangs until the timeout, tab changed while loading.
- Q: filter against paging on the audit log, slow first answer after a fast second on reaction roles.

`R/../tests/static_xss_escaping.rs` expects the two renamed sinks (`actionLabel(entry)`, `r.invite_code`); both stay escaped.

The brief's "Discord-User" wording is gone; the only hit is the test that forbids it.

## Lows

- 27 fixed: the range hint reaches the caller.
- 28 fixed: the log text matches what the page shows.
- 29 fixed: the PASS line names the 9 tabs really checked.
- 30 fixed: the automatic retry keeps unsaved edits.
- 31 fixed: the empty text stays until new data arrives.
- 32: covered by O.
- 33, 34: left as they are, as the brief says.

Finding 17 had two parts and both are fixed (`bot_invite` in the join chart, `vanity` in the overview counts). No finding was proven wrong.

## Visual check

Six error pages and all 10 tabs at 390 and 1280 px in the T3 preview browser: no sideways scroll, all tabs reach `.ready`, no visible loading text. Found and fixed: a reload button 4 px off screen at 390, the two join charts naming one source differently, `discord.gg/?`.

Limits of the preview (not product findings): no clips fixture (load error shown), the audit fixture is older than the API ("Zeit undefined"), font 404s, the knowledge map canvas is blank because `vis-network` is stubbed. The clips list with data and the real audit rows were therefore not seen.

`SICHTPRUEFUNG[SP-1]: 10 Aufnahmen | 3 mit Befund | Bilder unter /home/nathanael/.t3/userdata/browser-artifacts/ | angesehen: browser-screenshot-localhost-mxzamp74-41fb36c2.png, browser-screenshot-localhost-mxzamsda-825ceb62.png, browser-screenshot-localhost-mxzanww1-2e54e55e.png, browser-screenshot-localhost-mxzao5sq-8f37f501.png, browser-screenshot-localhost-mxzaoksk-504946b6.png, browser-screenshot-localhost-mxzaoyse-f5c3b09a.png, browser-screenshot-localhost-mxzas7kb-5d51f74e.png, browser-screenshot-localhost-mxzauhj0-5833ccd9.png, browser-screenshot-localhost-mxzaupu3-d5e81559.png, browser-screenshot-localhost-mxzauypn-786921d7.png`

## Own choices (not the user's wish)

- Numbered fallback for unknown codes.
- State prefix `admin.` to tell the two logins apart at the callback; unknown states lead to the community page.
- Font embedded in the error page.
- German wording for the internal reject.
- 30 s read timeout.
- Reload-button margin on narrow screens; join chart names and colors aligned.
- "Kein Link bekannt".

## Open points

- The 15 older `unwrap_used` hits in test code above.
- `GATE-R1-FINDINGS.md` has trailing whitespace (`git diff --check`), left as it is.
- No gate run, no merge, no deploy.
