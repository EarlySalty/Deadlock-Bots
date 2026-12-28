# Package A: Twitch bot part of the clip studio

Repo Deadlock-Twitch-Bot. Create branch `clips/ccs-stage2` from fresh `origin/main` in your worktree.

Goal: publishing to YouTube, streamer opt-in, automatic clip import and the clip quest work together with the live studio in Deadlock-Bots.

- Source: branch `feat/ccs-rebuild` (1215ba13d, 14 commits, 700 commits behind main, about 21 conflicts). Port its result onto today's main. Main wins wherever it has moved on; do not revive code main removed or undo later fixes.
- Contract and decisions, in the Deadlock-Bots repo at /home/nathanael/.t3/worktrees/Deadlock-Bots/clips-admin-review-03ec8950ce8c515b/.tasks/2026-12-09-ccs-rebuild/: CONTRACT-TB.md, DECISIONS-2026-12-09.md, PLAN.md section 5. Check the port against the real client code there (`rust/bin/dl-bot/src/clip_studio/`, publish.rs and internal.rs), not only against the document. Read only in that repo.
- Data: do NOT add a migration that drops or deletes anything. Leave the old contest and CCS tables in place, unused. Put the drop statements in `.tasks/2026-12-22-clips-stage2/DROP-LATER.sql` for a later explicit yes. New migrations get versions later than the newest on main; keep the role grants working without the drop.
- Remove the old contest code: routes, `!clipcontest`, the pipeline button, the calls to `/internal/master/v1/community-clips`. Old links redirect to the studio.
- The quest "Reiche einen Clip ein" counts manual picks for the studio (decision 23). It must not be assigned while the studio connection is not configured.
- UI: the Community-Clips page in dashboard_v2 matches the dashboard's own components, natural German, all states (loading, empty, error, not configured), checked at 390 and 1440 px in the T3 preview browser. Look at the images.
- Do not merge, deploy, touch the live service, or run anything against the live database or YouTube.

Proof: checks of that repo for the touched crates and dashboard_v2 green; a contract test or local run in which the Deadlock-Bots client format and your endpoints match. List every configuration key and secret NAME both sides need for go-live.
Commit and push small verified states. Final report at most 15 lines: SHA, proof, open points, go-live keys.
