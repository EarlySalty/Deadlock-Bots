# WORKER DB-C report

Package: dl-bot `clip_studio` module, internal broker API, gateway membership, static assets, closing the DB-B gaps.

## Commits

- `62cc15c5` adds the runtime section `clip_studio` and the `ddc_session` secret names.
- `307ca2f1` adds gateway member chunking, `members_complete`, the REST fallback and the tri-state `membership`.
- `1753e6ba` adds the erasure replay and registers the personal columns in the privacy registry (the DB-B gaps).
- `b275b5f4` adds the dl-bot `clip_studio` module (web, API, jobs, media, publish, Discord, internal API) and wires it into `main.rs`.
- `789f2e91` fixes three self-review findings:
  - Discord IDs in the settings selects are sent as strings (`Number()` lost precision above 2^53).
  - The project revision is synced to the reorder section.
  - The reorder focus has a fallback.
  - The header is sticky only from 760 px, so phones keep exactly one sticky bar (bulk).

## Routes and ports

- **Public listener** `CLIP_STUDIO_BIND`, default `127.0.0.1:8809`.
  - Pages under `/community-clips`:
    - `/`, `/einreichen`, `/abstimmung`, `/abstimmung/{publication}`, `/meine-clips`
    - `/studio`, `/studio/projekte/{id}`, `/studio/veroeffentlichen/{id}`, `/studio/einstellungen`
    - `/community-clips` itself redirects to `/community-clips/`.
  - JSON API under `/community-clips/api`:
    - `/events` (SSE)
    - `/uploads`, `/uploads/{id}` (GET status, PUT chunk)
    - `/clips/link`, `/clips/upload`, `/clips/bulk`
    - `/clips/{id}/row|media|poster|withdraw|moderate|notes`
    - `/projects`, `/projects/{id}`, `/projects/{id}/items|complete|export.zip`
    - `/publications`, `/publications/{id}/row|schedule|cancel`
    - `/settings`
    - `/me/consent/revoke`, `/me/erase`, `/me/export`
    - `/votes/{publication}`
  - Static files `/community-clips/static/ccs.<sha12>.css|js`. They are served immutable for one year and are gzipped at 2.7 KB (CSS) and 3.2 KB (JS).
- **Internal routes** on the existing master broker listener, under the prefix `/internal/master/v1/ccs`: `opt-ins`, `clips`, `consents`, `media/{id}`. They require loopback plus `X-Internal-Token`.
- **Pages load** `/brand/tokens.css`, `/brand/nav.css` and `/brand/nav.js` from the user host.

## Config keys

These come from the runtime section `clip_studio` in `settings_catalog.tsv` and are all protected:

- `CLIP_STUDIO_ENABLED`, `CLIP_STUDIO_GUILD_ID`, `CLIP_STUDIO_BIND`
- `CLIP_STUDIO_PUBLIC_ORIGIN`, default `https://deutsche-deadlock-community.de`
- `CLIP_STUDIO_STORAGE_ROOT` (required when enabled)
- `CLIP_STUDIO_MAX_UPLOAD_BYTES` (default 2 GiB)
- `CLIP_STUDIO_DISK_RESERVE_BYTES` (default 5 GiB)
- `CLIP_STUDIO_CLAMD_SOCKET`
- `CLIP_STUDIO_YTDLP_PATH`, `CLIP_STUDIO_FFPROBE_PATH`, `CLIP_STUDIO_FFMPEG_PATH` (the ffmpeg key is new)
- `CLIP_STUDIO_TB_API_BASE`, `CLIP_STUDIO_TB_DASHBOARD_URL`
- `CLIP_STUDIO_PROBE_TIMEOUT_SECONDS` (default 60), `CLIP_STUDIO_DOWNLOAD_TIMEOUT_SECONDS` (default 1200), `CLIP_STUDIO_SCAN_TIMEOUT_SECONDS` (default 600), `CLIP_STUDIO_HTTP_TIMEOUT_SECONDS` (default 30); 0 is rejected by config validation

Secrets are read by name only, from the Infisical snapshot:

- Session: `AUTH_SESSION_SECRET`, then `JWT_SECRET`, then `SESSIONS_ENCRYPTION_KEY`
- `VIRUSTOTAL_API_KEY`
- the broker token chain

