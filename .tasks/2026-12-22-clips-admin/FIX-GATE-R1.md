# Admin dashboard: findings of the first gate run

The run ended on a usage limit, so it has no verdict and is not a counted round. The findings are real until disproved.
Paths: `D` = `service/static/dashboard.html`. Sites are examples, never the scope. Line numbers refer to `6220e43c5`.

## Classes

| ID | Rule | Search | Known sites |
|---|---|---|---|
| A | After a rejected load (401, 403, 404) or any load that clears a view, nothing from the old state stays: no "Stand" label, chart, list, table, total, or in-memory data a filter button can redraw. A temporary failure may keep the old state only if it is marked as old. | every `loadPart(` call, every `catch` in a `load*` function, every element id written by a renderer compared with the ids its failure path clears | D 7124 (member source chart, lists, `memberEventTotals`), 7847, 7864, 7930, 8194-8209 (`data` stays set, period button redraws) |
| B | Empty texts and "Wird geladen…" texts are hidden or replaced when a new load starts and when it fails. | every id ending in `-empty`, every `Wird geladen`/`Wird geprüft` in the markup | D 8335/8355 (`audit-empty`, noise hint), 8469-8484 (`brain-ledger-empty`, `brain-report-period`) |
| C | Every table with three or more columns stacks in a narrow container: `stack-table`, `labelCells` and its container in the container-query selector list (D 742). | every `<table` and `createElement('table')` in `service/static` | D 6859, 7452, 7703, 7741 |
| D | Discord IDs leave the server as strings through `discord_id_json`. | every `_id` in a `json!` or serialised row in `rust/crates/dl-dashboard/src` | `server_stats.rs:484`, `:511`, `web.rs:808` |
| E | A poller keeps running after a recorded failure of its agent, as the voice and co-player pollers do (`hasAgentFailure`), and the loader registers a retry. | every `setInterval` and poller entry | D 9263-9275 (attention, clips) |
| F | Status text says what happened. A blocked or permanently failed message is not "Ja". Check the writer `dl-community/src/retention.rs:605-630, 701-725` for every status value. | every `format*Status` and status map | D 7513-7524 |
| G | Neighbouring controls have a gap at every width, and selects stay readable (at least 180 px) in the half-width card from 1250 px. | every flex/grid rule that exists only inside a media query; every block moved into `details.group`; every cell with two buttons | D 1517, 2821, 2456/3172, 4720-4735 |
| H | Visible texts are correct, German and free of internals: no English server text, field names, kind codes, commit hashes, snapshot names, raw channel ids. Hint and status on one card do not contradict each other. Same thing, same word. | every raw `error`/`detail`/`message`/`kind`/`revision` value put into the page | D 4134 (raw 4xx/503 body), 9046, 9070, 5873, 8838, 3436/3441 ("Punkt" on bar charts); `visual-brain.js:704,735,740`; `operating-config.js:100-252` (line 124 contradicts 194) |
| I | A page section appears complete. The overview and the clips tab must not fill in piece by piece with placeholder words; use one loading state per section and show it once its data is there. The time next to "Was braucht mich jetzt?" belongs to that list. | placeholder words in the overview and clips tab | D 2559, 2563, 2567, 2573 |
| J | Named fonts are really loaded, self-hosted, or the token names the font actually used. | font tokens | D 29-30 |
| K | `scripts/test_dashboard_ui.cjs` covers A, B, E and F for every site and its PASS text counts the real tabs. | | 345-351, 375 |

## Acceptance

- `node scripts/test_dashboard_ui.cjs <jsdom>` passes, `dl-dashboard` tests pass on ionos through the usual wrapper, clippy of the changed crate stays clean.
- Every tab looked at in the T3 preview browser at 390, 768, 1280 and 1440 px: no sideways scroll, no touching controls, no cut text.
- `FIX-GATE-R1-RESULT.md` in this folder: per class the search used, the member count, each member as fixed or exempt with a reason; per finding proven wrong the code that disproves it.
