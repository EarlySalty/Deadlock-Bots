# Admin dashboard: fix brief for gate round 1 (BLOCK on 8e29e3bed)

Full findings: `GATE-R2-FINDINGS.md`. Earlier classes A to K: `FIX-GATE-R1.md`, `SWEEP-R1.md`; they stay fixed.
Paths: `D` = `service/static/dashboard.html`, `R` = `rust/crates/dl-dashboard/src`. Line numbers refer to `8e29e3bed`.
Sites are examples, never the scope. The class covers every member in the files of this branch.

## Classes

| ID | Rule | Search | Known sites |
|---|---|---|---|
| L | A browser navigation never ends on a bare text. Page routes, login, callbacks, login completion and logout answer errors with one shared, designed German HTML page: brand look, what happened, one matching way on (sign in again, back to the dashboard). The status code stays. API routes keep their text or JSON. Values put into the HTML are escaped. The logout failure says the person is still signed in. No "Discord-User" wording. | every `err_text(` and every other plain response in `R/web.rs`, traced to its route: does a browser navigate there? Also helpers that return an error response to such a route | web.rs 380, 775, 849, 894-941, 1019, 1045-1126, 1148, 2162 |
| M | No 4xx body carries English text or field names. | every `err_text(4..` and every `format!` that ends in a response in `R` | deadlock.rs 286, 299, 312 (use `invalid_input`) |
| N | A label map covers every code the backend writes, and two different known codes never share a fallback label. For each map: list the codes from the writers (all crates, SQL and seeds), compare, add the missing ones. The fallback for a truly unknown value keeps values distinguishable without printing an internal code as normal text; use one shared helper. Free values from outside (domains, channel names, invite names) are data and are shown as they are, never as "Weiterer Wert". | every `new Map(`, `*_LABELS`, `*_REASONS`, `SOURCES`, `switch` and `match` that turns a code into text; every `plainText(` call; every fallback `'Unbekannt'`, `'Weiterer Wert'`, `'Ohne Klartext'`; every raw code put into the page | D 5023-5067 (`new`, `assigned`, `bench`, `waitlist`, `fetching`), 6109 (`generated_for`: `weekly`, `match:<id>`, `correction:<id>`), 7346 and `R/server_stats.rs:549, 588` (`vanity`), 8657-8687 (`ok`, `beanstandet`, `llm_timeout`, `lagebild_korrigiert`, `erklaerung_ohne_lagebild`, `keine_operativen_daten`), 8783 (`bot_invite`), 9372 (`google.com`, `top.gg`, `mein_kanal`); `R/audit.rs:397` |
| O | A text says exactly what happened, and one word names one thing. Discord thread actions 110 to 112 are "Thread erstellt/geändert/gelöscht"; "Thema" is only the channel topic. An image change says whether the image was added, replaced or removed. Hints name the chart form really used. | every action name in `R/audit.rs` against `D`; every `compact(` and `formatChange(` with null, equal and different values on both sides; every hint with "Punkt", "Linie" or "Balken" against its chart type | audit.rs 375-377, D 3104 and the noise hint "Themen", 8506, 8520, 3495 |
| P | A tab does not build up in pieces. No `Wird geladen…` or `wird geprüft…` blocks that separate requests replace one after another. A tab view appears once all its first loads have settled, by one tab-level mechanism; until then one calm loading state for the whole tab. A failed part shows its German error in its place and never keeps the tab hidden; a hanging request ends in the existing timeout, or gets one, so the tab always appears. Later refreshes keep the visible data. Access checks do not flash a placeholder either. | every `Wird geladen`, `wird geprüft` and `Lädt` in the markup and scripts under `service/static`; every loader started when a tab opens | D 2612, 2619, 2625, 2669, 2856, 3207, 3208, 3239, 3243, 3244, 3352 |
| Q | An older answer never writes over or into a newer one. | every `async` loader in `service/static` that writes to the page and can start twice (filter, paging, tab change, poll, retry): does it use the sequence guard? Paging counters change only for the current sequence | D 8549 |

Cheap low findings to take along: 27, 28, 29, 31, 32 in `GATE-R2-FINDINGS.md`; 30 if small. Leave 33 and 34.

## Edges to test

- L: cancelled at Discord, expired login, missing role, missing configuration, session store down, logout failure, a `next` value with HTML characters.
- N: empty, null, unknown, two different unknown values.
- O: image null to value, value to null, value to other value.
- P: every part fails, one part hangs, tab changed while loading, 401 and 403.
- Q: slow first answer after a fast second one, for filter and for paging.

## Acceptance

- `scripts/test_dashboard_ui.cjs` covers N, O, P and Q and passes; the node tests pass; `dl-dashboard` tests pass on ionos through the usual wrapper, with a contract test for L; clippy and rustfmt clean.
- Every tab and every error page of L looked at at 390 and 1280 px in the T3 preview browser: no sideways scroll, no cut text, no placeholder flicker.
- `FIX-GATE-R2-RESULT.md` in this folder: per class the search used, the member count, each member fixed or exempt with a reason; for N the codes per map with their writer; for a finding proven wrong, the code that disproves it.

## Boundaries

No database on this host, no writing clicks on live pages, no gate run, no integration into the main branch, no deploy. New commits only.
