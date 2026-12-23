# Fix round 8: raw server errors, invisible disclosure, merged question labels

Worktree: this one, branch `clips/admin-dashboard`, base `47a3b4fec` (already contains `origin/main`). Verdict: `GATE-R8-FINDINGS.md` in this folder, findings 1 to 3 block.
You are a leaf worker: do the work yourself, start no agents, do not run the gate, do not merge.

## Class 1: a server error reaches the caller raw, or nobody logs it

Rule: every 5xx answer in the files under `rust/crates/dl-dashboard/src` that this branch changes gives a fixed text and writes one `tracing` error with the real cause. An error answer is not publicly cacheable.

- Known: `public.rs:87` (`/api/public/patch-notes`), also cached for 120 s. This is a public endpoint: keep the JSON shape `{ "error": <text> }`, the status and the CORS headers. Text in German: "Die Patchnotes konnten nicht geladen werden."
- Search: `to_string()` and `format!` on an error inside a response body; `Err(_) =>` and `map_err(|_|` that end in 500, 502, 503 or 504. Candidates for the missing log: `survey.rs:271`, `survey.rs:333`, `audit.rs:451`, `visual_brain.rs:453` and `:539`, `web.rs:1003`, `:1328`, `:1351`, `:1835`, `:1849`, `server_stats.rs`, `page_data.rs:76`, `scrims.rs:100`. Check whether the called function already logs; then it is exempt.
- `scrims.rs:1209` writes an error into the audit row. Check whether that row is ever shown on a page; if yes, it is a member.
- Never log tokens, answers or other member content.

## Class 2: a section that can be opened does not look like one

Rule: every `<summary>` on the page shows a disclosure mark that points right when closed and down when open. One shared CSS rule, not one per place.

- Cause: `summary { display: flex }` in `dashboard.html:528` removes the browser triangle.
- Members: all 19 static summaries, the two script-built ones (6205, 6609), `operating-config.js:120` and `:210`, `.brain-map-topic-picker`, `details.directory`. Where a rule overrides `display` or `list-style`, the mark has to stay.
- Draw the mark in CSS (`::before`, `currentColor` or an existing token, aria-neutral), no emoji. Rotation respects `prefers-reduced-motion`. Text wraps next to the mark at 390 px and does not move when the section opens. No second mark in any browser.

## Class 3: different things get the same label

Rule: a label for an unknown key keeps the entries apart.

- Known: `dashboard.html:8564`. The web form is `/home/nathanael/repos/Website/dl-landing/survey/survey.js` (read only). It sends the keys `a1`, `a2`, `b1`, `b2`, `b3`, `c1`, `c2`, `extra`. Show the question of the form for these keys, with real umlauts (the source writes "haettest"): for example `b2` is "Was hätte dich gehalten?". Any other key: `unknownLabel('Antwort', key)`, for keys with capitals or spaces too. The live table holds no web answers yet, so there are no other keys to support.
- The key comes from outside: look it up so that `constructor` or `__proto__` does not hit an inherited property.
- Search `service/static/dashboard.html`, `operating-config.js`, `visual-brain.js` for every fallback with a constant word (`|| 'Un`, `? 'X' :`, `default:`) that can appear on two rows with different values.

## Optional, only if cheap and safe

LOW 4 and 7 have one cause: `mapping_json` in `reaction_roles.rs:294` answers without `source_channel_name` and `role_name`. Fix it if the list route's name lookup can be reused in a few lines. Leave the other LOW findings.

## Checks

- Extend `scripts/test_dashboard_ui.cjs`: a fixture with `web_payload` (two known keys, two unknown keys, `constructor`), and a check that every `summary` has a visible mark in both states. Each must fail on `47a3b4fec`.
- A Rust test for `/api/public/patch-notes` with a failing pool: fixed text, no database text, not cacheable.
- Complete `scripts/test_dashboard_ui.cjs`, `node --test service/static/*.test.cjs`, format, clippy and tests of `dl-dashboard` (builds through `cargo-slot`; no pipe in cargo calls).
- Browser through the T3 preview tools at 390 and 1280 px, sections closed and open, leave survey answers visible. Server: `/home/nathanael/Documents/claude-config/tools/sichtpruefung/bots-dashboard-preview.mjs --repo <this worktree> --port 47831`. Stop the server and close your tabs.

## Handover

New commits, no amend, pushed, clean worktree. `FIX-GATE-R8-RESULT.md` in this folder: every member per class as fixed or exempt with the reason. Report: result, proof, open points, path to that file.
