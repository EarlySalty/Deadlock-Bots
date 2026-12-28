# Fix brief, package B, before gate round 3

Branch `clips/admin-review`, this worktree. Rules: the global CLAUDE.md. Start from open point 1 in
`FIX-B-R2-RESULT.md`. Class: an offered action must be possible in every state in which it is offered.

## Goal

A publication that is private or scheduled and can no longer pass `publications::regate` (a clip is blocked, or a
credit, file or consent changed since the upload) never offers "Planen" or "Sofort veröffentlichen". The page says why
and offers one way out.

## Behaviour (decided)

- `schedule` runs the same check as `regate`, in the same transaction as the state change, and refuses with the usual
  error. One shared check, no second copy of the rule. `visibility_step` keeps its own check at publish time.
- The panel shows, instead of the form: which clips may not be used any more (position and shown name, as on the
  publish page), or, when only the content changed, that details of a clip changed since the upload. One button
  "Video verwerfen" with a confirm text that says truthfully what happens to the private video on YouTube and to the
  uploaded file. Read `publish_cleanup` first and describe only what it really does.
- "Planung aufheben" stays available for a scheduled publication.
- "Video verwerfen" is a new write endpoint with the same guard as `schedule` (`Action::Publish`, revision check),
  reuses `fail_publication` / `mark_failed` with a reason that has a German text in `failure_text`, writes the audit
  entry with the acting person, and publishes the event. The server accepts it only for private and scheduled
  publications that no longer pass the check; everything else is refused with a clear sentence.
- Afterwards the publish page shows "Projekt wieder öffnen" for blocked clips. For the content-changed case the
  project must also have a working next step (new upload); verify, do not assume.
- All callers of `publication_status` (page, `schedule`, `cancel`, `publication_row`) show the same panel, because it
  is replaced live. A clip that gets blocked while the page is open must not leave the old form usable: the server
  refuses, and the answer lets the page show the new state. The rest of the publish page must fit the panel after the
  live replacement too.
- The step list and the "next step" texts for the project must not say "Veröffentlichung ansehen" as the next step
  when the publication is stuck like this; name the real step.
- The failed jobs panel and the automatic scheduler need to handle the new reason.

## Edges

0, 1, 2 blocked clips; credit changed with no clip blocked; scheduled time reached while the panel is open; stale
revision; double click on the button; publication in every other state; a clip deleted completely; people without
`Action::Publish`.

## Checks

Contract test for `schedule` refusing and the way out until a new upload is possible, plus a markup test that the two
buttons appear exactly when the check passes. Format check, clippy, clip studio tests as in `FIX-B-R2.md`; database
tests only on ionos through `test-db-run`; builds through `cargo-slot`. Look at the panel at 390 and 1280 with
`/home/nathanael/Documents/claude-config/tools/sichtpruefung/studio-vorschau-ionos.mjs`, for both cases, opened and
read. `git diff --check`, `gitleaks git --redact`. New commits, no amend. No gate run, no merge.

Write `SWEEP-B-R2.md`: for both classes of `GATE-B-R2-FINDINGS.md` the search pattern run over the whole branch diff
against `origin/main`, the member count, each member fixed or exempt with a reason. Write `FIX-B-R3-RESULT.md`. Then
publish the branch to its remote and report: result, proof, open points, path.
