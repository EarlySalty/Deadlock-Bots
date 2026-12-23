# Result, package B, fix before gate round three

## Result

A private or scheduled publication that fails the shared check no longer offers "Planen" or "Sofort veröffentlichen".
The panel names the blocked clips or the changed content and offers "Video verwerfen". `schedule` runs the same check
in the same transaction. Commits `577715d41`, `e9a29f3fd`, `9c124e86f`.

## Checks on `9c124e86f`

| Check | State |
|---|---|
| `cargo fmt --check` for `dl-clip-studio`, `dl-bot` | clean |
| clippy, both crates, all targets, `dl-bot/ccs-preview` | exit 0, no clip studio warning |
| `dl-clip-studio` tests including ignored, on ionos | 6 unit and 17 contract tests passed |
| `dl-bot` `clip_studio` tests including ignored, on ionos | 19 passed |

## Browser, preview on ionos

- Clip withdrawn while the publish page was open: "Planen" gave 409, the panel was replaced live with the blocked clip
  and "Video verwerfen", with the stale toast. Discard gave 200, the page offered "Projekt wieder öffnen".
- Blocked, private: read at 390 px. The 1280 px image was read only on the build before the button spacing fix.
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
| Other publication states | contract test for a second discard; `discard` accepts only private and scheduled |
| Passing publication | contract test (`StillPublishable`) |
| Deleted clip | contract test, including refusal of a new upload of the old cut |
| Without `Action::Publish` | code path: page gate, `write_guard` and `read_guard` on all four handlers |
| Discarded job in the scheduler | code path: `visibility_step` returns done outside `going_public` |

## Open points

1. The confirm text says the private video is deleted on YouTube. `cleanup_step` calls the Twitch bot delete endpoint
   and counts 404 as cleaned. That endpoint exists only on unmerged branches of Deadlock-Twitch-Bot
   (`clips/ccs-stage2`, `feat/ccs-rebuild`), so it has to be live before the sentence holds.
2. A clip deleted from a completed project before any upload still allows uploading the old cut: there is no
   publication to compare against.
3. clippy with `-D warnings` stops in crates this fix does not touch.
4. A new upload with YouTube publishing enabled was not run in the preview.
5. This worker ran on Sonnet, which the global rules exclude.
