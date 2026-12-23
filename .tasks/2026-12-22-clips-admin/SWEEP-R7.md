# Integrator sweep before the gate run after round 6

Checked over `git diff origin/main...HEAD`, independent of the fixer. Fixer's member list: `FIX-GATE-R7-RESULT.md`. Earlier classes: `SWEEP-R1.md` to `SWEEP-R6.md`.

| Class | Search | Members | Result |
|---|---|---|---|
| L late answer writes into a form that has moved on | every `method: 'POST'`, `'PUT'`, `'PATCH'`, `'DELETE'` in `dashboard.html`, `operating-config.js`, `visual-brain.js` (22 requests), plus every statement after the `await` | hero, reaction role, time preset: save and delete | fixed: the opening token guards ID, selection, draft marks and content |
| | | global build name, runtime switch, match request block, new match | exempt: one form each without an entry ID, `drafts.sent` compares values |
| | | lobby code, match ID, release, reminder, note, team picture correction | exempt: draft key and request carry the entity ID, control disabled while running |
| | | match state, lobby start, lobby card, activity refresh, CSV import, operating config, knowledge search | exempt: no form content, or the fieldset is locked while saving |
| L2 entry reopened while its own save runs shows old values, the next save reverts the first | every reader that fills one of the three forms: `fillHeroForm`, `fillReactionRoleForm`, `selectScrimPreset` | click in the list, select, reset, reload | found in this sweep, fixed: the fill functions show the values that are being saved; the local list takes them over on success; a failed save leaves the stored values |
| L3 ID written by a reload | every assignment to `selectedHeroId`, `selectedReactionRoleId`, `scrimSelectedPresetId` | fill, clear, save, delete, "deleted elsewhere", first opening | every change of entry renews the opening |

Exempt on purpose: two saves of the same entry that overtake each other on the network. The reload after the last answer shows what the database holds.

## Checks

- `UI_CHECK=late`: 41 of 41 cases. The new case "save A, reopen A, change another field" caught an ID type error in the first draft of the L2 fix.
- Full `scripts/test_dashboard_ui.cjs`: pass. `node --test service/static/*.test.cjs`: 86 pass.
- T3 preview browser, in-page write answers delayed by 900 ms: heroes and reaction roles at 1280 px, time presets at 390 px. Save and reopen the same entry, save and open another entry, save new and start the next new one. All stored rows correct, messages name the saved entry, sideways scroll 0.