Without a session secret, login stays locked and an error is logged.

## Contract file

`.tasks/2026-12-09-ccs-rebuild/CONTRACT-TB.md` covers both directions dl-bot to TB, with JSON shapes and error codes.

## Live-proof checklist (integrator)

1. Infisical holds the session secret (one of the three names), `VIRUSTOTAL_API_KEY` and the broker token. Check by name only.
2. Install `yt-dlp`, `ffprobe` and `ffmpeg`, and set the paths if they are not on PATH.
3. Enable clamd. Raise `StreamMaxLength` to at least `CLIP_STUDIO_MAX_UPLOAD_BYTES`; otherwise clips end up in quarantine.
4. Set `CLIP_STUDIO_STORAGE_ROOT` to a disk with space, writable by the dl-bot user.
5. Add a Caddy route `/community-clips*` to `127.0.0.1:8809` on `deutsche-deadlock-community.de`. Do not add it to the admin host.
6. Set `CLIP_STUDIO_ENABLED=true` and restart dl-bot. The log must show the Clip Studio listener bind and no "Clip Studio nicht gestartet".
7. In the browser, load `/community-clips/` at 390, 1280 and 2560 px. Check the login, submitting a link and a file (upload resume after an abort), the pool filters, the bulk bar at 390, the project reorder (up and down buttons), the export ZIP, the publication and the vote.
8. Check the TB side against CONTRACT-TB.md: a private upload, the switch to public, then the announcement, the creator DMs and the vote close with the Top 3 post.
9. Leave a member from the server and check that `consent::member_left` fires (gateway listener).

## Open points and my own decisions

Decisions I made myself, not taken from the brief:

- Clips below 720p, unprobeable clips and infected clips become `blocked`.
- A persistent clamd failure or an unknown VirusTotal result moves the clip to quarantine. The team gets a `team_notify` for ready and quarantine clips.
- The TB upload id is the publication id. The publish tick runs in the fast job loop, and cleanup of failed publications runs through the `publish_cleanup` job.
- When the kill switch is on or a channel is not set, outward jobs retry; they are not dropped. Retries back off by attempts × 30 s, capped at 15 min.
- The submit panel is an outbox job with ref = channel id. The same channel is never posted to twice, because the job is unique per kind and ref.
- Failed creator DMs are logged, not retried.
- A manual consent is reused when it is active on the current license version.
- Bulk actions take at most 50 clips. Tags: at most 10, each at most 32 characters.
- Clip media can be viewed by the pool roles and by the creator. Final videos are stored at `finals/{upload_id}.mp4`.
- The schedule input uses Berlin local time; "Sofort veröffentlichen" publishes right away.
- If no display name is present, the credit name falls back to "Community-Mitglied".
- An error in `clip_studio::start` is logged and does not stop dl-bot. The rest of the bot keeps running, and the Clip Studio stays off.
- The erasure (`/me/erase`) runs `privacy::erase` in a transaction. Files are removed later by the daily retention sweep.

Open points:

- PLAN section 4 names four internal dl-bot routes. The TB dashboard wish "own clips list with select/withdraw" (PLAN line 79) would need more: `GET /clips?broadcaster_id=` and `POST /clips/{id}/withdraw`. I did not build them; TB-B has to ask for them.
- The contract has no thumbnail upload. PLAN mentions a thumbnail, but the brief does not.
- The brand elevator rail (`nav.js`, fixed at the left edge) sits over the content gutter, as on the other brand pages. Check this in the browser pass.

- The vote page needs up to 4 queries (publication, items, tally, my vote). This is acceptable at the current size.
- Nothing has been checked live yet: no browser pass, no Caddy route, no TB counterpart. Per the user decision, no test suites were run. The auth/role matrix tests in `auth.rs` only compile.
- Existing clippy findings outside this package are unchanged: `team_applications.rs`, `gateway.rs:852`, `tempvoice/interface.rs` and `rang_guide_publish.rs`.

Branch `feat/ccs-rebuild`, verified code head `789f2e91`. Checks: `cargo check -p dl-bot` green. clippy (dl-bot, dl-clip-studio, dl-core, dl-discord, all targets) shows only the baseline findings (rang_guide_publish, team_applications, gateway fixture function, tempvoice). `cargo fmt --check` green. Tests not run.
