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
10. After the restart the dl-bot log shows five lines `Clip Studio: externe Route erreichbar` (`route_probe.rs`, see docs/community-clips-externe-routen.md); any `externe Route fehlt` or `nicht erreichbar` line names the missing route.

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

## Gate round 2 fix

Ledger: 34 lines in `~/.claude/gate-learning/ledger.jsonl` (round 2, feat/ccs-rebuild).

- 1, 2 (sichtpruefung): not runnable, blocker. The `ccs-bots` target in `claude-config/tools/sichtpruefung/ziele.json` serves `service/static/community-clips`, which this branch deletes. The new pages are server-rendered by dl-bot (`clip_studio/pages`) and need Postgres (`StudioDeps.pool`, settings, sessions), the serenity HTTP client for membership and a Discord session. There is no DB-free preview mode, so the target cannot be repointed without a fixture backend. Needs a decision: a preview binary with a fixture DB, or a walk against the deployed service. ziele.json left unchanged.
- 3, 5, 16: `pages::fallback` on the public router renders the styled 404 "Seite nicht gefunden" (JSON 404 under `/community-clips/api/`). `PagePath`/`PageParams` turn path and query rejections into the same page.
- 4, 9: `export_zip` and `export_me` redirect to login when anonymous or 401, otherwise render "Download nicht möglich" with a way back. No JSON on navigation.
- 10: legacy redirects list exact old paths only (`/{guild}`, `/{guild}/`, `/{guild}/ops.html` for the configured guild, `/submit/index.html`, `/studio/login`, `/studio/oauth-complete`). Every page registers its trailing-slash variant via `page_route`.
- 6, 8: `store::usable_clip()` is the one predicate (ready or published, media present, consent valid) for export and publication bindings. `publications::create` refuses an empty project. Retention keeps clips of going_public publications and of completed projects.
- 7: checkbox "Ohne Namensnennung" on link and upload forms, stored as `clips.credit_hidden` and copied to `publication_items`. Description, announcement, vote choices and results use `public_name()`/`public_credit()` ("Clip N").
- 11, 13, 14, 15: `docs/community-clips-externe-routen.md` records the Website routes with the live check (re-run 2026-12-09: tokens.css, nav.css, nav.js 200, login 302, /beitreten/ 200). `ccs.css` declares token fallbacks under `:where(:root)` so pages keep their look without `/brand/tokens.css`.
- 12, 19, 21, 30: upload and visibility steps fail terminally after `publish_timeout_seconds` (runtime config, default 24 h), with `failure_reason` shown in the studio next to the existing retry action. Non-retryable 4xx from TB fail at once. Retries while the studio is disabled use `outbox::defer` and do not count attempts.
- 20: `tick` CASes scheduled to `going_public`. A separate `publish_visibility` job calls YouTube and `mark_public` finalizes keyed on state. Failures retry and fall back to private with `visibility_failed`.
- 17: no tombstone store outside the restored DB exists in this repo (dl-community tombstones live in `core.user_privacy`, same DB). The claim in commit 1753e6b ("a restored backup cannot bring erased data back") is wrong: the replay only re-applies erasures whose rows in `clip_studio.erasures` survived the restore. Cause filed in `claude-config/orchestrierung/OFFENE-URSACHEN.md`.
- 18: `submit_panel` deletes the old `clip_submission_v1` panel message and its `bot.persistent_views` row, then posts the new panel with "Clip einreichen" and `streamer_suggest::panel_button()`.
- 22, 23, 28, 33: rebuild migration edited in place: `clips_live_source_idx` partial unique over non-terminal states, `outbox_pending_idx` over `done_at IS NULL`. Enqueue uses the matching `ON CONFLICT ... WHERE`. Moderation maps 23505 to `Duplicate`. The DB-D migration has no unique constraint and stays unchanged.
- 24: media `finish` removes the work dir only after `set_media`; on other errors the file is moved back.
- 25: the ZIP stream ends with an I/O error when `write_zip` fails, and missing media is checked before the 200.
- 26: upload answers with an error when staging fails.
- 29: description truncated to 5000 bytes on a char boundary.
- 34: CSV fields starting with = + - @ tab CR get a ' prefix.
- 31: no defect: no deployed `config/bot.toml` under `/opt/deadlock/bots/releases` (current included) contains a `community_clips` section.
- 27, 32: open (LOW).

