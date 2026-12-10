# CCS rebuild: lean plan v2 (critic findings folded in)

Inputs: BRIEFING.md, AUDIT-2026-12-09.md, DECISIONS-2026-12-09.md (user decisions 1-22), DESIGN v1 and owner decisions O1-O19 where not overridden. Critic review 2026-12-09: findings H1-H7, M1-M10 and lows are resolved below.

## 1. Shape

- `dl-bot` (Deadlock-Bots) owns CCS: schema, pages (server-rendered), media, voting, retention, privacy hooks, Discord effects, and every gate decision.
- `tb-bot` / `tb-dashboard` (Twitch-Bot, separate DB) own only what already lives there: streamer opt-in UI in the Social Media Studio, Helix clip discovery, and the YouTube uploader plus the CCS YouTube connection (tb-crypto token storage per docs/token-storage-db.md). tb-bot acts only on explicit jobs from dl-bot.
- Website repo: old CCS pages and `ccs.*` brand files go; CCS pages use `/brand/tokens.css`, `/brand/nav.css`.
- Caddy: one matcher `/community-clips*` to the dl-bot CCS listener on deutsche-deadlock-community.de; legacy `/clips` routes go. Never the admin host. The repo Caddyfile is reconciled with the live one first (live has CCS blocks at :577-607 that the repo lacks).

## 2. Reused building blocks

| Need | Reuse | Where |
|---|---|---|
| Login | site cookie `ddc_session` (HS256 JWT, path `/`, domain-wide). dl-bot validates strictly: HS256, `aud=ddc-web`, `iss=ddc-auth`, no non-null `kind` claim (the website writes `"kind": null` on sessions; pre_auth tokens carry a value and are rejected), numeric `sub`, exp; no loose fallback. Secret name added to the dl-bot secret allowlist (runtime_config.rs secret_value) and Infisical profile; smoke test with a real cookie. Login link `/api/auth/discord/login?next=<path>`. No server revocation exists, so role and membership are re-derived on every request | Website builds/backend-rust auth.rs, app.rs:230-253 |
| Membership, roles | serenity gateway cache. New: request member chunks on every READY and GUILD_CREATE, `members_complete` flag set by the last chunk. While incomplete: single-member REST lookup (adapter.rs:1120 path) as fallback, never "not a member" from a miss | dl-discord gateway.rs:812, adapter.rs:150,210 |
| Leave trigger (O12) | `guild_member_removal` event | gateway.rs:584 |
| DM suppression (O4.5) | existing `core.dm_suppression` HMAC gate on every DM; key stays (name `CCS_DM_SUPPRESSION_KEYS` kept, it is shared) | dm_optout.rs, dm_gate.rs |
| Twitch discovery | tb polls opted-in broadcaster ids from dl-bot, then `get_clips_by_broadcaster_range`, `fetch_historical_page`, `eligible()` (game 2132205352); pushes only eligible clip metadata | tb-transport-twitch clips.rs:75, tb-social-media clip/helix.rs:93, clip_pool/filter.rs:105 |
| YouTube upload | tb-social-media `uploaders/youtube.rs` resumable upload; thumbnail and post-upload privacy change moved out of the CCS `#[path]` include into the uploader proper | Twitch-Bot |
| Link and Twitch media | yt-dlp, installed system-wide and version-pinned so `deadlock-svc` can run it (today only in /home/nathanael/.local/bin) | ops step + dl-bot media.rs |
| AV | clamd (enable `clamav-daemon`, scan via socket) in a single-worker media lane; VirusTotal hash lookup for non-Twitch sources; unknown hash = quarantine + Mod review, never auto-pass (O14) | dl-bot media.rs |
| Templates | maud (auto-escaping, compile-time), nav rendered server-side; `nav.js` keeps skipping `/community-clips` | new dependency |

## 3. Deadlock-Bots modules

New crate `rust/crates/dl-clip-studio` (domain + sqlx, no HTTP), module `rust/bin/dl-bot/src/clip_studio/` (axum router on its own listener like the other dl-bot routers, pages, jobs, Discord wiring).

