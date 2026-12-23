# Integrator sweep before the gate run after round 5

Checked over `git diff origin/main...HEAD` at `242a52b51`, independent of the fixer. Fixer's member lists: `FIX-GATE-R6-RESULT.md`. Earlier classes: `SWEEP-R1.md` to `SWEEP-R5.md`.

| Class | Search | Members | Result |
|---|---|---|---|
| D finished reload replaces unsaved input | every `.value =` and `.checked =` in `dashboard.html`, `visual-brain.js`, `operating-config.js`, plus every container of inputs that a loader rebuilds | hero form and build rows, global build name, reaction role form, time preset editor, match request block with pairings and slots, scrim create form, lobby code, match ID, release slot and reason, reminder text, team picture correction, participant note, runtime switch, operating config, knowledge search and filter, voice member filter, audit dates, CSV input | all fields that a loader writes go through `drafts` or a dirty flag. Exempt: knowledge search and filter, voice member filter (written only by the admin's own click or key), audit dates (first load only), CSV input (cleared after the upload was started), match date and coach field (cleared only after a save and only when unchanged since) |
| R rejected input shown as an outage | every `fetch(` and every `!ok` branch | `fetchJSON`, `fetchJson` (insights), CSV import, knowledge search, auth check, knowledge status, graph, graph library | 400, 409, 413 and 422 name the server's reason. Exempt: the last four take no input |
| P loader state changed before the answer arrives | every loader that writes a counter, offset or sequence before its `await` | audit log | counters change only after a good answer or on a new search. Other loaders only set a busy flag or a sequence number |
| S sentence points at something that is not there | `unten`, `oben`, `darunter`, `Server-Log` in the page, both scripts and the Rust sources | CSV columns, import failure, knowledge status, voice member hint, legacy build hint, runtime switch | fixed or true. `repo_activity.rs` still names the server log; that file is not part of this branch and stays a follow-up |
| W placeholder on open, X figures cleared by a temporary failure | as in `SWEEP-R5.md` | the fix commits add no reveal point, no request and no `catch` without `settleLoadFailure` | no new member |

New behaviour introduced by the fix, checked for its own edges: a saved scrim change answers `{ "id": … }` when the read-back fails; every caller on the page ignores the body and reloads. A match ID is saved when the field is left; a removed row sends nothing.

## Checks

- `dl-dashboard` with `--features testing` and a throwaway database on ionos: 222 unit tests and the escaping test pass.
- T3 preview browser, answers delayed by 1.2 s (knowledge status 4 s). Steps per tab: type into every text, number, date and time field, press every "Neu laden", leave the tab at once, come back, wait for the late answers, compare. The scrim answer changes its values on every reload.
  - 390 px: Helden & Rollen 13 fields, Scrims 7 plus 8 row fields in a second pass, Einstellungen 4, Protokoll 5, Discord-Statistik 3, Zweitgehirn 1. Nothing lost, sideways scroll 0.
  - 1440 px: Scrims 12 fields including lobby code, match ID, release reason, team picture correction and note; Helden & Rollen 13; Einstellungen 4; Protokoll 5. Nothing lost, sideways scroll 0.
  - Scrims after 503: rows and typed text stay. After 403: rows are gone. After the next good answer: rows and all typed text are back.
- Leaving the page with unsaved settings asks first.
