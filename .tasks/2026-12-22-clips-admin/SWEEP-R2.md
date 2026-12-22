# Integrator sweep before the gate run after round 1

Checked over `git diff origin/main...HEAD`, independent of the fixer. Class names and search patterns: `FIX-GATE-R2.md`. Member lists of the fixer: `FIX-GATE-R2-RESULT.md`.

| Class | Search | Members | Result |
|---|---|---|---|
| L bare text on browser navigation | routes in `web.rs` that a browser opens, `err_text(` | 7 page routes, 13 remaining `err_text` | pages all answer with `ErrorPage`; the rest are API and session helpers and exempt; the Twitch link page has its own design |
| M English 4xx body | `err_text(4`, `must be`, axum rejections, `statusText` | all German; range hints go through `invalid_input` | one more found: the page fell back to `response.statusText`, which is English or empty. Fixed with a German sentence |
| N raw codes as labels | `plainText(`, `unknownLabel`, `unbekannt` | 0 `plainText` left | codes go through `unknownLabel`; the other "unbekannt" texts stand for a missing value and are exempt |
| O change wording | audit value labels and image changes | threads, image added, replaced, removed | fixed |
| P loading text that stays | `Wird geladen`, `.ready` | one state per tab, 10 more texts | the others are hidden during the first load or show a refresh; exempt |
| Q older answer over a newer one | async loaders that write to the page | all loaders | each has `latestRuns`, a sequence number or `state.busy` |

## Visual check

T3 preview browser, with clip and audit data. All 10 tabs at 390 and 1280 px: no sideways scroll, every tab reaches `.ready`, no `undefined`, `NaN` or loading text.

Found and fixed: on the audit log, Discord ids and channel names broke in the middle of the word, and the category check boxes were 13 px instead of 20 px wide. The id columns get a fixed minimum width from 1250 px up, so ids stay on one line at 1280 px and wider; between 740 and 1250 px long ids still wrap, below that the table is a stacked list. No sideways overflow at 390, 800, 1100, 1250, 1280 and 1600 px.

Limits of the preview: the knowledge map canvas is blank because `vis-network` is stubbed, and the browser has no emoji font, so emoji show as boxes.

## Checks after these edits

`scripts/test_dashboard_ui.cjs` PASS, `node --test service/static/*.test.cjs` 86 of 86. No Rust file changed since the fixer's run on ionos.

## Not run

`scripts/test_operating_config_ui.cjs` needs a separate Chromium, which is not approved on this host.
