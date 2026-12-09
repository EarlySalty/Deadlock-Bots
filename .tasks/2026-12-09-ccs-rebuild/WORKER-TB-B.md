# WORKER-TB-B: Twitch-Bot side of the Clip Studio rebuild

Repo Deadlock-Twitch-Bot, worktree `/home/nathanael/.worktrees/Twitch-Bot-ccs-rebuild`, branch `feat/ccs-rebuild`.

Commits (on top of the TB-A removal commits):

| SHA | Content |
| --- | --- |
| 01a19211a | Migration, `tb-social-media::community_clips` (broker client, discovery, push queue, YouTube jobs), `jobs::community_delete`, runtime role grants, tb-bot wiring |
| 0b1601cf7 | Dashboard API for Community-Clips plus admin YouTube connect flow |
| 8845fc397 | Decision 23: `submit_clip` quest resumes on manual picks |
| cf74d84a9 | dashboard_v2 page `/twitch/social-media/community-clips` |
| 1c45cce85 | pick result tones and texts follow the server outcome |

Language conflict: the worker system prompt asked for German commits, CLAUDE.md requires English commit messages; commits are in English.

## Routes and ports

### tb-bot internal listener (port from `TWITCH_INTERNAL_API_PORT`; 127.0.0.1:8776 is listening live)

Loopback guard plus bearer `internal_api_auth_guard` with the master broker token (the same token dl-bot already sends to the broker).

| Method | Path | Result |
| --- | --- | --- |
| POST | `/internal/ccs/youtube/uploads` | 202 `{ok, publication_id}`; idempotent per publication_id; optional `thumbnail_url` |
| GET | `/internal/ccs/youtube/uploads/{publication_id}` | job status (`pending`, `uploading`, `done` with video_id, `failed` with error), 404 unknown |
| POST | `/internal/ccs/youtube/videos/{video_id}/visibility` | body `{privacy:"public"}` only, 200 `{video_id, privacy}` |
| DELETE | `/internal/ccs/youtube/videos/{video_id}` | 204, 404 for a video this queue did not upload |

Errors: 400 `<field>`, 404 `not_found`, 503 `youtube_not_connected`/`db`/`crypto`, 502 `youtube`.

### tb-dashboard (public host, dashboard origin)

All under `/twitch/social-media/api/community-clips/` (also mounted without `/twitch` like the other social routes):

| Method | Path | Notes |
| --- | --- | --- |
| GET | `status` | reachable, enabled, offered, license (only when offered), consent, mode, is_admin, youtube (admin only) |
| POST | `consent` | `{accepted, license_version, range_from?, range_to?}`; 409 `license_changed` when the version differs or nothing is offered; 400 `range` |
| POST | `opt-out` | broker consent end |
| PUT | `mode` | `manual` or `auto`, stored in `ccs_streamer_settings` |
| GET | `clips?before=` | own studio clips, newest first, poster proxy or Twitch thumbnail, usages |
| GET | `clips/{id}/poster` | poster proxy, `private, max-age=300`, nosniff |
| POST | `clips/{id}/withdraw` | 404 `not_found`, 409 with the crate code (`not_withdrawable`) |
| GET/POST | `picks` | Helix pick list over `[min(range_from, granted_at), now]`; POST `{slug}` imports one clip |
| GET | `youtube/connect` | admin only, redirect to Google |
| POST | `youtube/disconnect` | admin only |

SPA page: `https://deutsche-deadlock-community.de/twitch/social-media/community-clips` (served by the existing `/twitch/social-media/{*path}` SPA handler, which redirects the admin host away via `admin_dashboard_host_page_gate` and admits admins and partners with landing access; `docs/HOST_ROUTING_CONTRACT.md` already routes `/twitch/*` and `/twitch/social-media*` on the public host, so no new Caddy route). No per-streamer social-media gate sits on the page or the API. Sidebar entry "Community-Clips" for authenticated admins and active partners, not on the public tour.

OAuth: the CCS flow reuses the existing `/callback/youtube` on the public host and `oauth_state_tokens` with platform `youtube_ccs`. A state with another platform falls through to the normal YouTube flow. All redirects are relative to `/twitch/social-media/community-clips?youtube=verbunden|fehler|rechte|einrichtung`; an expired or unknown CCS state falls through to the normal YouTube flow. No admin-host URL.

## Config keys

