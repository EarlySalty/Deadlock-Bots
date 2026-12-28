# Fix brief, package B, gate round 2

Findings: `GATE-B-R2-FINDINGS.md`. Branch `clips/admin-review`, this worktree. Rules: the global CLAUDE.md.

## Class 1: an offered action must be possible in every state in which it is offered

Rule: `set_items` rejects only unusable clips that are NOT yet in the project. Clips already in it may stay, move or be
removed, so two or more blocked clips can be removed one after another. Export, complete and publish keep refusing
blocked clips.

- Read the current items inside the same transaction, after `bump` holds the project row and before the DELETE.
- Unknown clip ids and clips of another guild stay rejected. Check that no database constraint or trigger blocks it.
- Edges: 0, 1, 2 and all clips blocked; reorder with a blocked clip; add a usable clip next to a blocked one; add a
  blocked clip; the last clip removed (which step is next then?); a completed project that must be reopened first;
  stale revision.
- Members of the class: every action offered by `step_action`, `fix_action` and the publish page. For each, name the
  state in which it is offered and the server check behind it, and show that they agree with two blocked clips.
  Search: every `Error::Unusable` in `dl-clip-studio` and `dl-bot/src/clip_studio`, and every reader of
  `ProjectItem.usable`.
- Extend the store's contract test with the case of two blocked clips.

## Class 2: output of a foreign program is matched against its real output

- Split on carriage return and newline. Check the title line `ddc-title=` for the same mistake.
- Reproduce with the real `yt-dlp` (`~/.local/bin/yt-dlp`) and the exact arguments of `download()` against a local file
  server with a small generated file. Record exit code and raw bytes (`od -c`). If the exit code is not 0, `run` returns
  an error and the reason becomes `download_failed`: then that path needs the right reason too. Cover separate video
  and audio where only one of them is too large.
- Use the recorded bytes as the fixture of the unit test.
- Members: every place in `clip_studio` that parses output of `yt-dlp`, `ffmpeg` or `ffprobe`.

## Checks

- Format check, clippy for `dl-bot` and `dl-clip-studio` with all targets, the clip studio tests. Database tests run
  only on ionos through `/home/nathanael/Documents/claude-config/tools/test-db/test-db-run`, never on this host. Builds
  go through `cargo-slot`.
- If page markup changes, look at it at 390 and 1280 with
  `/home/nathanael/Documents/claude-config/tools/sichtpruefung/studio-vorschau-ionos.mjs`.
- `git diff --check` and `gitleaks git --redact`. New commits, no amend. Do not run the gate and do not merge.

Write `FIX-B-R2-RESULT.md`: per class the search, the member count, each member fixed or exempt with a reason, and the
proof. Then push `clips/admin-review` and report: result, proof, open points, path.
