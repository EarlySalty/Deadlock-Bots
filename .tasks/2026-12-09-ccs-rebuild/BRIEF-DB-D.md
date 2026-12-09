# Worker brief DB-D: dl-bot contract additions for TB (streamer clip list, withdraw, poster, upload thumbnail)

Repo/worktree: /home/nathanael/.worktrees/Deadlock-Bots-ccs-rebuild, branch feat/ccs-rebuild. Read in this folder: CONTRACT-TB.md (section C is your spec), WORKER-DB-C.md, WORKER-DB-B.md, PLAN.md sections 3-4.

## Goal
dl-bot serves contract section C: streamer clip list with usages, streamer poster, streamer withdraw (broker routes, same auth/loopback rules as section A), and the owner can upload a thumbnail with the final MP4; publish jobs pass `thumbnail_url` and the broker serves it. TB-B builds the other side in parallel against the same contract, so do not change the contract shape; if something in it is impossible, write the exact deviation into CONTRACT-TB.md section C and say so in your report.

## Scope
1. `dl-clip-studio`: broadcaster-keyed list (keyset 50, newest first, usages joined) and withdraw, reusing existing store functions where possible.
2. dl-bot `clip_studio`: the three broker routes, thumbnail upload in the project/final upload flow (resumable path in `upload.rs`, image type and size checks), `media/{publication_id}/thumbnail` route, `thumbnail_url` in the YouTube upload POST.
3. Privacy/retention: thumbnail files fall under the same retention and erasure as the final MP4.

## Not in scope
Twitch-Bot, Website, Caddy, deploy.

## Checks
No test-suite runs (user decision). cargo check, clippy -D warnings (no new warnings) on touched crates, cargo fmt --check.

## Report
WORKER-DB-D.md: routes, files, deviations, what to prove live. Last line: branch, head SHA, checks state. Commit and push to origin feat/ccs-rebuild, never merge.
