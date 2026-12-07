# CCS link import (Twitch, Medal, YouTube) | state 2026-12-07

## Goal
A member submits a public Twitch, Medal or YouTube (incl. Shorts) clip link in the Community Clip Studio. The Twitch bot downloads the original with its existing yt-dlp and delivers it to the dl-bot media service route, authenticated with the media service token. The clip then follows the normal review flow. Every failure ends as a per-clip reason code that the website shows in German.

## Boundaries
- No new OAuth scope, no app token, no second downloader.
- The queue lives in Postgres (`community_clips.link_imports`). Routes sit behind the existing internal-token middleware.

## Acceptance criterion
One public clip each from Twitch, Medal and YouTube, submitted through the live website, reaches review as a usable clip. One unusable link ends with a German reason on the submit page.

## State
- The website part (reason texts) is merged and live.
- The Twitch bot worker is merged and queued for deploy. Its env keys are applied only after this branch is live.
- This branch (dl-bot queue, routes and migration) is in merge-gate round 2.

## Activation inputs (for the integrator)
- A new approved policy revision with `allow_upload=true` and `allow_link=true`. allow_link requires allow_upload.
- Twitch bot env: `COMMUNITY_CLIPS_MEDIA_SERVICE_TOKEN` (same value as dl-bot) and `COMMUNITY_CLIPS_BROKER_BASE` (loopback broker listener).
- Migration `20261207120000_community_clips_link_imports.sql` runs through the migrator before the dl-bot restart.

## Known gaps to report
- Twitch intents created before deploy stay on the native path; they are not moved to the queue.
- With links enabled, Twitch clips are member-attested like uploads. The broadcaster verification of the native Twitch path does not apply, and the owner should confirm this rights model.

## Gate log
- Website round 1: ALLOW. Twitch bot round 1: BLOCK (unreported post-claim errors, non-2xx upload as success), round 2: ALLOW.
- dl-bot round 1: BLOCK. Classes: policy limits not enforced on delivery, capacity errors settled as media_rejected, admission not checked before spool or at claim, claim ignores kill switches and opt-outs, dedupe identity lost on the link path, stale task doc.
