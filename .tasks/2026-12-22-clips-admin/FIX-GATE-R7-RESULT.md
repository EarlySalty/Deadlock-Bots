# Fix round 7: result

Base `0d183a69f`, fix commit `cb3ec39a3` on `clips/admin-dashboard`. No Rust changed.

## Cause

- Mechanism: a save or delete answer wrote ID, selection, draft marks or form content
  into whatever the form showed when it arrived. Reproduced by the new held cases,
  28 of 35 fail on `0d183a69f`.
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

- `node scripts/test_dashboard_ui.cjs <jsdom>`: exit 0, all PASS, including 35 late-answer cases.
- `UI_CHECK=late` against `0d183a69f`: 28 of 35 fail.
- `node --test service/static/*.test.cjs`: 86 pass, 0 fail.
- `cargo test -p dl-dashboard --features testing --test static_xss_escaping -- --include-ignored`: 1 pass.
- `cargo fmt -p dl-dashboard --check`, `git diff --check`: ok.
- Browser (T3 preview, stateful fake `fetch` in the page, writes delayed 900 ms):
  save then new, save then open and delete, save then open another, for all three forms
  at 390 and 1440 px; 9 of 9 correct at both widths, no horizontal overflow.
- Second browser run at 1280 and 390 px, all three forms: two saves running, delete then
  reopen and type, failed save after opening another entry; 9 of 9 correct at both widths,
  no horizontal overflow.

## Open

- 7 of the 35 cases already pass on `0d183a69f`, although the brief asks each to fail.
  They guard behaviour the fix must keep:

| Case | Why the base is already correct |
|---|---|
| reaction "delete A, open B and type" | the old delete handler cleared the form only if the deleted ID was still selected; the red proof for this delete is "delete A, reopen A and type" |
| "save new, keep typing" (3 forms) | same opening: taking over the new ID is right, typed input was already protected |
| hero "save, open new, type, answer, save" | the save is an upsert by the hand-typed hero ID, a stale selection creates no wrong entry |
| hero "save new, open new again" | same reason |
| hero "double click" | two posts with the same hero ID give one entry |

- Hero delete followed by reopening shows only "Gelöscht." without the hint that saving
  creates a new entry, unlike the other two forms.
- `cargo clippy -p dl-dashboard` fails in `dl-community` (untouched by this branch), in
  `agent_access/rejections.rs` (untouched by this branch) and in the test module of
  `visual_brain.rs` (file touched by this branch, the reported lines are not).
  `cargo fmt --all --check` fails in other crates. The fix commits contain no Rust.
- Database tests of `dl-dashboard` not run: no Rust changed.
- `scripts/test_operating_config_ui.cjs` not run: its script file is unchanged.
