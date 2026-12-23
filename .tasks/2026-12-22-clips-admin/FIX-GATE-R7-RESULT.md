# Fix round 7: result

Base `0d183a69f`, fix commit `cb3ec39a3` on `clips/admin-dashboard`. No Rust changed.

## Cause

- Mechanism: a save or delete answer wrote ID, selection, draft marks or form content
  into whatever the form showed when it arrived. Reproduced by the new held cases,
  22 of 29 fail on `0d183a69f`.
- Why it was possible: no handler knew which opening of the form had sent the request.
  Since the draft protection a reload no longer refills the form, so a foreign ID stayed
  next to other content. Both gate findings are regressions of that earlier fix.
- Why nobody noticed: the UI test answered every write at once; only reads were held.
- Where else: the member list below.

## Fix

`formOpenings(saveButton)` in `service/static/dashboard.html` counts the openings of the
hero, reaction role and time preset forms. A handler takes the token at send time and
touches the form only if the same opening is still shown.

## Members

Writes (POST, PUT, PATCH, DELETE):

| Member | State |
|---|---|
| `saveDeadlockHero`, `deleteDeadlockHero` | fixed |
| `saveReactionRole`, `deleteReactionRole` | fixed |
| `saveScrimPreset`, `deleteScrimPreset` | fixed |
| `saveDeadlockGlobalBuildName` | covered by the `drafts.sent` change; one field, no ID |
| `transitionScrimRuntimeControl` | covered by `drafts.sent`; one form, button disabled |
| `createScrimBlock` | exempt: one create form without ID, button disabled; a template applied during the save stays as typed |
| `createScrimMatch` | exempt: one create form without ID, clears a field only if unchanged |
| lobby card, lobby code, match ID, release, reminder, note, situation report | exempt: draft key carries the entity ID, button disabled |
| `requestScrimState` | exempt: ID is a parameter, no form state |
| repo activity refresh, insights CSV import | exempt: no form state |
| `operating-config.js` PATCH | exempt: `busy()` disables the fieldset during the save |
| `visual-brain.js` retrieve | exempt: generation guard, no ID or form state |
| `activity_stats.html` | exempt: no writes |

Assignments, draft calls and clear calls after an `await`:

| Member | State |
|---|---|
| hero, reaction role and preset handlers above | fixed |
| `loadDeadlockHeroesRun` | fixed: untouched new form stays, opening renewed before filling another hero |
| `loadReactionRolesRun`, branch `gone` | fixed: renews the opening |
| preset part of `loadScrimsRun` | fixed: untouched new form stays, renews on target change |
| hero reset, `resetScrimView`, "new", list and select handlers | fixed: renew the opening |
| `drafts.put` calls in the load functions | exempt: they keep typed input |
| voice history and co-network loaders | exempt: user captured before the fetch, sequence guarded |

## Choices I made (not requested)

- Hero ID changed by hand: "Löschen" is disabled unless the field equals the opened hero.
- An untouched new hero or preset form stays empty on reload.
- "Speichern" is disabled only for the opening whose save is running.
- A late message is prefixed with the saved entry, for example `Held „A2“ (Nr. 12): Gespeichert.`
- A field changed back while its save runs stays as typed.
- Deleting an entry that was reopened meanwhile keeps the input and drops the ID.

## Checks

- `node scripts/test_dashboard_ui.cjs <jsdom>`: exit 0, all PASS, including 29 late-answer cases.
- `UI_CHECK=late` against `0d183a69f`: 22 of 29 fail.
- `node --test service/static/*.test.cjs`: 86 pass, 0 fail.
- `cargo test -p dl-dashboard --features testing --test static_xss_escaping -- --include-ignored`: 1 pass.
- `cargo fmt -p dl-dashboard --check`, `git diff --check`: ok.
- Browser (T3 preview, stateful fake `fetch` in the page, writes delayed 900 ms):
  save then new, save then open and delete, save then open another, for all three forms
  at 390 and 1440 px; 9 of 9 correct at both widths, no horizontal overflow. Hero case
  also viewed at 1280 px.

## Open

- 7 of the 29 cases already pass on `0d183a69f`, although the brief asks each to fail:
  reaction "delete A, open B and type"; "save new, keep typing" for all three forms;
  hero "save, open new", hero "save new, open new again", hero "double click".
  They stay as guards.
- `cargo clippy -p dl-dashboard` and `cargo fmt --all --check` fail in files this branch
  change does not touch (`dl-community`, dashboard test code, other crates).
- Database tests of `dl-dashboard` not run: no Rust changed.
- `scripts/test_operating_config_ui.cjs` not run: its script file is unchanged.
