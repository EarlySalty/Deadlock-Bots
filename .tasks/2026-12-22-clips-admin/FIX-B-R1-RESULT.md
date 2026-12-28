# Fix result: clip studio, gate round one

Paths are relative to `rust/bin/dl-bot/src/clip_studio/` unless given in full. Searches were run over the whole studio module, which the branch diff against `origin/main` adds or changes.

## Result

| Finding | State |
|---|---|
| 1 thumbnail ends on raw JSON | fixed: thumbnail opens `/studio/clips/{id}` |
| 2, 3 wrong promise on who reads note and reason | fixed: `privacy::owner` drives hint, note label, bulk hint |
| 4 upload wording for link clips | fixed: text depends on source kind, new code `too_large` |
| 5 processing clips "no longer to decide" | fixed: `Skip::Pending` |
| 6 next step ignores unusable clips | fixed: step leads to removal, `complete` refuses in the same transaction |
| 7 "no data stored" after erasure | fixed: names the remaining block note; "vollständig" removed next to it |
| 8 cutter told to save settings | fixed |
| 9, 12 typed text lost on reload | fixed: every edited field in `#inhalt` counts |
| 10, 11 | open, as briefed |

## Sweep class 1: links and forms that navigate

Pattern: `href=(api(`, `target="_blank"`, `action=(api(`, `method=`, `location.href`, `window.open`, `download=`.

| Member | Result |
|---|---|
| thumbnail (`pages/fragments.rs`) | was media route, now studio page: signed out, unknown, wrong role show the gate notice; gone or erased show the not found page (404); lost file shows a callout |
| `export.zip` (`pages/steps.rs`) | handled by `pages::download_failure`: sign-in with return, German notice for 503, 403, 404, 409 |
| `/me/export` (`pages/member.rs`) | same handler |
| original link, source link, YouTube links, Discord link | external targets |
| `method="get"` (`pages/studio.rs`) | archive filter, stays on a studio page |
| `location.href` (`static/ccs.js`) | redirect from an API answer to a studio page |

All other forms send through `data-api` and stay on their page.

The studio gate notices are served with status 200 for signed out, unknown membership and wrong role. The brief names 503 for unknown membership; that is true for the download routes, not for studio pages. Not changed.

## Sweep class 2: who reads what

Pattern: `nur für das Team`, `intern`, `niemand`, `sehen`, `sieht`, `sichtbar`, `privat`, `gelöscht`, `gespeichert`, `keine Daten` in pages, `static/ccs.js`, API answers.

| Hit | Reader by code | Result |
|---|---|---|
| reject hint (`pages/queue.rs`) | member page and export; streamer's export when no creator | three texts by `privacy::owner` |
| note label (`pages/fragments.rs`) | export (`OWN_CLIP`) | names the reader; "nur für das Team" only without both ids |
| bulk hint (`pages/studio.rs`) | same | names both readers |
| "keine Daten" (`pages/member.rs`) | tombstones and import block stay | block note named |
| "lösche es vollständig" (`pages/member.rs`) | block note and evidence rows stay | "vollständig" removed |
| "Video ist weiter privat", "zuerst privat", "für alle sichtbar" | YouTube state | true |
| "Das Team sieht ihn sich an" | queue | true |
| toast "Deine Daten wurden gelöscht." | erase | true for the data the page offers |
| queue counters, "Ungespeicherte Änderungen", failed job labels | not a promise about readers | unchanged |

## Sweep class 3: codes and states

Pattern: every `reject(` with its code in `media.rs`, every `failure_code`, every `match` over `ClipState`, `ProjectState`, `PublicationState` ending in user text.

| Code | Source | Text |
|---|---|---|
| team reason | any | the reason as typed |
| `download_failed` | link | no video with at least 720p via the link, check link or upload |
| `too_large` | link | larger than the configured MB, shorter version or smaller upload |
| `file_missing` | upload | file did not arrive completely, upload again |
| `file_missing` | link (also old rows) | no finished file came from the link |
| `probe_failed` | upload | not a readable video, use MP4, MOV, WebM or MKV |
| `probe_failed` | link | no readable video behind the link, upload directly |
| `processing_failed` | any | could not be processed, submit again |
| `below_720p` | any | less than 720p, submit higher resolution |
| `malware`, `malware_reputation` | any | security check refused the file |
| no reason | any | no reason stored |

