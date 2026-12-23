# Fix result, package B, gate round 2

## Causes

| Layer | Class 1: blocked clips | Class 2: yt-dlp output |
|---|---|---|
| Mechanism | `set_items` checks every posted id for usability. A removal posts the remaining ids, so a second blocked clip rejects the call. | yt-dlp 2026.10.26 exits 0 and prints `\r[download] File is larger ...` on stdout. `str::lines` does not split at `\r`. |
| Why possible | `set_items` did not tell clips kept in the project from clips being added. | The parser was written against assumed output. |
| Why unnoticed | No store test had a blocked clip in `set_items`. | The unit test used hand-written bytes without `\r`. |
| Same pattern elsewhere | See members below. | See members below. |

## Class 1: offered actions with blocked clips

Fix: `projects::set_items` rejects an unusable clip only if it is not yet in this project. Unknown ids and clips of another
guild stay rejected (`c.id IS NULL` applies to every id). The read runs in the same transaction after `bump`, before the
DELETE. No trigger or constraint on `clip_studio.project_items` checks usability (only FKs, primary key, position).

Second member found: "Schnittpaket laden" was offered on a published project (or one with a live publication) holding a
blocked clip, although `load_export` refuses it, for example after a consent was revoked after publication.
`Progress` returned the published step without looking at blocked clips. `pages/steps.rs` now carries `blocked` in
`Progress` and offers the download only without a blocked clip.
Why unnoticed: no test or preview seed rendered the steps of a published project holding a blocked clip.
Same pattern elsewhere: in `action()` three arms render independently of the current step ("Clips auswählen",
"Schnittpaket laden", "Abschließen"). "Clips auswählen" needs zero items. "Abschließen" needs an open project, and an
open project with a blocked clip takes the fix path, which never calls `action()`. The two upload arms depend on the
current step. `steps.rs` is the only place in the clip studio that links the export route.
The unit test renders open, completed and published projects without a publication; the live publication case rests on
the code path (same published step, same `blocked` flag).

Search: `Error::Unusable` and readers of `ProjectItem.usable` in `dl-clip-studio` and `dl-bot/src/clip_studio`, plus
`step_action`, `fix_action`, the project items list, the archive bulk bar and the publish page. 13 members.

| Offered action | State | Server check | Two blocked clips |
|---|---|---|---|
| Hoch, Runter, Entfernen | open project | `set_items` | fixed; one by one down to zero items |
| "Clips entfernen" (fix link) | open, blocked | same | fixed |
| Bulk "add to project" | open projects only | `set_items` | fixed for blocked clips already inside; adding a blocked clip is refused and names it |
| "Clips auswählen" | no items | none | agrees; this is the next step after the last removal |
| "Schnittpaket laden" | any, including published and live publication | `load_export`, `missing_media`, `write_zip` | fixed; was offered on published and live projects, now never while blocked |
| "Abschließen" | open, not blocked | `complete` | not offered while blocked |
| "Projekt wieder öffnen" (step and publish page) | completed, blocked, latest publication none, failed or cleaned | `reopen` | agrees: a second publication needs a fresh revision and the page offers no upload while one is live, nothing leaves failed or cleaned |
| Upload form | completed, not blocked | `publications::create` | not offered while blocked |
| "Zum Hochladen" | not blocked | `publications::create` | not offered while blocked |
| "Planung aufheben" | scheduled | `unschedule` | agrees, no usability rule |
| "Zum Projekt", "Veröffentlichung ansehen", YouTube and voting links | any | read only | agrees |
| "Planen" | private or scheduled publication | `schedule` checks nothing, `regate` refuses at publish time | **open** |
| "Sofort veröffentlichen" | same | same | **open** |

After reopening, a completed project follows the open rows. A stale revision returns `Conflict`.
A media file lost on disk is not part of `usable`: export is offered and refused; "Entfernen" is the way out.

## Class 2: output of yt-dlp

Fix: `output_lines` splits on `\r` and `\n`; used for the size message, the `ddc-title=` line and the stderr tail of `run`.
All runs exit 0, so `download_failed` needs no new reason. Partial downloads leave `media.fv.mp4` or `media.fa.m4a`,
which `is_final_output` refuses, so they end as `too_large`.

Search: every reader of `yt-dlp`, `ffmpeg`, `ffprobe` output in `dl-bot/src/clip_studio` and `dl-clip-studio`. 5 members.

| Member | State |
|---|---|
| `read_download` size message | fixed |
| `read_download` title line | fixed (recorded line starts after `\n`) |
| `run` stderr tail (log and retry text) | fixed |
| `parse_probe` | exempt: JSON parser, no line splitting |
| `preview.rs` ffmpeg/ffprobe sites | exempt: no output parsing |

Recording (yt-dlp 2026.10.26, raw `od -c`): `FIX-B-R2-YTDLP.txt`. The five stdout recordings are the unit test fixtures.
The runs used the `download()` arguments with a relative `-o` and `--load-info-json` instead of a URL, against a local
file server. Trailing blanks of the dump are trimmed; `od` shows a space byte as a blank field.

## Proof

| Check | State |
|---|---|
| New contract tests against the old `projects.rs`, on ionos | 2 failed with `Unusable([3, 2, 1])` and `Unusable([2])` |
| `dl-clip-studio` suite including ignored tests, on ionos | 6 unit and 14 contract tests passed |
| `dl-bot` `clip_studio` tests including ignored, on ionos, features `ccs-preview,dl-discord/testing` | 17 passed |
| Export link test (open, completed, published; with and without a blocked clip) | passed, part of the 17 |
| Visual check, preview on ionos, published project with a revoked clip, 1280 and 390 px | 1280 by image: no export link, clip marked "Nicht verwendbar". 390 by measured element boxes: no export link, no sideways scrolling (the screenshot shows the clip list only). Unblocked projects keep the link (temporary seed, reverted) |
| `git diff --check origin/main`, `gitleaks git --redact` over the fix commits | clean |
| rustfmt check for `dl-bot`, `dl-clip-studio` | clean |
| clippy for both crates, all targets, features as above | exit 0, no warning in the clip studio |

With `-D warnings` clippy stops in `dl-changelog` (`must_use` lint), a crate this fix does not touch.

## Open points

1. **"Planen" and "Sofort veröffentlichen" with blocked clips.** A clip blocked while the publication is private or
   scheduled: both buttons are offered and accepted, publishing then fails with `regate_failed`. `reopen` refuses while
   that publication is live, so clicking publish is the only way out. A changed credit (hash mismatch) does the same.
   Not changed: a clean exit discards an uploaded private video, which is a behaviour decision.
   Recommendation: on the publish page replace both buttons with the list of blocked clips and one button
   "Video verwerfen" (fails the publication, then "Projekt wieder öffnen").
2. `--max-filesize` applies per format; a merged file can end up above the limit (unchanged, listed in round one).
