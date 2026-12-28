# Integrator sweep before the gate run after round 4

Checked over `git diff origin/main...HEAD` plus the integrator's own fix, independent of the fixer. Fixer's member lists: `FIX-GATE-R5-RESULT.md`. Earlier classes: `SWEEP-R1.md` to `SWEEP-R4.md`.

| Class | Search | Members | Result |
|---|---|---|---|
| W view visible while one of its parts still waits for its first content | placeholder words (`wird geladen`, `Lade `, `Lädt`, `Noch nicht`, `…`) in `dashboard.html`, `operating-config.js`, `visual-brain.js`; every place that reveals a panel; every `fetch` and timer | 1 reveal point (`show()`), plus the overview and clips parts that are delivered with the page | the reveal point waits for all requests of the tab, each with `PART_LIMIT_MS`. Remaining placeholder hits are exempt: states of a user action (button, status line), match states from the data, a message template, the sign-in header, final error texts and the tab status "Bereich „X“ wird geöffnet". Requests outside the limit are exempt because a user action starts them: import, search. Fixed |
| X shown figures cleared by a temporary reload failure | every `catch` and every failed answer of a repeatable request, checked for `keptStandHint` or `settleLoadFailure` | members attention, heroes, reaction roles, scrims, voice history, user retention, leave surveys, co-network, repo activity, audit log, brain overview, insights, knowledge map, knowledge status | 12 fixed by the fixer. The knowledge map and the knowledge status were missed: "Karte neu laden" replaced both with an error text. Fixed by the integrator in `visual-brain.js` |

The guard test let the second miss through for two reasons, both closed: it never pressed "Karte neu laden", and its fixture had no graph library, so the press would have been ignored. The exemption for the map elements is removed.

## Checks

`node scripts/test_dashboard_ui.cjs`: all parts pass, including the knowledge map after 503, 401 and 403.

T3 preview browser, answers delayed by 1.2 s (Steam card and knowledge status 4 s), all ten tabs at 390 and 1280 px: each tab opens complete, height and text are unchanged 4.5 s later except the clock on the overview, sideways scroll 0, charts drawn (insights 5, activity 1, entwicklung 1).

T3 preview browser, knowledge map with the real graph library: after a 503 the drawn map is unchanged and the hint names its time; after a 403 map and texts are gone; the next good answer draws it again. Hint and map fit at 390 px.

Not checked here: the real Rust server with live data and the chart file through the proxy, which happen after the deploy.
