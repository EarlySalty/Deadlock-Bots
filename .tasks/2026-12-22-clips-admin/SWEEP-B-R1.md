# Integrator twin sweep, clip studio, after gate round one

Searches ran over the whole of `rust/bin/dl-bot/src/clip_studio/` and `rust/crates/dl-clip-studio/src/`, not only over the fix commits.

## Class 1: a link the person visits ends on a machine answer

Pattern: `href=(api(`, `target="_blank"`, `location.href`, `window.open`, `download=`. Members: 9.

| Member | State |
|---|---|
| clip card thumbnail | fixed, opens a studio page |
| `export.zip` | exempt, failures go through `pages::download_failure` |
| `/me/export` | exempt, same handler |
| original link (2), YouTube link (2), announcement channel link | exempt, external pages |
| `location.href` in `ccs.js` | exempt, target is a studio page from an API answer |

## Class 2: a text promises something the code does not do

Pattern: `nur für das Team`, `intern`, `niemand`, `sieht`, `sichtbar`, `privat`, `gelöscht`, `gespeichert`, `keine Daten`, `bleibt`, plus every `data-confirm` and every sentence that says the team or the bot will do something. Members checked: 21.

| Member | State |
|---|---|
| note label, reject hint, bulk hint | fixed by the fixer, one source `privacy::owner` |
| "keine Daten gespeichert", "vollständig" | fixed by the fixer |
| confirm before "Zustimmung widerrufen": "Bereits veröffentlichte Videos prüft das Team." | **found in this sweep, fixed**: revoke only writes an audit row, nobody is told. The text now says the videos stay online and to write to the team |
| confirm before "Alles löschen" | **found in this sweep, fixed**: names the remaining block note and the videos that stay online |
| schedule text, "zuerst privat", publish now confirm | exempt, matches the publish job |
| "Sobald es weitergeht, sagt das Team im Ankündigungskanal Bescheid." | exempt, a statement about people, no automatic action claimed |
| toasts for submit, upload, vote, settings, erase | exempt, written after the commit |

## Class 3: one code, several causes, wrong words

Pattern: `reject(`, `failure_code`, `_ =>` arms that end in text. Members: 11 arms, 9 codes.

| Member | State |
|---|---|
| `file_missing`, `probe_failed`, `download_failed`, `too_large` | fixed, text depends on the source |
| `Skip::Pending` against `Skip::Locked` | fixed |
| other `_` arms | exempt, the generic text is true for every value they catch |
| raw codes in the JSON data export and the internal API | exempt, machine readable output, the existing codes are raw too |
| "0 von 1 Clips geändert" | fixed, singular |

## Class 4: next step ignores a clip that may not be used

Pattern: `usable`, `Progress::current`, `next_text`, `projects::complete`. Members: 8.

| Member | State |
|---|---|
| overview, project page, step refresh, publish page | fixed, all read `Progress` |
| `projects::complete` | fixed, refuses in the same transaction |
| add clips, `export.zip`, publication create and schedule | exempt, already refused |
| NULL in `usable_clip()` | checked: state is not null, the other terms are never NULL, so `NOT usable` misses nothing |
| file gone from disk while the database still has its path | exempt: a storage fault, not a permission; the export answers with a German notice naming the clip and the clip page says the file is lost |

## Open on purpose

Findings 10 and 11 of round one (LOW), `--max-filesize` counts per format.
