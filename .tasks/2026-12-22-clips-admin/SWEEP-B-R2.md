# Sweep, package B, both classes of `GATE-B-R2-FINDINGS.md`

Both patterns run over the whole branch diff against `origin/main`.

## Class 1: an offered action must be possible in every state in which it is offered

Pattern:

```bash
git diff -U0 origin/main...HEAD -- rust/bin/dl-bot/src/clip_studio/pages \
  | grep -E '^\+.*(ccs-btn|data-api|data-move|data-bulk|data-copy|data-confirm|button )'
```

41 matching lines. Grouped by offered action, plus the publish upload form, which the pattern does not hit: 34 members.

| # | Member | State |
|---|---|---|
| 1 | Clip card "Speichern" (note) | exempt, server refuses only the erased state, which shows no card |
| 2 | "Video verwerfen" | fixed, only private or scheduled with a blocker; server checks the same |
| 3 | "Planen" | fixed, only without a blocker; `schedule` runs the shared check |
| 4 | "Sofort veröffentlichen" | fixed, same as 3 |
| 5 | "Planung aufheben" | exempt, unscheduling has no usability rule |
| 6 | Upload form | fixed, `create` also refuses a cut that holds a deleted clip |
| 7 | "Zum Hochladen" | fixed, the step follows the deleted-clip check |
| 8 | "Veröffentlichung ansehen" | fixed, not the next step while the publication is stuck |
| 9 | "Zur Veröffentlichung" | fixed, leads to the panel with the way out |
| 10 | "Zum Projekt" | exempt, read page |
| 11 | "Auf YouTube ansehen" | exempt, hidden once cleaned |
| 12 | "Zur Abstimmung" and member page links | exempt, read pages |
| 13 | "Clip einreichen" | exempt, rendered only when enabled and a license exists |
| 14 | "Zustimmung widerrufen" | exempt, rendered only with an active consent |
| 15 | "Daten herunterladen" | exempt, read |
| 16 | "Alles löschen" | exempt, no state refuses it |
| 17 | "Link kopieren" | exempt, client only |
| 18 | "Zu den Einstellungen" | exempt, rendered only with `Action::Configure` |
| 19 | "Filtern", "Ältere Clips" | exempt, read |
| 20 | "Freigeben" | exempt, `can_approve` matches the server states |
| 21 | "Clip ablehnen" | exempt, rendered only in states the server accepts |
| 22 | Bulk "Freigeben" | exempt, unsupported clips are skipped and counted |
| 23 | "Ausgewählte ablehnen" | exempt, same as 22 |
| 24 | Bulk add to project | fixed in round two, only open projects offered |
| 25 | "Projekt anlegen" | exempt, `Action::BuildProject` on both sides |
| 26 | Title and description "Speichern" | exempt, form only when open, server requires open |
| 27 | "Hoch" | fixed in round two (`set_items`) |
| 28 | "Runter" | fixed in round two |
| 29 | "Entfernen" | fixed in round two |
| 30 | "Clips entfernen" | fixed in round two |
| 31 | "Clips auswählen" | exempt, rendered only while the project is editable |
| 32 | "Schnittpaket laden" | fixed earlier, hidden while a clip is blocked |
| 33 | "Abschließen" | exempt, blocked clips show the removal step instead |
| 34 | "Projekt wieder öffnen" | fixed, available after discarding |

## Class 2: a tool's output read by line breaks it does not use

Pattern:

```bash
git diff -U0 origin/main...HEAD -- rust \
  | grep -E '^\+.*(lines\(\)|output_lines|split\(|split_terminator|from_utf8|Command::new)'
```

9 matching lines.

| Lines | Member | State |
|---|---|---|
| 2 | `output_lines` definition with `split(['\r', '\n'])` | fixed in round two, one shared splitter |
| 1 | `run` stderr tail | fixed, uses `output_lines` |
| 1 | `read_download` `from_utf8_lossy` | exempt, decoding only, lines go through `output_lines` |
| 1 | `read_download` title line | fixed |
| 1 | `read_download` size message | fixed, test bytes carry the carriage return |
| 1 | `preview.rs` ffmpeg call | exempt, output not parsed |
| 2 | `preview.rs` `String::from_utf8` | exempt, HTTP bodies in tests |

`parse_probe` reads ffprobe JSON and splits no lines.

## Class 3: a clip deletion must stay visible until a new package was loaded

Pattern: every `DELETE FROM clip_studio.clips`, every write of `project_clip_deleted`, `project_exported` and `project_completed`, and every reader of `project_items` that decides on an upload.

| Member | State |
|---|---|
| `retention::begin_clip_deletion` (only delete of clip rows, used by the purge job and the sweep) | fixed, hands every touched project to the job, which sends the event |
| Open project | fixed in round three, revision bumped, deletion recorded, retention deadline unchanged |
| Completed project without an active video | fixed, reopened, recorded |
| Completed project with an active video | fixed in round three, stays completed, revision bumped, recorded; `find_blocker` holds the video |
| Published project | exempt, no upload possible |
| `projects::complete` | fixed in round three, refuses until a new package was loaded |
| `projects::record_export` | fixed in round three, checks under the project lock that every packed clip still exists |
| `projects::reopen` | exempt, does not clear the record |
| `publications::create` | exempt, needs `completed`, which now needs a new package; `find_outdated` covers completed projects |
| Step list | fixed in round three, shows the package step and hides "Abschließen" while a recut is due |

Known limit: the server cannot look inside an uploaded video. It can force a new package, not a new cut.

## Class 4: a text that assumes one reason

Pattern: every fixed text shown for a state that has several causes (`Kein `, `.toast(`, `ccs-video-empty`).

| Member | State |
|---|---|
| `player` | fixed in round three, state label unless the state normally shows its video |
| `thumb` (queue, clip card, project items, own clips) | fixed in round three, same helper |
| `ccs.js` `dropVideo` | exempt, says that the video cannot be loaded right now, which is true for every cause |
| Reopen message | fixed in round three, derived from the state after reopening |
| `publication_status` for a discarded video | fixed after the round three browser check: heading "Verworfen" instead of "Fehlgeschlagen", no YouTube link, no "Geplant für" |
| Schedule failure | fixed in round three, only blocked clips refresh the row, other errors keep their own text |
| Other success messages in `api.rs` | exempt, each names only the action that was done |