| Module | Content | Lines |
|---|---|---|
| crate `model.rs` | types, Role enum Owner/Cutter/Mod/Member | 300 |
| crate `store/*.rs` | one function per use case, joins, keyset pagination, CAS on `revision` | 1,300 |
| crate `consent.rs` | one checkbox incl. "18+" and rights wording (O1/O2), license version hash, manual and auto grants with historical range, revoke (O3: unpublished blocked at once, published -> incident in audit), leave/rejoin (O12) | 280 |
| crate `voting.rs` | round on public, 7 days, upsert ballot, live tally after own vote, Top 3 shared ranks, own clip allowed | 250 |
| crate `retention.rs` | daily sweep for all O4 periods with confirmed start points; active project rule; erasure; re-import blocks; deletion receipts; restore replay from `erasures` | 500 |
| crate `privacy.rs` | export and erase for every user-id column (creator_discord_id, broadcaster_id, voter_id, actor_id, assignee_id, subject_id, connected_by), registered in `privacy.rs` `handled_columns` in the same change | 250 |
| crate `export.rs` | streamed ZIP (no stored file): clips/NNN, credits.csv, manifest.json, schnittnotizen, beschreibungsvorlage, branding/pitch, logo, checkliste | 330 |
| crate `description.rs` | YouTube description from frozen publication data, mandatory blocks, voting link, hashtags | 120 |
| bin `auth.rs` | strict JWT check, role from cache, exact Origin check on every write, no writes on GET | 220 |
| bin `pages/*.rs` | maud pages, one request per page, data inlined | 1,800 |
| bin `api.rs` | JSON writes; mutations return the changed row fragment; per-user rate limits; per-guild kill switch | 750 |
| bin `upload.rs` | resumable upload for clips and final MP4/thumbnail, checksum, size cap, disk guard | 320 |
| bin `media.rs` | yt-dlp import (Twitch, Medal, YouTube), ffprobe min 720p, clamd, VT hash, quarantine | 450 |
| bin `publish.rs` | job API to tb-bot: upload private, poll status, local `due_at` re-gate (consents, blocks, O19 content hash) then set public via tb, confirm public, O10 cleanup of own private failed uploads | 400 |
| bin `jobs.rs` | outbox with two lanes: fast (vote close, announce, DMs, team notify, publish tick) and media (scan, import, upload hand-off); retention daily | 380 |
| bin `discord.rs` | submit panel button to the site, announce, result post, creator DM via dm_gate | 250 |
| bin `events.rs` | one SSE stream, pushes `{kind,id,revision}`, client refetches that row fragment | 120 |
| static `ccs.css`, `ccs.js` | fluid layout (clamp, %, fr), max content width and column cap at 2560, up/down reorder buttons (touch), one sticky filter+bulk bar at 390, video `preload="none"` + poster, < 25 KB gz | 1,500 |
| scout privacy decoupling (H1) | see section 6 | 300 |
| migration | see section 6 | 350 |
| tests | only checkable contracts: voting, retention dates, CAS conflict, auth/role matrix incl. strict JWT, export layout, privacy handled_columns | 1,300 |
| **Deadlock-Bots total** | | **~11,900** |

Data model, schema `clip_studio` (14 tables):
- `settings` (guild_id PK, cutter_role_id, mod_role_id, submit/announce/team channel ids, community_name, pitch, invite_url, hashtags[], license_version, enabled kill switch, revision)
- `license_versions` (version PK, text, text_hash, created_at)
- `consents` (id, subject_kind discord|twitch, subject_id, mode manual|auto, license_version, range_from, range_to, granted_at, revoked_at, keep_until)
- `clips` (id, guild_id, source_kind file|twitch|medal|youtube, source_url, external_id unique per source, creator_discord_id, broadcaster_id, credit_name, profile_url, consent_id, state, width, height, duration_ms, sha256, media_path, note, tags[], submitted_at, media_delete_after, revision)
- `projects` (id, guild_id, title, intro, state open|completed|published, assignee_id, updated_at, completed_at, revision)
- `project_items` (project_id, clip_id, position)
- `publications` (id, project_id, video_id, state uploading|private|scheduled|public|failed|cleaned, publish_at, public_at, content_hash, final_path, final_delete_after, vote_closes_at, vote_result_posted_at, revision)
- `publication_items` (publication_id, position, clip_id, creator_discord_id, broadcaster_id, credit_name, profile_url, consent_id, license_version, clip_sha256; frozen at upload, O19 + O4.6 evidence)
- `ballots` (publication_id, voter_id, clip_id, updated_at, PK publication_id+voter_id)
- `outbox` (id, lane, kind, ref_id, due_at, attempts, last_error, done_at, unique kind+ref_id)
- `erasures` (id, subject_tag HMAC, scope, completed_at, keep_until)
- `import_blocks` (subject_tag HMAC, kind, created_at, lifted_at)
- `audit` (id, actor_id, action, target, detail, at)
- `opt_in_sync` is not needed: tb polls `consents` via the internal API.
No advisory lock, no privacy fence; CAS per row.