| Key | Where | Use |
| --- | --- | --- |
| `MASTER_BROKER_TOKEN` + broker base URL (`BrokerConfig`) | tb-bot, tb-dashboard | dl-bot `/internal/master/v1/ccs/*` calls and the guard of the TB internal routes |
| `TWITCH_INTERNAL_API_PORT` | tb-bot | listener for the YouTube job API |
| `GOOGLE_OAUTH_ID` + `GOOGLE_CLIENT_SECRET` (`tb_config::google_oauth::resolve`, both required) | tb-bot, tb-dashboard | token refresh and connect flow; without them jobs stay pending and the connect button shows "nicht eingerichtet" |
| `DB_MASTER_KEY_V1` | tb-bot, tb-dashboard | tb-crypto field cipher for the CCS YouTube tokens |
| `CLIP_STUDIO_TB_API_BASE` | dl-bot side | must point at `http://127.0.0.1:8776` |

Infisical `--list` (names only) shows `GOOGLE_OAUTH_ID`, `GOOGLE_CLIENT_SECRET` and `DB_MASTER_KEY_V1`; no new secret. Whether the tb-bot unit receives the two Google keys was not verified (until now only tb-dashboard needed them); see open points.

Fixed timings (not AI calls): discovery tick 10 min, 2 h overlap, 7-day slices for the historical range, 40 Helix pages per run; push retry with backoff up to 6 h, 48 attempts; YouTube job poll 15 s, lease 20 min, not-connected retry 10 min, quota retry 1 h.

## Migrations

- `rust/migrations/20261209130000_ccs_clip_studio_tb.sql` (new): `ccs_clip_pushes` (queue of discovered and picked clips, state pending, done, duplicate, refused), `ccs_opt_in_snapshot` (last broker opt-in state for the quest projection), `ccs_streamer_settings` (mode), `ccs_discovery_state` (per streamer cursor), `ccs_youtube_connection` (access and refresh token only as `*_enc bytea`), `ccs_youtube_uploads` (job queue, resumable session URL as `session_enc`).
- `ops/systemd/twitch-runtime-roles.sql`: twitchbot gets read/write on pushes, snapshot and jobs; twitchdash read on snapshot, read/write on pushes, connection and settings; twitchlegacy revoked.
- Not applied live (out of scope).

## Discovery

- Helix `GET /clips?broadcaster_id&game_id=Deadlock&started_at&ended_at`, per opted-in streamer from `granted_at`, plus the historical range in 7-day slices.
- Auto mode pushes every new clip. Manual mode only pushes what the streamer picks in the dashboard.
- Push results: 200 done, 409 duplicate (done), 503 retry with backoff, 403 refused and that streamer is skipped for the run. dl-bot enforces 720p; the TB does not pre-filter.

## Decision 23

`tb-effort` source `clips` reads `ccs_clip_pushes` rows with `source='manual' AND state='done'`, emits `clip_submitted` with ledger source_id `ccs_clip:{clip_id}`, once per slug (receipt). Auto imports never count. A manual pick that first got 503 and later 200 counts when it becomes done. The quest `submit_clip` is offered only when the opt-in snapshot is fresh (30 min), enabled and a license is set. `monthly_raid_boost` readiness count back to 7.

## tb-scout

`ccs_scout_restore_in_progress()` stays unchanged. `tb-scout/src/community_privacy.rs` lines 32 and 91 use it as the gate that pauses the privacy restore while a restore of scout-held community data is running. It belongs to the scout privacy path, not to the old Clip Studio. Removing or rewiring it would change privacy behaviour outside this brief.

## Own choices

1. A thumbnail failure deletes the freshly uploaded video before the job reports `failed` with `error:"thumbnail"`, so no half-finished video stays on the channel.
2. Upload mode (manual/auto) is stored locally in `ccs_streamer_settings`, default manual.
3. Visibility and delete only act on videos this queue uploaded; any other video id answers 404.
4. Without a YouTube connection, jobs stay pending with `last_error=youtube_not_connected` instead of failing.
5. Manual retries that later get 200 count for the quest.
6. Quest offered only on a fresh snapshot (30 min).
7. Ledger source_id `ccs_clip:{clip_id}`.
8. CCS OAuth state uses platform `youtube_ccs` on the shared callback.
9. `connected_by` stores the admin's Twitch id.
10. Pick list "Erneut einreichen" for refused and pending pushes.
11. Sidebar entry visible for admins and active partners only.
12. The historical range is set only at consent time; changing it means opt-out and new consent (the contract has no range update).
13. Page text is German only and not routed through `t()`, while the shell and the social-media manager use `t()` with an English dictionary. English viewers see an English sidebar next to a German page.

