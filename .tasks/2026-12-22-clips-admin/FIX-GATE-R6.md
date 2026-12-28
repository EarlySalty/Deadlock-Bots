# Fix brief, package C, after manager round 1 of 4

Findings and the Gate-Manager's instruction: `GATE-R6-FINDINGS.md`. Branch `clips/admin-dashboard`, this worktree.
Rules: the global CLAUDE.md. If the draft class or the placeholder class comes back, the Gate-Manager stops the branch.

## Classes

The named lines are examples. Run each search over all of `service/static/dashboard.html`, `operating-config.js`,
`visual-brain.js` and the changed Rust files, and list every member.

1. **A finished reload replaces input the admin typed and did not save** (findings 6 to 10).
   Search: every `<input>`, `<select>`, `<textarea>`, switch and contenteditable in the markup and in every template
   string, then every function that writes `.value`, `.checked`, `innerHTML` or `replaceChildren` on it or on a parent.
   For each: who calls it (reload, poller, late first answer, save of a neighbour row, tab return, user selection).
   Prefer one shared rule over a flag per form: input marks its form or row as edited, a reload leaves edited ones
   alone, and the mark ends with a successful save of that form or row or with an explicit choice of the admin
   (select another entry, new entry, discard). A failed save keeps the text and the mark.
   A new entry without a selection is a draft as soon as something is typed; a reload never selects an entry then.
2. **Rejected input is reported as an outage** (3, 5). Search: every fetch helper and every `!response.ok` branch.
   Show the server's German reason for a 400, 409, 413 or 422 answer; keep the outage text for server faults.
   A rejected date range keeps the shown Insights. The search field gets the 4000 character limit.
3. **Overlapping refreshes save or restore counters of another run** (2). Search: every loader that zeroes or saves
   paging, offset, totals or selection before an await.
4. **An error text promises content the page does not show** (1, 4, 13). Search: every sentence that points somewhere
   ("unten", "oben", "Details", "Server-Log", "siehe"). The found CSV columns must really appear under the message.
5. LOW 11, 14 and 15 as the Gate-Manager describes. LOW 12 stays open.

## Edges

Slow first answer while typing; reload while typing (focus and cursor stay); save of one row with text in another;
save answer that arrives after further typing in the same field; entry deleted or changed elsewhere while edited; a
draft that was typed back to the stored value; tab switch and return; 401 and 403 while a draft exists; new hero, new
mapping and new Zeitvorlage each with an empty and a filled list; CSV without columns, with very many and with HTML
in a column name.

## Do not reintroduce

A view with a placeholder; a page request waiting for remote calls; a blocking external script; a wrong sign-in
header; shown figures or the knowledge map lost on a temporary failure (`SWEEP-R5.md`, class X).

## Guard and checks

- Extend `scripts/test_dashboard_ui.cjs` with one generic test: open each tab, type into every editable field it finds
  in the page (no list by hand), let a reload with changed data finish, and require the typed text to remain; the same
  for a save of a neighbour row. Show that it fails against `3860e31b6`. The full test takes three minutes: run it in
  the background and keep it from getting slower. jsdom:
  `/tmp/claude-1000/-home-nathanael--t3-worktrees-Deadlock-Bots-clips-admin-review-03ec8950ce8c515b/a0f1135e-4ca4-4e19-9dfc-0684e3a774a1/scratchpad/ui/node_modules/jsdom`.
- T3 preview browser at 390, 1280 and 1440 px with delayed answers: type, switch tab, return, let a late answer
  arrive, for every form of class 1; one CSV with unknown columns. Preview server: `bots-dashboard-preview.mjs` in
  `/home/nathanael/Documents/claude-config/tools/sichtpruefung` (`--repo`, `--port`); then `produkt.mjs`.
- Rust: build and lint through `cargo-slot`; database tests only on ionos through `test-db-run`.
- `git diff --check`, `gitleaks git --redact`. New commits, no amend. No gate run, no merge, no further agents.

Write `FIX-GATE-R6-RESULT.md`: the member list per class with fixed or exempt and reason, the proof. Publish the
branch to its remote and report: result, proof, open points, path.