Checks: compile check of dl-bot, dl-clip-studio, dl-core with tests clean; rustfmt on touched files; clippy result in the commit. No Moli walk: no server for the new pages (see 1, 2).

## Gate round 2b

- Preview: feature `ccs-preview` in dl-bot (`rust/bin/dl-bot/src/clip_studio/preview.rs`), never part of the release build. Build: `cd rust && cargo build -p dl-bot --features ccs-preview`; start: `rust/target/debug/dl-bot ccs-preview --port 47811 --brand /home/nathanael/repos/Website/dl-brand`. Private Postgres 16 (initdb under /tmp, timescaledb, all migrations), seeded clips in every state, two projects, one public publication with votes, serenity cache guild with owner/cutter/moderation/member, fake Discord REST (404 10007 for outsiders, 403 for user …006 = membership unknown), JWT key `ccs-preview-only-key-not-a-secret`, jobs off. Ready in about 5.4 s.
- ziele.json (claude-config commit 1f53db9): `ccs-bots` now starts the preview from `{repo}`, deckt `^(service/static/community-clips/|rust/bin/dl-bot/src/clip_studio/)`, product walk over 9 pages and 8 states (anonym, aussenstehend, unbekannt, mitglied, moderation, cutter, owner, abgelaufen) with ddc_session cookies, belege on auth.rs and preview.rs, zustandsquelle on `enum Access`. `ccs-live` unchanged (production URLs, old paths until deploy).
- fuer-kritiker.mjs at HEAD: STATUS geprueft, 12 shots 0 findings, product walk 42 combinations, 0 violations.
- Moli screenshots 390/1280/2560, 66 shots: /tmp/claude-1000/-home-nathanael-repos-Deadlock-Bots/5b87eb54-d4b2-4f6e-82ec-d677c84cb0e2/scratchpad/shots (timings.json).
- Timings: server first byte 2-17 ms per page logged in as owner; DOMContentLoaded in Moli 36-195 ms (Moli reports no paint entries, DCL used as first-paint bound). All under 500 ms; no horizontal overflow at any width.
- Defects fixed: nav offered Einreichen to outsiders/unknown membership whose page refuses it; content under the brand menu rail at max 640 px; placeholder text of cards without media sat under the selection checkbox.

## UI polish

- Studio pool: card grid, 1 column at 390, 2 from 700, 3 from 1100, 4 from 1800, 5 from 2200 px. The main area widens to 2400 px only on pages with the grid. Each card has a 16:9 poster, a title with a badge, one meta line, a note preview clamped to two lines, and tag chips. The footer is pinned to the bottom with the small moderation buttons and a closed disclosure, "Notiz oder Tags hinzufügen" or "Notiz und Tags ändern". An empty footer is hidden. Bulk checkboxes and the bulk bar are unchanged.
- Vote page: added a gap between the form and "Zwischenstand", and the submit button now sizes to its text (`.ccs-stack > .ccs-btn`). The closed vote shows "Ergebnis" as a ranked list for members who did not vote, and "Ergebnis" instead of "Zwischenstand" for those who did. The preview seed gained publication 2 ("Woche 47", closed, three votes, no vote from Lena) so this state can be walked.
- Navigation: tabs wrap and the scroll strip is gone, so every tab is visible at 390. Content and header start at `max(gutter, rail)`: 64 px at ≤640 px against the rail ending at 49 px, and 72 px above that against the rail ending at 58 px (measured in the walk). At ≤640 px the header is compact: smaller brand and tab padding, and "Anmelden" instead of "Mit Discord anmelden".
- File picker: the native input is visually hidden. The visible part is a German "Datei auswählen" button plus a file-name line ("Keine Datei ausgewählt"), with a focus ring on the button and the name reset on form reset. Used on Einreichen and Veröffentlichen (video and thumbnail).
- Header names: the preview members are now Jonas (Owner), Mara (Cutter), Deniz (Moderation) and Lena (Mitglied). The JWT cookies in ziele.json were re-signed with these names (outsider Timo, unknown Alex), and the `belege` pattern was updated. The header shows the name once plus the role chip once.
- Meine Clips rows: source with badge, meta "#id · date · duration", and a small "Zurückziehen" button on the same line, right-aligned.
- Smaller fixes: the new-project placeholder is now "Projekttitel" (the old one wrapped at 390); filter fields are capped at 18rem.
- Size: ccs.css 3.4 KB gzip, ccs.js 3.4 KB gzip.
- Screenshots (Moli, 26 page/state combinations at 390/1280/2560, 78 shots, no horizontal overflow): /tmp/claude-1000/-home-nathanael-repos-Deadlock-Bots/5b87eb54-d4b2-4f6e-82ec-d677c84cb0e2/scratchpad/shots-polish. Contact sheets: /tmp/claude-1000/-home-nathanael-repos-Deadlock-Bots/5b87eb54-d4b2-4f6e-82ec-d677c84cb0e2/scratchpad/sheets.
- produkt.mjs ccs-bots against the preview: all combinations OK, 0 missing.
- Open: Moli paints the primary button on the vote page in two tones. Probes show the cause is the brand menu rail (`/brand/nav.js`, `.brand-elevator-call`): its outer box-shadow together with `transform: translateY(-50%)` bleeds into the paint. Removing either one makes the artifact disappear (probes f and g in the scratchpad). The rail lives in dl-brand and is outside this branch. A check in Chrome is still open.