## Checks

- Rust, `SQLX_OFFLINE=true`: `cargo clippy -p tb-social-media -p tb-dashboard-api -p tb-effort -p tb-raid -p tb-bot -p tb-dashboard --all-targets -D warnings` rerun at head: green (exit 0). rustfmt on touched files only.
- dashboard_v2: `npx tsc -b` green, `npm run build` green, eslint on all touched files green (after the last change).
- Not run: test suites (`tests/postgres.rs` included), per brief.
- Browser check with Moli over CDP (Playwright `connectOverCDP`) against the built bundle and a local JSON mock with write handlers; no live login available.
  - Layout at 390, 1280 and 2560 px: no horizontal scroll (scrollWidth equals clientWidth at all three).
  - Flow clicked end to end: range validation (end before start shows the inline error, end disabled without start), checkbox gates the button, consent POST with `license_version` and range and `X-CSRF-Token`, mode switch PUT, pick imported and refused (`no_consent` text), two-step withdraw turns the card to "Zurückgezogen", "Weitere Clips laden" appends the next page, two-step opt-out returns to the consent form, YouTube disconnect POST.
  - Thumbnails: real image URLs render, a broken URL falls back to the film placeholder.
  - Moli does not draw native date picker text, so the date fields look empty in screenshots.
  - Screenshots in `/tmp/claude-1000/-home-nathanael-repos-Deadlock-Bots/5b87eb54-d4b2-4f6e-82ec-d677c84cb0e2/scratchpad/ccsmock/` (scratchpad, may be cleared).
- Load time: in Moli, navigation to first heading took 3.5 s for this page and 3.8 s for the existing social-media manager shell on the same mock, so the page adds no cost over the shell, but the under 1 s target is not proven; see open points.

## Open points

1. Under 1 s usability is not proven. Moli measures about 3.5 s to the first heading, equal to the existing manager shell; measure on the live host after deploy.
2. tb-bot unit env must carry `GOOGLE_OAUTH_ID` and `GOOGLE_CLIENT_SECRET`; without them YouTube jobs stay pending with `youtube_not_connected` or wait for the client.
3. Migration `20261209130000_ccs_clip_studio_tb.sql` and `twitch-runtime-roles.sql` are not applied live.
4. dl-bot `CLIP_STUDIO_TB_API_BASE` must point at the tb-bot internal listener.
5. Page text is not translated for English viewers (own choice 13).
6. Live proofs below are pending deploy.

## Live proofs (for the integrator after deploy and migration)

1. Admin opens the page, "YouTube verbinden", returns with `?youtube=verbunden`, block shows the channel.
2. Partner opts in with range, picks a clip: dl-bot gets it, row `ccs_clip_pushes` manual/done, quest `submit_clip` completes in the effort ledger.
3. dl-bot publication: `POST /internal/ccs/youtube/uploads` returns 202, status goes to `done` with a video_id, visibility public works, delete removes it.
4. `tb-effort` readiness lists the `clips` source healthy.
5. Auto mode: a new Deadlock clip appears in the studio within one discovery tick.

Branch feat/ccs-rebuild, head 1c45cce85, checks: clippy green, tsc, build and eslint green, Moli flow green, test suites not run.

## Gate round 1 fix

Gate round 1 (Twitch-Bot) blocked four hard-coded timeouts in `community_clips/broker.rs` and `community_clips/youtube.rs`. Cause: `instance` (the branch dropped the old `[community_clips]` config section and reintroduced literals). Class: every request/connect/upload timeout in the new CCS code. Search `git diff origin/main...HEAD | grep -n "^+.*\(timeout\|TIMEOUT\)"` found exactly these four members; all fixed.

- New `[community_clips]` section in `tb-config` `BotConfig` (`broker_connect_timeout_ms` 5000, `broker_request_timeout_ms` 20000, `broker_media_timeout_ms` 300000, `youtube_upload_timeout_ms` 300000), defaults plus range validation in `BotConfig::validate`.
- `CcsBroker::new`, `YouTubeJobs::new` and `CommunityClipsAccess::new` take `&CommunityClips`; tb-bot and tb-dashboard pass `config.community_clips`.