| Clip state in bulk | Text |
|---|---|
| processing | wird / werden noch geprüft |
| withdrawn, published, erased, unknown | nicht mehr zu entscheiden |

Publication failure codes (`POST_STALE`, `JOB_TOO_OLD`, `TOO_MANY_ATTEMPTS`, `upload_failed`, `video_missing`, `visibility_failed`, `upload_rejected`, `upload_timeout`, `final_missing`, `regate_failed`) do not depend on the source kind. The `_` arms that end in user text are true for every value they catch.

## Sweep class 4: next step and action

Pattern: callers of `Progress::current`, `steps::load`, `next_text`, `step_list`; `ProjectItem.usable`; `projects::exported`, `projects::complete`, `export.zip`, publish page.

| Member | Result |
|---|---|
| overview "Nächster Schritt" (`pages/studio.rs`) | `Progress::next_text` |
| project page and API refresh (`step_list`) | same progress, fix button is primary |
| publish page | same `Progress` fix: reopen, or "remove in project" |
| project items | marked "Nicht verwendbar" |
| `projects::complete` | refuses with `Error::Unusable`, rolled back |
| `export.zip` | already refused unusable clips |
| publication create | already refused unusable clips |

## Edge values of new values

| Value | Readers |
|---|---|
| code `too_large` | `rejection_text`, data export `rejection_reasons` (raw), internal API `state_reason` (raw) |
| `Skip::Pending` | bulk toast |
| `Fix::Remove`, `Fix::Reopen`, `Progress` | overview, project page, publish page |
| `Owner::Member`, `Streamer`, `Nobody` | reject hint, note label and hint |
| `Error::Unusable` from `complete` | API error message naming the clip |

## Proof

TESTNACHWEIS[TW-1]: 34 passed, 0 ignored | Baseline: 0 rot

| Check | State |
|---|---|
| `cargo test -p dl-clip-studio` on ionos (`deadlock_test`) | 6 unit and 12 contract tests passed |
| `cargo test -p dl-bot ... clip_studio -- --include-ignored` on ionos, `--features ccs-preview,dl-discord/testing` | 16 passed |
| `cargo fmt --check` for `dl-bot`, `dl-clip-studio` | clean |
| `cargo clippy -p dl-clip-studio -p dl-bot --all-targets`, also with `ccs-preview` | exit 0, no warning in `clip_studio` |
| `git diff --check origin/main HEAD`, `gitleaks` over the branch commits | clean |

The build step of section 12 is covered by clippy `--all-targets`; no separate `cargo build` was run.

Looked at in the preview (port 47911, temporary seed, not committed) at 390 and 1280 px, no horizontal overflow on the pages measured:

- clip page: with video, lost file, gone (not found), signed out, signed in as a member ("Kein Zugriff")
- cards: note hint for member and for streamer only, label "Notiz (nur für das Team)" without both ids; reject hint for all three cases
- rejected link clips with their reasons in the studio archive and in "Meine Clips"
- projects with an unusable clip, open and completed, and their publish pages
- bulk approve with a processing clip: "Übersprungen: 1 wird noch geprüft."

Parts of these were read from the page text in a frame of that width, without a screenshot. Unknown membership was not visited; it follows from the shared `gate` in `pages/mod.rs`.

## Open points

- Findings 10 and 11.
- `--max-filesize` applies per format; a merged video plus audio file can end up above the limit. Unchanged behaviour.
- A file that is gone from disk is not part of `ProjectItem.usable`; `export.zip` then answers with a notice while the step still offers the package.
- The internal API passes `too_large` through as a new raw code; no consumer of `state_reason` found in the Twitch bot checkout.
- `cargo clippy --workspace -- -D warnings` fails on `result_large_err` in untouched crates (`dl-discord`, `dl-community`, `dl-voice`, `serversync`).
- The bulk toast reads "0 von 1 Clips" for a single clip. Older wording.
- The confirm text before "Alles löschen" does not mention the block note or videos already on YouTube.
