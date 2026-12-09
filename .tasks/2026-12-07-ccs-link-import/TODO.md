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
- dl-bot round 1 fix found a live defect on main: the applied `web_media_receipts_source_id_shape` CHECK uses `{1,256}`, above the Postgres regex repetition limit of 255, so every receipt insert fails (production table has 0 rows; reproduced with `SELECT 'a' ~ '^[[:graph:]]{1,256}$'`). The branch migration replaces the constraint with a length bound plus `^[[:graph:]]+$`. No other migration has a repetition count above 255.

### Integrator twin sweep before round 2 (over `git diff origin/main...HEAD`)
| Class | Search pattern | Members | Result |
|---|---|---|---|
| Limits on delivery | every handler that writes a delivered original | 1 (`deliver`) | fixed: min(policy, store) bound before spool, duration bound via `bound_duration` |
| Error classification | every `Err(` arm after `import_link` and every early return in `deliver` | 6 arms, 4 early returns | fixed; early spool errors keep the lease, worker reports `download_failed` (retry) by contract |
| Admission | every claim and spool entry | 2 (`claim_job`, `deliver`) | fixed |
| Claim re-checks | every query that hands out a lease | 1 (`claim`) | fixed; `leased` relies on runtime `live()` kill switch and `submit_attested` policy checks, exempt |
| Link identity | every `INSERT INTO community_clips.link_imports` and every dedupe query on `guild_clips` | 1 insert (`create`), 2 dedupe queries (`create`, `submit_attested`) | fixed; cancel, expiry and erasure scrub via triggers and sweep |
| Token redaction | every struct holding `lease_token` with `Debug` | 1 (`Claim`) | fixed; `Failure` has no `Debug` |
- dl-bot round 2: BLOCK. Class: disk capacity reported as `Error::Limit` and settled as a media defect (stage, chunk write, admission). Fix: `require_disk` reports `Busy` (transient, 503 media_busy, link lease released).

### Integrator twin sweep before round 3
| Class | Search pattern | Members | Result |
|---|---|---|---|
| Disk capacity as Limit | every caller of `require_disk` / `require_disk_admission` and every downstream `Busy`/`Limit` mapping | 4 producers (admission, chunk append, stage via finish_upload and finish_import_inner), 6 mappers (import_link, deliver, admitted, binding `me`, c_media_wiring, api `err`) | producers fixed; mappers already route `Busy` to release/503/retry; overflow `Limit` exempt (bounded by max_upload) |
