# CCS link import (Twitch, Medal, YouTube) | state 2026-12-07

Brief: T3 orchestrator thread 9fa84efd-f86a-4fc1-8a35-d16bccb7fce2 (owner decision 2026-12-06: reuse B's yt-dlp, deliver over the media service route with COMMUNITY_CLIPS_MEDIA_SERVICE_TOKEN; no new OAuth or downloader).

## Commits (not yet gated, not pushed)
- A Deadlock-Bots `feat/ccs-link-import-a` 0dd1cda7 (worktree ~/.worktrees/ccs-link-import-a). Queue SQL lives in `crates/dl-community-clips/src/delta_link_queue.rs`, routes in `bin/dl-bot/src/community_clips_runtime/delta_web_link_import.rs`, migration `20261207120000_community_clips_link_imports.sql`.
- B Deadlock-Twitch-Bot `feat/ccs-link-import-b` 1dc395563 (worktree ~/.worktrees/ccs-link-import-b). Worker `crates/tb-social-media/src/community_link_import.rs`, spawned in tb-bot main.rs after social_clip_preview_worker.
- W Website `feat/ccs-link-import-w` 090ee6e (worktree ~/.worktrees/ccs-link-import-w). German reason texts in dl-landing delta-web-submit.mjs, reason_code in validateStatus.

## Verified
- A: clippy -D warnings on dl-bot, dl-community-clips and dl-community-clips-media is clean except for the existing lint in rang_guide_publish.rs:1255.
- A: DB tests ran through test-db-run with `cargo-slot test -p dl-community-clips -p dl-community-clips-media -- --include-ignored --test-threads=1`. All suites pass, including the new delta_link_queue test.
- B: clippy -D warnings on tb-social-media and tb-bot is clean. The 3 unit tests for community_link_import pass.
- W: `npm test` 10/10 passes and `vite build` succeeds.
- Wire contract checked side by side:
  - B reads `data.job`; `max_bytes` is a string.
  - Header names and PUT path match on both sides.
  - Same broker listener as the publisher, so the same COMMUNITY_CLIPS_BROKER_BASE works.
  - No outer body limit applies.

## Uncommitted in A
- `bin/dl-bot/src/community_clips_runtime/delta_web_link_import.rs`: appended test `canonical_link_round_trips_for_real_url_shapes`. It is not formatted (rustfmt was missing from PATH; use `export PATH=$HOME/.cargo/bin:$PATH`). It may need `url` as a dev dependency or a switch to `reqwest::Url` or a string check. Its run was cut off by the usage limit; rerun with `cargo-slot test -p dl-bot --bin dl-bot canonical_link_round_trips`.

## Next steps
1. Finish the round-trip test above. If a URL shape fails, fix `link_uri` or the B host allowlist, then commit.
2. Add a DB test that drives `submission::submit_attested` for a Link snapshot: provider `upload`, upload_id None, against the real consume trigger. No existing test does this; clone the setup from delta_privacy_reimport.rs. This is a blocking risk because the finalize path has never run.
3. Write `ACTIVATION-INPUTS.md` and `INTERFACE-CHANGES.md` in this task dir and send them to the orchestrator. Do not change config yourself; the integrator is activating CCS.
   - A new approved policy revision with `allow_link=true`. It requires allow_upload, and the guard trigger forbids editing approved revisions.
   - B env: COMMUNITY_CLIPS_MEDIA_SERVICE_TOKEN (same value as A's) and COMMUNITY_CLIPS_BROKER_BASE (loopback broker).
   - CCS runtime active.
4. Run `gate-review --repo <worktree> --base origin/main` for A, B and W, with a fresh fixer per round. Rebase only before merge. Check W in the browser with Moli (rolle-sicht-pruefer).
5. After ALLOW, deploy:
   - A via its wrapper (memory note dl-bot-build-und-deploy).
   - B via deploy-queue (skill deploy-restart-selbstdienst).
   - W via the dl-landing deploy path.
6. Live proof (public Twitch clip, Medal and YouTube Shorts), then delete the test submissions. Earlier check: the CCS runtime is off and B logs "Community publisher disabled: invalid configuration", so report it as blocked if that is still true.
7. Update /home/nathanael/repos/Deadlock-Brain/.tasks/2026-11-25-community-clip-studio/TODO.md and write the final report.
   - Include the TESTNACHWEIS line and the clippy baseline.
   - Note that pending Twitch intents created before deploy are not moved to the new queue.
   - Note that `Limit` is shown to members as media_rejected.