## Gate round 3 fix

Brief: FIX-GATE-R3.md. Ledger: 72 lines (round 3) in ~/.claude/gate-learning/ledger.jsonl. Ursache block: AUDIT-2026-12-09.md, last section.

- 1, 2: fuer-kritiker.mjs gave the server 25 s, the incremental dl-bot debug build needs about 111 s. Start window now 600 s including the build, stderr tail in the error (claude-config `tools/sichtpruefung/fuer-kritiker.mjs`).
- 23, 24, 45: outbox lifetime. Migration `20261209150000_clip_studio_outbox_lifetime.sql` (first_due_at, failed_at, index). Bounds from runtime config `CLIP_STUDIO_JOB_MAX_ATTEMPTS` (1000), `CLIP_STUDIO_JOB_MAX_AGE_SECONDS` (7 d), `CLIP_STUDIO_POST_MAX_AGE_SECONDS` (24 h). Past the bound a job is finalized (media job rejects the clip with `processing_failed`, upload and visibility jobs fail the publication) and marked failed; Discord posts past their limit are dropped. Owner sees them under "Abgebrochene Hintergrundaufgaben" in the settings. Cleanup uses the same bound.
- 26: every enqueue runs inside the state-change transaction (`outbox::enqueue_now`): publication create, mark_failed, begin_public, clip insert, set_media, settings channel change.
- 30: mark_cleaned keeps failure_reason.
- 33: video_id stored as soon as TB reports it; cleanup deletes by video_id or by publication_id (new `DELETE /internal/ccs/youtube/uploads/{publication_id}` in CONTRACT-TB section B).
- 22, 31, 34, 39, 40, 60: one helper (`public_credit_name`, `shown_credit_name`, "Ohne Namensnennung"); export file names, credits.csv, manifest (`credit_hidden`), cut notes, description template, checklist text, order and publish views, team notify; SQL `btrim` rule matches Rust.
- 21, 42: retention keeps media while a publication is pending or a project is not final. 43: set_items uses `usable_clip()`.
- 25, 46: only `media.<ext>` counts as staged; the work dir is cleared before each download attempt.
- 27, 48: CONTRACT-TB states include going_public, time-based give-up, outbox bounds, processing_failed reason.
- 28, 32: download attribute removed.
- 29, 49: Meine Clips rows show poster, source link, note, date, duration; no raw ids in member pages.
- 35: "Projekt wieder öffnen" (POST /projects/{id}/reopen, only without an active publication); publish page and regate_failed text point to it.
- 36: unknown stored ids stay as their own option; without guild cache the page shows a notice, the button is disabled and the API answers 503.
- 37, 47: docs/community-clips-externe-routen.md has the Caddy (5b9efc2) and Website (66127cf) evidence, linked from docs/community-clips-berechtigungen.md.
- 38: size 0 gets 400 "Die Datei ist leer…". 41: privacy registry lists the new columns. 44: startup reconciles the submit panel once. 50: hero action per session state.
- LOW: 51 (old panels retired), 52/59 (shared HTTP client builder), 53 (Meine Clips nav for any session), 54 (title strips < >), 55, 56 (vote link from public_origin), 57 (chunk from server), 58 (sweep uses latest activity of the pair).
- Finding 70: the open points in "Gate round 1"/"2" about TB list/withdraw routes, thumbnail upload and the brand rail gutter are superseded by WORKER-DB-D.md and the UI polish section.

