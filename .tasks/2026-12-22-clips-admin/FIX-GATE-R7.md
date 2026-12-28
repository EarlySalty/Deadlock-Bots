# Fix round 7: a late answer is applied to a form that has moved on

Worktree: this one, branch `clips/admin-dashboard`, base `0d183a69f`. Verdict and
Gate-Manager reasoning: `GATE-R7-FINDINGS.md` in this folder. Read both first, then
`SWEEP-R6.md` for the draft helper that has to stay.

You are a leaf worker: do the work yourself, start no agents, do not run the gate, do
not merge.

## Defect class

A save, create or delete answer changes the selection, a hidden ID, the draft state or
the form content, although the form meanwhile shows something else. The next save or
delete then hits the wrong entry, and the page reports success.

## Rule for every member

1. At send time remember which **opening** of the form the request belongs to. When the
   answer arrives, touch selection, ID, delete button, draft marks (`saved()`) and form
   content only if that same opening is still on screen. The list itself always reloads.
2. Comparing IDs is not enough: saving a new entry and then clicking "Neue ..." again
   gives `null === null`. Use a per-form counter or token that changes whenever the
   admin opens an entry, opens an empty form, or the form is cleared. A reload that
   refills the same entry does not change it. Saving a new entry must keep the token,
   so that continued typing in that same form gets the new ID and does not create a
   second entry.
3. `saved()` from `drafts.sent` compares only values. With another entry open, an equal
   value (same channel, same name) would lose its draft mark and the reload would then
   refill the form. Guard it with the same token.
4. The stored ID and the ID the form shows are always the same entry. "Speichern" and
   "Löschen" act on the entry on screen, and the confirmation names that entry.
5. Read the ID once at send time. No request may read a selection variable again after
   an `await` or after `confirm`.
6. A second click on "Speichern" while the first request of the same form runs must not
   create a second new entry. Reuse the existing `whileBusy` pattern if it fits. Never
   lock the inputs.
7. A rejected or failed save leaves the form that is now on screen untouched. Its
   message must not read as if the entry now on screen was saved or failed: name the
   saved entry when the form has moved on.
8. Do not go back to refilling the form on reload. Draft protection stays.

## Known members in `service/static/dashboard.html` (examples, not the scope)

- `saveReactionRole`, `deleteReactionRole`, `loadReactionRolesRun` (branch `gone`)
- `saveDeadlockHero` (also when the hero ID in the form was changed by hand),
  `deleteDeadlockHero` (`clearHeroForm()` runs unconditionally), `loadDeadlockHeroesRun`
  (selects by `selectedHeroId`)
- `saveScrimPreset`, `deleteScrimPreset` (`drafts.forget` and `= null` run
  unconditionally), the preset part of the scrim reload
- `saveDeadlockGlobalBuildName`, scrim runtime control, scrim rows, block planner
  (`scrimBlockInitialized`), match actions

## Search patterns for the whole class

Over all files under `service/static`:

- every `method: 'POST' | 'PUT' | 'PATCH' | 'DELETE'` in `dashboard.html`,
  `operating-config.js`, `visual-brain.js` and any other script
- every assignment to a `selected*` / `*Selected*` variable or an ID input after an
  `await`
- every `drafts.forget`, `drafts.sent`, `drafts.put` and every `clear*Form` after an
  `await`
- every load answer that uses a selection variable which can change while it runs

Record every member in `FIX-GATE-R7-RESULT.md` as fixed or exempt with the reason.

## Checks

- Extend `scripts/test_dashboard_ui.cjs` with held requests for the three forms:
  save A, open new, type, answer arrives, save: A unchanged, new entry created.
  Save new, open new again, type, answer arrives, save: two entries. Save A, open B,
  answer arrives, delete: B deleted. Delete A, open B and type, answer arrives: B and
  its draft stay. Save new, keep typing, answer arrives, save: one entry, updated.
  Double click on save of a new entry: one entry. Each case must fail on `0d183a69f`.
- The complete `test_dashboard_ui.cjs`, `node --test` for the dashboard tests, format
  and lint of dl-dashboard, and its tests if Rust changed.
- Browser at 390 and 1440 px with delayed answers, through the T3 preview tools. The
  preview server is
  `/home/nathanael/Documents/claude-config/tools/sichtpruefung/bots-dashboard-preview.mjs --repo <this worktree> --port 47831`.
  Stop every server and close every tab you opened.

## Handover

New commits on this branch, no amend, pushed, clean worktree. Report: result, proof,
open points, path to `FIX-GATE-R7-RESULT.md`.
