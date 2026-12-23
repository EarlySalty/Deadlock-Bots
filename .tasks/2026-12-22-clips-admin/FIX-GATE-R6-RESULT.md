# Result: fix round 6 (package C)

All five classes of `FIX-GATE-R6.md` are fixed. LOW 12 stays open as instructed. No gate run, no merge.

## Class 1: a finished reload replaces unsaved input (findings 6 to 10)

One shared rule, `drafts` in `service/static/dashboard.html`: input marks its field, a reload keeps marked fields,
the mark ends with a successful save or an explicit choice of the admin. Focus and cursor survive a rebuild.

| Member | State |
|---|---|
| Hero form and build rows (7: no selection is a draft too) | fixed |
| Global build name | fixed, including the cursor jumping to the end on reload |
| Reaction role form (8) | fixed |
| Zeitvorlage editor (9), Terminabfrage block with pairings and slots | fixed |
| Scrim rows: lobby code, match ID, release slot and reason, reminder text, Lagebild correction, participant note (10), runtime switches | fixed |
| Operating config (`operating-config.js`) | a dirty draft now also survives 401 and 403 |
| Voice history user, audit default dates, CSV file input | exempt: explicit choice, first load only, cleared after the upload was started |
| `visual-brain.js` search and filters | exempt: cleared only by the admin's own click or Escape; map mode is set once before typing |
| Insights date fields | exempt: code never writes them |

## Class 2: rejected input shown as outage (3, 5)

| Fetch path | State |
|---|---|
| `fetchJSON`, Insights `fetchJson`, CSV upload, scrim runtime switch, knowledge search | fixed: 400, 409, 413, 422 show the server reason; 5xx keeps the outage text |
| Rejected date range | keeps the shown figures and says which range is still shown |
| Search field | 4000 character limit |
| Multipart read errors in `insights.rs` | fixed: German reason, 413 named |
| `requestAuth`, knowledge status, graph and library reads | exempt: no input involved |
| Operating config, `scrimErrorMessage` | exempt: already show the server text |

## Class 3: overlapping loaders (2)

Only the audit loader zeroed and restored counters before an await: fixed. Other loaders set busy flags or consume
seeded data once: exempt.

## Class 4: promised content missing (1, 4, 13)

| Sentence | State |
|---|---|
| "Die gefundenen Spalten stehen unten" | fixed: server sends `details.headers`, page lists them (30, names cut at 80, escaped); a file without headings gets its own sentence |
| "Details stehen im Server-Log" (`insights.rs`) | removed |
| "Die Wissenskarte darunter ..." (`visual-brain.js`) | reworded, no direction |
| "Oben ein Mitglied ...", "unten als Vorschlag", "Details unter Technischer Betrieb", "Oben steht der Zustand", "steht oben" | exempt: the content is there |

## Low findings

- 11: a saved scrim change answers with success even if the read-back fails (all four read-back paths in `scrims.rs`).
- 14: dead `.gitignore` exception removed.
- 15: the runtime switch answer goes through `scrimRuntimeRuns`.
- 12 (`server_stats.rs:108`): open, as instructed.

## Proof

- Generic typed-input check in `scripts/test_dashboard_ui.cjs` (`UI_CHECK=typed`): fails against the production code of
  `3860e31b6`, passes now. The cursor assertion fails without the cursor fix.
- Full UI test on the final state: 4 of 4 PASS, exit 0.
- Extra jsdom probe (not committed): 23 focus cases, 24 fields typed while a save was in flight, 58 fields typed back
  to the stored value, 86 fields across 401 and back: all pass.
- `node --test` dashboard-auth and operating-config: 86 pass.
- `cargo-slot build` and `clippy -p dl-dashboard --no-deps` clean; `cargo fmt --check` clean.
- `cargo-slot test -p dl-dashboard` with a throwaway database on ionos: 91 + 1 pass.
- Preview at 390, 1280 and 1440 px with delayed answers: nothing lost, no horizontal overflow; CSV with unknown columns
  checked with a mocked 400 (the preview server has no POST routes).
- `produkt.mjs bots-dashboard`: 10 pages at 390 and 1280, 0 missing.

## Open points and follow-ups outside this branch

- LOW 12.
- `clippy --all-targets` reports 21 `unwrap_used` errors in test code of `insights.rs` and `visual_brain.rs`; all lines
  predate this branch.
- `result_large_err` in `rust/crates/dl-community/src/team_applications.rs:985,1163` with the current toolchain.
- `repo_activity.rs` still points users to the server log; `service/static/activity_stats.html:9` is in the hook
  backlog.
- `scripts/test_operating_config_ui.cjs` not run (needs playwright fixtures).
