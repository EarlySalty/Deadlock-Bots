# Fix brief: clip studio, gate round 1

Worktree and branch: this checkout, `clips/admin-review`. Paths below are relative to `rust/bin/dl-bot/src/clip_studio/` unless given in full.
Findings verbatim: `GATE-B-R1-FINDINGS.md`. The integrator checked all six blocking findings against the code; they are real.
You are the only one writing in this worktree. New commits, no amend. Commit this brief and the findings file with your first commit.

Each class is a rule plus the search that finds its members. The gate's lines are examples, not the scope.

## Class 1: a browser visit must never end on raw JSON or a blank page (finding 1)

Search: every `href=(api(`, every `target="_blank"`, every plain form or download that navigates to `/api/`.
Known members: the clip thumbnail, the project `export.zip` link, the personal data download.
Rule: for each member walk through signed out, membership unknown (503), wrong role, erased or gone (404), file missing on disk, not usable (409). The person sees a normal page of the site: sign-in with return to where they were, or a German error page with a way back.
Decision for the thumbnail: it opens a normal page of the studio that shows the existing player for this clip, with the page's own sign-in and error handling. It does not link to the media route. The media route stays a source for `video` only.
Reuse the existing page error handling; look how the `export.zip` route already answers before adding anything.

## Class 2: a promise about who can read something matches the code (findings 2, 3)

Search: `nur für das Team`, `intern`, `niemand`, `sehen`, `sieht`, `sichtbar`, `privat`, `gelöscht`, `gespeichert`, `keine Daten` in all pages, `static/ccs.js` and API answers.
Rule: compare each hit with the reader of the field: member page, `privacy::export` (`OWN_CLIP`, `OWN_ITEM`), public voting page, YouTube text.
Decision: the data export stays complete, it is a right of the person. The texts change.
The note label and the reject hint say in plain German that the text appears when the person downloads their data. For a clip without a Discord account but with a `broadcaster_id` the hint names the streamer with a linked Twitch account. "Nobody can see it" is allowed only when neither value is set. Use one function with the same ownership rule as the export.
Finding 7 belongs here: the text after an erasure must not claim that nothing at all is stored.

## Class 3: every writer of a code and every state gets a text that is true for it (findings 4, 5)

Search: every `reject(` and its code in `media.rs`, every `failure_code` and reason string, every `match` over `ClipState`, `ProjectState`, `PublicationState` with a `_ =>` arm that ends in user text.
Rule: write a table code or state x source kind x text into the result file and fix each wrong cell.
Too large or empty link downloads: tell the member the real cause. If yt-dlp skipped the file because of `--max-filesize`, use an own code with a text that names the limit from the config. Any other missing file after a link download uses a text about the link, not about an upload.
Existing rows with `file_missing` and a link source must read correctly too, so the text depends on the source kind.
`Skip`: clips in processing get their own text ("werden noch geprüft"). Erased, withdrawn and published keep a final text. Decide each state on purpose, no `_`.

## Class 4: the next step uses the same check as the action itself (finding 6)

Search: every caller of `Step::current`, `next_text`, `step_list`, every use and non-use of `ProjectItem.usable`, and what `projects::exported`, `projects::complete`, `export.zip` and the publish page check.
Rule: a project that is not published and holds an unusable clip gets the step that fixes it: open project, remove the clip; completed project, reopen it, remove the clip, cut again. The primary button follows the same step. `complete` refuses a project with an unusable clip with a German message that names the clip, inside the same transaction as the state change.
Overview, project page and publish page show the same step.

## Low findings, cheap ones only

- 8: a cutter gets no instruction for a page they cannot open; tell them to contact the server owner.
- 9 and 12: typed text outside `[data-row]` (new project title, bulk reason) counts as a draft and stops the reload. Not a field that still holds its original value.
- 10 and 11 stay open.

## Tests

Only where they guard one of these contracts: the reader rule (export vs hint, all four combinations of the two ids), text per code and source kind, `complete` with an unusable clip, page answers for a signed-out thumbnail visit. Database tests run on ionos only, never on this host.

## Before you report

1. Run each search again over the whole branch diff against `origin/main`, not only your commits. Record pattern, members and result per member.
2. List the edge values of every field, code or enum value you add, and the reader of each.
3. Repository checks from the root `CODE-REVIEW.md` section 12 for the touched crates.
4. Look at every changed page and state at 390 and 1280 px yourself: clip page (ok, signed out, gone, file missing), card with note, reject dialog for the three owner cases, rejected clips on the member page, project with an unusable clip in open and completed state, bulk result with a processing clip. The preview runs on ionos, see `STUDIO-NOTES.md` and `/home/nathanael/Documents/claude-config/tools/sichtpruefung/studio-vorschau-ionos.mjs`. The owner's running preview on port 47880 stays untouched.
5. Update `STUDIO-NOTES.md` where it describes changed behaviour.
6. Write `FIX-B-R1-RESULT.md`: result, proof, sweep table, open points. Commit, push, leave the worktree clean.

Out of scope: gate run, main, deploy, live data, `assets/welcome-banners`, `dl-voice`, `serversync/*_publish.rs`, the admin dashboard in `dl-dashboard`.