Checks: cargo check and clippy (dl-bot with ccs-preview, dl-clip-studio, dl-core, with tests) clean; rustfmt on touched files; no sqlx macros, so no offline data change.
- Visual: fuer-kritiker.mjs on a clean detached worktree of HEAD (the branch worktree carries a foreign uncommitted WORKER-TB-B.md): STATUS geprueft, product walk 42 combinations, 0 violations (one 390 px overlap on Meine Clips found and fixed in fbcf54a3). Moli shots 390/1280/2560, 21 page/state combinations, 63 shots, no horizontal overflow: /tmp/claude-1000/-home-nathanael-repos-Deadlock-Bots/5b87eb54-d4b2-4f6e-82ec-d677c84cb0e2/scratchpad/shots-r3 (timings.json).
- Note: a cold dl-bot build in a fresh worktree takes about 11 min, longer than the 600 s start window; the gate runs warm in the branch worktree.

## Gate round 4 fix

Brief: FIX-GATE-R4.md. Ledger: 5 lines (round 4). Commit 7cfe8db9, claude-config c7777b4.

- Finding 1 (Ursache block): the gate-server row cited an uncommitted claude-config change. `fuer-kritiker.mjs` (600 s start window, stderr tail) is now committed as claude-config `c7777b4`; the AUDIT Ursache block names it and adds rows for the paused clock, the failure panel and the route probe.
- Finding 2 and every failure text: `fragments::failure_text` is the one mapping for publication `failure_reason` (now also `upload_failed`, `video_missing`) and outbox failure codes (`model::failure_code`: `post_stale`, `job_too_old`, `too_many_attempts`, written by `jobs::expiry`). The settings panel shows task, clip or video title with link (clip: pool with state filter and `#clip-<id>`, publication: `/studio/veroeffentlichen/<project>`, submit panel: settings), date, plain reason and a next step per job kind. No ids, attempts or raw error; legacy raw rows fall back to a neutral text. Raw errors stay in the logs.
- #36: the stored-id fallback option no longer prints the snowflake.
- #58: one clock. `outbox::pause` shifts `first_due_at` by every disabled window; `jobs::paused` runs before `expiry`; upload and visibility give-ups take the job's `first_due_at` instead of `created_at`/`publish_at`. CONTRACT-TB updated.
- #62, #72: `clip_studio/route_probe.rs` probes `/brand/tokens.css`, `/brand/nav.css`, `/brand/nav.js`, `/beitreten/` (2xx) and `/api/auth/discord/login` (redirect, not followed) against `public_origin` at startup with `http_timeout`, one error per missing route. Documented in docs/community-clips-externe-routen.md, live-proof item 10. Live today: 200, 200, 200, 302, 200.
- Preview seeds three failed jobs (one with a raw legacy error) so the panel is visible.

Checks: cargo check and lint for dl-bot (with ccs-preview) and dl-clip-studio clean, rustfmt on touched files. fuer-kritiker.mjs on HEAD: STATUS geprueft, product walk 42 combinations, 0 violations. Moli owner shots of settings and publish (stage 1 notice "Veröffentlichung folgt") at 390/1280/2560, no horizontal overflow: /tmp/claude-1000/-home-nathanael-repos-Deadlock-Bots/5b87eb54-d4b2-4f6e-82ec-d677c84cb0e2/scratchpad/shots-r4.

## Gate round 5 fix