## 4. Routes (https://deutsche-deadlock-community.de/community-clips)

Member: `/`, `/einreichen`, `/abstimmung`, `/abstimmung/{publication}`, `/meine-clips` (status, withdraw, erasure request, consent revoke).
Team: `/studio` (pool, filters, bulk; Mod sees moderation only), `/studio/projekte/{id}` (order, notes, ZIP download), `/studio/veroeffentlichen/{id}` (final upload, description preview, schedule, cancel), `/studio/einstellungen` (Owner: roles, channels, texts, license version, YouTube connect link to tb-dashboard owner flow, kill switch).
API: `/community-clips/api/*`.
Internal dl-bot (broker auth): `GET /internal/master/v1/ccs/opt-ins`, `POST /internal/master/v1/ccs/clips`, `POST /internal/master/v1/ccs/consents`, `GET /internal/master/v1/ccs/media/{id}` (tb pulls the final MP4 over loopback).
Internal tb-bot: `POST /internal/ccs/youtube/uploads`, `GET .../uploads/{id}`, `POST .../videos/{id}/visibility`, `DELETE .../videos/{id}` (own private only).
Twitch-Bot dashboard: "Community-Clips" section in Social Media Studio: opt-in manual/auto, historical range, own clips list with select/withdraw, status and usages; owner YouTube connect.

## 5. Twitch-Bot

Removal (complete list from critic M3 plus decision 22): `community_publish/*`, `community_link_import.rs`, `clip_pool/community_capture.rs`, tb-dashboard-api `community_promotion*.rs` + contract test, CCS return paths in `auth_login.rs` (128-165, 389, 830-834), tb-bot `main.rs` 1962/2070/2330, tb-dashboard `main.rs` 509-521, `COMMUNITY_CAPTURE` feature env, `tests/community_clips_margin.rs`, tb-chat `clip_contest_submit.rs`, `chat_wiring.rs:373-412,956`, relay route, `test-support/ccs_pg_fixture.rs`, dashboard_v2 CommunityPromotion/CommunityClips pages, API and loaders; monthly contest: `handlers/clip_contest.rs`, `clip_contest/contest.rs`, `social_media_clip_contest.rs`, tb-internal-api part, `lib.rs:2465-2480`, a new migration dropping the 6 `twitch_clip_contest_*` tables. Keep `tb-discord-hub` `delta_privacy_dm_keys.rs` and `tb-scout` community_privacy (Scout feature).

| New part | Lines |
|---|---|
| `community_clips.rs` in tb-social-media: poll opt-ins, discovery for new and historical ranges, push metadata | 450 |
| CCS YouTube job endpoints over the existing uploader + connection table (tb-crypto) + migration | 500 |
| dashboard handler + React section (replaces the live /twitch/social-media/community-clips page seen by the user 2026-12-09: five checkboxes, unstyled controls, unsorted list without thumbnails. New: one consent checkbox incl. 18+, styled with dashboard_v2 components, clips newest first with thumbnail, paginated, clear status per clip) | 750 |
| tests | 300 |
| **Twitch-Bot total** | **~2,000** |

## 6. Migrations and deletions (Deadlock-Bots)

