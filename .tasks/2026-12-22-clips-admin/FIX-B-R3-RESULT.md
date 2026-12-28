# Result, package B, fix before gate round three

## Result

A private or scheduled publication that fails the shared check no longer offers "Planen" or "Sofort veröffentlichen".
The panel names the blocked clips or the changed content and offers "Video verwerfen". `schedule` runs the same check
in the same transaction. Commits `577715d41`, `e9a29f3fd`, `9c124e86f` and one test commit after them.

## Checks on the final code

| Check | State |
|---|---|
| `cargo fmt --check` for `dl-clip-studio`, `dl-bot` | clean |
| clippy, both crates, all targets, `dl-bot/ccs-preview` | exit 0, no clip studio warning |
| `dl-clip-studio` tests including ignored, on ionos | 6 unit and 17 contract tests passed |
| `dl-bot` `clip_studio` tests including ignored, on ionos | 19 passed |
| `git diff --check origin/main...HEAD` | clean |
| `gitleaks git --redact` over `origin/main..HEAD` | no leaks |

## Browser, preview on ionos

- Clip withdrawn while the publish page was open: "Planen" gave 409, the panel was replaced live with the blocked clip
  and "Video verwerfen", with the stale toast. Discard gave 200, the page offered "Projekt wieder öffnen".
- Blocked, private: read at 390 px, and at 1280 px on the final code.
- Project of the blocked publication, final code, 1280 px: step five reads "Video verwerfen" with
  "Zur Veröffentlichung"; the studio overview names discarding the old video as the next step.
- Content changed, scheduled: read at 1280 and 390 px. After discard the project page shows step five,
  "Fertiges Video hochladen".

## Edges

| Edge | Proof |
|---|---|
| 0 blocked, content changed | browser, contract test |
| 1 blocked | browser |
| 2 blocked | browser, contract test |
| Scheduled time reached while the panel is open | code path: `begin_public` raises the revision and publishes the event |
| Stale revision | contract test (`Conflict`) |
| Double click | code path and contract test: the second request meets a changed revision or state |
| Uploading, going public, public, failed, cleaned | contract test: no blocker, so no button, and `discard` refuses |
| Passing publication | contract test (`StillPublishable`) |
| Deleted clip | contract test, including refusal of a new upload of the old cut |
| Without `Action::Publish` | code path: page gate, `write_guard` and `read_guard` on all four handlers |
| Discarded job in the scheduler | code path: `visibility_step` returns done outside `going_public` |
| Failed jobs panel | code path: it lists dead outbox jobs only; discard queues only the cleanup job |
| New upload after discard | contract test: a new publication is created, directly or after reopening |

## Open points

1. Closed after this report: deleting a clip is recorded for every open or completed project that held it, raises the
   project revision and sends the event. Completed projects without an active video reopen. `complete` refuses until a
   package without the deleted clip was loaded, and a package that was already loading during the deletion does not
   count. Contract tests: `deleting_a_clip_reopens_completed_projects_without_a_video_contract`,
   `deleting_a_clip_of_an_open_project_requires_a_new_package_contract`,
   `a_clip_deleted_under_a_private_video_requires_a_recut_after_reopening_contract`. The server cannot look inside an
   uploaded file, so it trusts that the cutter used the new package.
2. Deploy order: the confirm text says the private video is deleted on YouTube. `cleanup_step` counts a 404 from the
   Twitch bot as cleaned. Upload and delete endpoints both exist only on unmerged branches of Deadlock-Twitch-Bot
   (`clips/ccs-stage2`, `feat/ccs-rebuild`); they have to go live together.
3. clippy with `-D warnings` stops in crates this fix does not touch.
4. A new upload with YouTube publishing enabled was not run in the preview.
5. This worker ran on Sonnet, which the global rules exclude.

## Browser check after `c02b6aef7`

Throwaway preview on ionos, sample data, deletion and discard states simulated there.

- Read at 1280 and 390 px: projects 2 and 6 with their publish pages, clip 22 (rejected), studio overview; at 390 px also project 4.
- Flow by real clicks: discard, reopen, load the package, "Abschließen" available again.
- Found and fixed: a discarded video was headed "Fehlgeschlagen", linked to the deleted YouTube video and still showed its
  planned date. It now reads "Verworfen" without link and date.
- Found and fixed: between 1100 and 1280 px the user name slipped below the logo. Measured afterwards at 1000, 1180, 1279,
  1280, 1300 and 1440 px for owner, moderator, cutter and member: no overlap, no horizontal scrolling.