- Item 1 (stale posts after kill switch, #80/#78): new migration `20261209160000_clip_studio_outbox_scheduled_at.sql` adds `outbox.scheduled_at`, written once by `outbox::enqueue`, never touched by `pause`/`fail`/`claim`; backfill uses `LEAST(first_due_at, created_at)` for rows paused by the kill switch. `jobs::expiry` measures the post limit from `scheduled_at` via `discord::stale`; `first_due_at` (pause-shifted) keeps driving job_max_age and publish give-ups, so non-time-sensitive jobs survive a pause. Shared guard `discord::ensure_fresh` at the top of `announce`, `post_result`, `notify_creators`, `team_notify`. `submit_panel` exempt (re-renders current state).
- Item 3 (external routes): `route_probe.rs` holds the five paths as constants, re-probes every 10 min, keeps state in memory. `GET /community-clips/api/health` returns 503 + `missing_routes`; owner settings shows "Fehlende Website-Adressen"; header login, `pages::gate`, home hero and `download_failure` replace dead buttons with German notices. Preview flag `--routen-pruefen` for the degraded state. Live proof and Caddy location in `docs/community-clips-externe-routen.md`.
- Item 2: AUDIT Ursache rows rewritten (give-up clock row, external routes row, outbox exit row).
- Checks: clippy dl-bot + dl-clip-studio (all targets) and dl-bot `--features ccs-preview` clean, rustfmt check on touched files clean, runtime `sqlx::query` only (no offline data change). fuer-kritiker.mjs: STATUS geprueft, 42 combinations, 0 violations. Moli shots of degraded state (anonymous, outsider, owner) at 390/1280, no horizontal overflow: scratchpad/shots-r5.
- Open: the Website's `/brand/nav.js` menu itself renders a "beitreten" link that dl-bot does not control; it stays even when `/beitreten/` fails the probe (Website-owned).

## Gate round 6 fix

- Decision 25 (user option A) recorded in DECISIONS-2026-12-09.md: Website and Caddy own login, join, `/brand/*` and the `/community-clips` mount; gate counts the Caddy site block on origin/master as served (gate change #39).
- `route_probe.rs` is monitoring only: up to 3 tries per pass (5 s, 10 s backoff), a route counts as missing after 3 consecutive failed passes, one success resets; one error log line at the threshold. `login_available`/`join_available`/`checked` removed; header, `gate`, `hero_action`, `download_failure` render the normal links unconditionally; `LOGIN_DOWN*`/`JOIN_DOWN` notices removed; health always 200 with `missing_routes`. Owner panel "Fehlende Website-Adressen" kept, text adjusted. Preview flag `--routen-pruefen` removed (the threshold makes it useless for preview).
- docs/community-clips-externe-routen.md: decision 25, Caddy lines per route (origin/master c5c7603: 566-578 proxy, 586/607 beitreten, 1014 brand, 1203 api/auth), live curl proof round 6 (login 302 to Discord, others 200).
- AUDIT Ursache: header to round 6, external-routes row rewritten for the ownership decision and the monitoring-only probe.
- Ledger: 3 lines (spec, instance, regression).
- Checks: clippy dl-bot all targets and `--features ccs-preview` no warnings in clip_studio; rustfmt --check clean on touched files; fuer-kritiker.mjs STATUS geprueft, PRODUKT-OK 42 combinations. Moli shots 390/1280 anonymous home and owner settings, no horizontal overflow, login link present: scratchpad/shots-r6.

## Gate round 7 fix

Brief: FIX-GATE-R7.md (manager round 2 of 4). Ursache blocks with twin sweep per class: AUDIT-2026-12-09.md, section "Ursache (gate round 7 fix, manager round 2)".

Commits: 72fb29ac (consent reconcile against membership, gateway READY/guild_delete), 70fa77fb (explicit export field lists), 8b6ca4b5 (mark_public source states, list_public order), 707dcfeb (erase purge job, shared erased guard, retention re-check in SQL, ApiPath and Accept-aware API 404, position fix), ffa9bdc9 (permissions doc, catalog rows, dead constant), plus the audit commit.

- 1 Consent/membership: `clip_studio/membership.rs` reconciles at start, after lag, after a failed end, hourly; only with a complete member list and REST-confirmed NotMember for every linked ID. Unlinked Twitch auto consents are not ended (no membership to compare; my choice). Manual consents and already imported clips stay usable per O12; the import path requires an active consent, so no new clip of a left member is imported.
- 2 Export: six relations with explicit fields; broadcaster-only rows carry no data of other people.
- 3 Erased files: `clip_files` guard for media and poster, `no-cache`; `media_purge` job from all erase paths, runs also while the studio is disabled; owner failure panel has a label and next step for it.
- 4 State updates: `mark_public` moves only ready/published clips, audit incident `publication_public_with_unusable_clips` otherwise; project update needs `completed`.
- 5 Retention: clip and final deletions lock, re-check in SQL, remove files, then commit; row deletes in `apply_rows` re-check with `now`.
- 6 Browser routes: `ApiPath` on all 15 API path extractors; API fallback HTML for `Accept: text/html`, JSON otherwise.
- 7 `+ 1` removed, `list_public` by `public_at DESC, id DESC` with keyset cursor, permissions doc rewritten. LOWs: catalog rows, dead PANEL_CHANNEL_ID. Double result post left (needs a claim column).

Checks: cargo check dl-bot with ccs-preview clean; clippy for dl-bot (ccs-preview), dl-clip-studio, dl-discord, dl-core, dl-community with --tests: no warning in touched code (remaining warnings are pre-existing, e.g. gateway.rs:881 from eb3c40370); rustfmt --check on all touched files; runtime queries only, no .sqlx change. New SQL run against the preview Postgres in a rolled-back transaction (`/tmp/claude-1000/-home-nathanael-repos-Deadlock-Bots/5b87eb54-d4b2-4f6e-82ec-d677c84cb0e2/scratchpad/r7-sql.sql`, output `r7-sql.out`): due/not-due cases for quarantine, open project, completed project, withdrawn and published clips; withdrawn clip stays withdrawn in mark_public and is reported; list_public order and cursor; purge enqueue idempotent; auto-holder queries. HTTP on the preview: browser 404 HTML, JSON 404 for API Accept, export.zip/abc styled 404, erased clip media 200 then 404, /me/export runs. fuer-kritiker.mjs at HEAD: STATUS geprueft, product walk 42 combinations, 0 violations. Moli 390/1280: API 404 in the browser, export.zip with bad id, publish page with a blocked clip at position 2 ("2. flanke-links"), overview anonymous and member (09.12 above 30.11): `/tmp/claude-1000/-home-nathanael-repos-Deadlock-Bots/5b87eb54-d4b2-4f6e-82ec-d677c84cb0e2/scratchpad/shots-r7`, no horizontal overflow.

### Gate round 7 fix, follow-up (self-review)

- Consent window closed: clips pushed between the start and the first completed reconcile could still be imported under an auto consent ended late, and a `left` consent still passes `USABLE_CONSENT` at re-gate. `Studio::members_reconciled` (false at start, set by a completed reconcile, cleared after `Lagged` or a failed `member_left`) now gates `internal::import_clip` with 503 `members_not_reconciled`, together with a direct `members_complete` check. The reconcile loop ticks every 30 s: an incomplete member list (disconnect, re-identify) clears the flag, a reconcile runs whenever the flag is false or an hour passed, and it sets the flag only if no invalidation happened during the pass (epoch counter). After 10 minutes of an incomplete list it logs a warning once. Twitch-Bot maps 503 to `PushOutcome::Disabled` and retries after 30 minutes up to 48 attempts, so a push is kept as long as the reconcile completes within about 24 hours. Preview starts with the flag set; the gate and the reconcile were not executed at runtime (no gateway in the preview, internal router not served there).
- Browser GET on a POST-only API route returned a bare empty 405; `method_not_allowed_fallback` now answers the styled 404 page for `Accept: text/html` and a JSON 405 otherwise (preview: `/community-clips/api/clips/link` 404 text/html 1586 bytes, JSON 405; POST still routed).
- AUDIT member counts corrected (class 1: 5, class 4: 20, class 5: 26, class 6: 26 extractor sites plus fallback) and four layers added for #13 and #15.
- Runtime proof added: member erase through `/community-clips/api/me/erase` in the preview enqueued one `media_purge` row per erased clip (ids 1, 4, 6, 7). Not executed at runtime: `jobs::purge`, `begin_clip_deletion`/`begin_final_deletion`, `apply_rows` and the membership reconcile, because the preview runs without jobs and without a gateway; their SQL was validated in the rolled-back transaction above, the Rust paths only by compile and review.
- Checks at the final code state: clippy dl-bot (ccs-preview, all targets) exit 0 with no warning in clip_studio, rustfmt --check on touched files; preview build before the loop change.