Self-review against the Deadlock-Bots round 2 classes:
- Unbounded retries: `YouTubeJobs::run_once` retried `StepError::Reauth` forever, bypassing `MAX_ATTEMPTS`. Now fails the job as `youtube_not_connected` once the cap is reached. Pushes already cap at `MAX_ATTEMPTS` with terminal `refused`.
- Raw JSON on browser navigation: `GET .../youtube/connect` returned a JSON 403 for logged-in non-admins. Now redirects to the page with `?youtube=kein_zugriff`, which `CommunityClips.tsx` shows as a notice.
- Uniqueness over terminal rows: `ccs_clip_pushes` PK on `clip_slug`; manual pick re-opens `refused` rows, `done`/`duplicate` stay final by design. `ccs_youtube_uploads` is keyed by publication id (one upload per publication). No change.
- Files moved before DB commit, external state before local CAS: no such path in TB code (no file moves; the YouTube visibility/delete endpoints hold no local state). No change.

Proof: clippy with `-D warnings`, `SQLX_OFFLINE=true`, all targets of tb-config, tb-social-media, tb-dashboard-api, tb-bot, tb-dashboard: exit 0. rustfmt on touched files. dashboard_v2 `tsc --noEmit` and `npm run build`: exit 0. No test suites (user decision).

## Gate round 2 fix

Commits on feat/ccs-rebuild (pushed, head 69b2857b7): fb7b12bf7, 800863662, aa5e24a31, 69b2857b7. claude-config: 0d7adc4, dd88ae5, 886787d (local on main, not pushed; 886787d restores the website target of the foreign commit 42e6ca2 that dd88ae5 had overwritten, net diff against 42e6ca2 is three uplink lines).

- 1, 2: ziele.json uplink deckt now covers ClipCard.tsx, PipelineClips.tsx, api/communityClips.ts and the deleted website/clips sources; produkt page community-clips deckt api/communityClips; stale beleg points to auth/level.rs `impl<S> FromRequestParts<S> for DashboardAuthLevel`; community-clips API states per session added. fuer-kritiker: STATUS geprueft, 12 images 0 findings, /home/nathanael/.claude/sichtpruefung/uplink-20261209-192149 (community-clips 390/1440 looked at). The visual run exposed that the rebuilt page showed "Das hat nicht geklappt" in preview/public tour; 69b2857b7 restores the preview notice.
- 3, 4, 5, 6, 11: contest page removed from the website build and sources, /clips and /clips/* permanent redirect to /community-clips/ in the ops Caddy file and its test, /clips dropped from ALLOWED_NEXT_PREFIXES, TWITCH_PATH_MIGRATION.md and LANGUAGES-AND-DOMAINS.md updated.
- 7: invalid_grant (Denied or 401) marks needs_reauth; jobs stay pending within the time limit.
- 8, 15: Community-Clips login detours restored with notices for non-partner, failure, rate limit, cancelled; YouTube callback returns abgebrochen/fehler/einrichtung; CCS state checked before generic error.
- 9, 10, 13, 14, 23, 24: status endpoint returns status, first own-clips page and first pick page via tokio::join; opt-in data from a 30 s cache invalidated on consent and opt-out; page renders from one request with PageSkeleton, lists use initialData.
- 16, 25: range_to clamped to server now with 10 min tolerance.
- 17, 18, 22, 27: claim_id/claim_until on ccs_clip_pushes; every update guarded by state='pending' and claim_id; manual pick does not re-arm a claimed pending row; terminal states never overwritten.
- 19, 37, 41: fetch_window reports completeness; window halves down to 1 h; ongoing window read in slices; covered_until and historical slices advance only to what was read.
- 20: refused auto push pauses the streamer with stop_reason only while the snapshot has no consent; probe success resumes; dashboard shows the stopped state.
- 21: refresh persistence and reauth marking guarded by channel_id plus connected_at.
- 12, 26: fresh_schema_snapshot.txt regenerated with UPDATE_SCHEMA_SNAPSHOT=1 (test binary run directly because the R7 hook misreads the session cwd).
- 28/39 parentheses fixed; 29 nine dead strings removed; 31 720p hint text aligned; 33 base_url removed; 35 community_channel removed; 36/38 lease = max(upload timeout + broker media timeout + 5 min, 20 min), push lease = 2x request timeout + 60 s.
- 30, 32, 34, 40 (LOW) left as is.

Checks: clippy --all-targets -D warnings with SQLX_OFFLINE=true clean; rustfmt on touched files; dashboard tsc, build, eslint ok; website build ok. Timings: fuer-kritiker about 8 min per run. Open: product walk /twitch/analyse?tab=profile admin-berechtigt-nutzermodus hits the walk deadline (page untouched by this branch, reproducible twice); Moli pixel check only via preview fixtures, a logged-in check of the branch needs a deploy.