Order inside one new migration, no `CASCADE` where anything outside CCS depends:
1. Create schema `clip_studio` and tables.
2. Carry over config: `INSERT INTO clip_studio.settings SELECT ...` from `community_clips.guild_settings` + `discord_config`, channel ids only (decisions 14, 21), `enabled = false`; no role ids, texts or license text (DB-B seeds the new one-checkbox license); assert exactly one row.
3. Scout privacy decoupling (H1): move the scout journal and fence into schema `community` (or delete replay if proven dead in the code step, decided by the DB-A worker with evidence), drop the three triggers on `community.scout_privacy_*` explicitly, re-create the guard on a `community` function, replace `public.ccs_scout_restore_in_progress()` with a `community` equivalent and update tb-scout in the Twitch-Bot branch.
4. Drop `clips` contest tables explicitly (clip_votings, clip_voting_entries, clip_votes, clip_submission_replays, clip_contest_results, clip_windows, clip_submissions, clip_window_submissions, clip_contests, clip_contest_submissions) and the clips-local function `clips.protect_twitch_submitter_privacy`; keep `core.lock_invite_privacy_statement`.
5. Drop schema `community_clips` (after 2 and 3 nothing outside depends; verify with a `pg_depend` query in the worker's proof).
Old applied migration files stay (sqlx rejects missing applied versions) and are not counted.

Code removal list (DB-A): rust/crates/dl-community-clips*, community_clips_runtime/, service/static/community-clips/, `dl-community/src/community_clips_discord/`, `community_clips_privacy.rs`, `clip_contest*.rs`, `clips.rs`, `scout_privacy.rs` CCS imports, `privacy.rs` CCS hooks (replaced by clip_studio privacy), `dl-broker/src/clips.rs`, `modglue.rs` ClipGlue/ClipSubmitGlue, `community_points.rs` clip import + points-sync call, `dl-central-etl` clips.toml, `main.rs` CCS key setup/backfill/runtime/routers (keep DM suppression authority :610-655), `dl-dashboard/web.rs:348-355,1098-1114,1185-1194`, rename intent `ccs_creator_notify` in retired_buttons.rs, 35 `settings_catalog.tsv` rows and runtime_config keys, tests `fresh_migrations_schema.rs` and `community_points_roundtrip.rs` refs, workspace members.

## 7. Budget

Deadlock-Bots ~11,900 + Twitch-Bot ~2,000 + Website ~50 = ~14,000 new lines (cap 20k).

## 8. Performance budget (logged in, through Caddy)

- Each page: one HTML response with data inlined, TTFB < 150 ms, usable < 500 ms at 390/1280/2560; static assets hashed, immutable, < 25 KB gz.
- Request path: local JWT check, cache membership, at most 3 DB queries, settings cached in memory and refreshed on write.
- Studio pool: one joined query, keyset pagination 50 rows, SSE deltas only.
- Media via tower-http ServeFile with Range after the role check; `preload="none"` + poster.
- Measured with curl -w and a real member session, and Moli at 390/1280/2560.

## 9. Packages and order

Deadlock-Bots on `feat/ccs-rebuild` (this worktree); Twitch-Bot and Website in sibling worktrees `feat/ccs-rebuild`; Caddy in the Caddy repo.
1. DB-A: deletions + migration + scout decoupling + crate skeleton; workspace builds, affected tests green.
2. DB-B: domain crate + privacy + tests.
3. DB-C: dl-bot module + static + gateway chunking.
4. TB: deletions + discovery + YouTube job API + dashboard section, against the internal contract in section 4.
5. WEB + Caddy: removals, nav link, route switch.
6. Gate per repo, Moli 390/1280/2560 logged in with timings.
7. Deploy order: ops prep (yt-dlp system install, clamd enable) -> Twitch-Bot via deploy queue -> stop dl-bot, migrate, start dl-bot, restart dl-web and dl-community-points-sync -> Caddy reload (targeted) -> Website. Owner then sets role ids if missing, connects YouTube, old Google grant revoked by the owner.
Workers: worker_gross (Opus 5.5, medium), one package at a time per repo; critic for the combined state review_1 (Opus 5.5, high).
