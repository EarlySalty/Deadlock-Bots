# Integrator sweep before the gate run after round 2

Checked over `git diff origin/main...HEAD`, independent of the fixer. Fixer's member lists: `FIX-GATE-R3-RESULT.md`. Classes L to Q were swept in `SWEEP-R2.md` and re-run on the new lines.

| Class | Search | Members | Result |
|---|---|---|---|
| R first view waits for script or requests | `runNow()`, `startLoads(`, `ensureAuth()`, `activateTab(`, `Wird geladen` | 5 start-time loads, 10 loading texts | clips, attention and figures come from `PAGE_DATA`. `userRetention`, `leaveSurveys`, member events and message activity belong to tabs that are not delivered; exempt. The figures' loading text shows only when the server left that part out; the others sit in tabs that load on open; exempt |
| S header shows a wrong state | `{{`, `applyAuthHeader`, `auth*Link`, `.style.display` | 7 placeholders, 2 callers, 6 writes | all placeholders are filled in one pass and escaped; only a real answer, a 401 or an agent refusal changes the header |
| S twin: other pages with placeholders | `{{` in `service/static/*.html` | `dashboard.html` only | none |
| L, M | `err_text(4`, `must be`, `statusText` in added lines | German bodies; the English hints go through `invalid_input`, which answers in German | exempt |
| N, P, Q | `plainText(`, `.ready`, `latestRuns` | none left, unchanged | fixed earlier |

## Reader found outside the branch

The gate's own preview (`claude-config`, `tools/sichtpruefung/bots-dashboard-preview.mjs`) replaced only three placeholders and had outdated sample data. It would have shown raw `{{...}}` texts. It now fills all placeholders, serves the fonts and fails on an unknown placeholder. `#overview` and `#clips` are part of the captured pages.

## Visual check

T3 preview browser with that preview. All 10 tabs at 390 and 1280 px: no sideways scroll, no raw placeholder, no loading text that stays. Screenshots looked at: overview at 1280 px, clips and audit log at 390 px. Not checked here: the real Rust server with live data, which happens after the deploy.
