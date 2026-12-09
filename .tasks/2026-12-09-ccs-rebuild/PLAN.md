# CCS rebuild: lean plan (draft v1, pre-critic)

Inputs: BRIEFING.md, AUDIT-2026-12-09.md, DECISIONS-2026-12-09.md (user decisions 1-21), DESIGN v1 and owner decisions O1-O19 where not overridden.

## 1. Shape

- One process owns CCS: `dl-bot` (Deadlock-Bots). It serves all CCS pages server-rendered, owns the DB schema, media, YouTube publishing, voting, retention and Discord effects.
- `tb-bot` / `tb-dashboard` (Twitch-Bot) only do the streamer side: opt-in UI in the Social Media Studio, clip discovery via Helix, and a push of clip metadata to dl-bot over the existing internal broker. tb-bot never touches media bytes or the CCS schema (separate DB).
- Website repo: old CCS pages, `ccs.css`, `ccs-header.mjs`, `ccs-chevron.svg` go. CCS pages reuse `/brand/tokens.css` and `/brand/nav.css` (served by Caddy from Website/dl-brand) and the site nav.
- Caddy: one matcher `/community-clips*` to the dl-bot CCS listener; legacy `/clips` contest routes go. Only https://deutsche-deadlock-community.de, never the admin host.

## 2. Reused building blocks (no new layers)

| Need | Reuse | Where |
|---|---|---|
| Login | site session cookie `ddc_session` (HS256 JWT, aud `ddc-web`, iss `ddc-auth`, path `/`, domain-wide), validated locally in dl-bot with the shared JWT secret from Infisical; login link = `/api/auth/discord/login?next=<path>` | Website builds/backend-rust auth.rs, app.rs:230-253 |
| Membership and roles | serenity gateway cache, GUILD_MEMBERS intent; add one `chunk_guild` request at ready so a cache miss means "not a member"; no REST on the request path | dl-discord gateway.rs:813, adapter.rs:150 |
| DM suppression (O4.5) | existing `core.dm_suppression` HMAC gate, `dm_gate` on every DM | dl-central-db dm_optout.rs, dl-discord dm_gate.rs |
| Token storage | tb-crypto field encryption per docs/token-storage-db.md, via dl-token-secrets | dl-token-secrets |
| Twitch clip discovery, date range | `HelixClient::get_clips_by_broadcaster_range`, `HelixClipSource::fetch_historical_page`, `eligible()` Deadlock filter | tb-transport-twitch clips.rs:75, tb-social-media clip/helix.rs:93, clip_pool/filter.rs |
| tb-bot to dl-bot push | existing internal broker auth (the route `/internal/master/v1/clips/submit` slot freed by the contest removal is reused as `/internal/master/v1/ccs/clips`) | dl-broker |
| Media download for links | yt-dlp (already used by tb-social-media), sandboxed, size and duration capped; Twitch, Medal, YouTube (decision 20) | new small module |
| Probe, AV | ffprobe; ClamAV `clamscan` with signature freshness check, VirusTotal hash lookup for non-Twitch sources (O14), port the ~150 useful lines from old scan.rs | dl-bot CCS media |
| Brand | /brand/tokens.css, nav.css, owner concept structure (community-clips-redesign.html: header, sub-nav, hero, cards, steps, privacy strip) | Website dl-brand |

## 3. Deadlock-Bots modules

New crate `rust/crates/dl-clip-studio` (domain + sqlx repository, no HTTP) and module `rust/bin/dl-bot/src/clip_studio/` (axum router, pages, jobs, Discord wiring).

| Module | Content | Lines |
|---|---|---|
| crate `model.rs` | Clip, Source, Consent, Project, Publication, VoteRound, Role enum (Owner, Cutter, Mod, Member) | 300 |
| crate `store/*.rs` | sqlx queries, one function per use case, joins instead of N+1, CAS on `revision` | 1,300 |
| crate `consent.rs` | one checkbox, versioned license text hash, manual and auto grants (incl. historical range), revoke, O12 leave/rejoin | 250 |
| crate `voting.rs` | open on public, 7 days, one ballot per member (upsert, changeable), live tally after own vote, Top 3 with shared ranks, own clip allowed | 250 |
| crate `retention.rs` | daily sweep for all O4 periods (decision 11/19), active project = open and edited within 30 days, erasure, re-import blocks, deletion receipts, restore replay from erasure log | 500 |
| crate `export.rs` | ZIP stream: clips/NNN, credits.csv, manifest.json, schnittnotizen, beschreibungsvorlage, branding/pitch, logo, checkliste | 350 |
| crate `description.rs` | YouTube description from stable data, mandatory blocks, voting link, hashtags | 120 |
| bin `auth.rs` | ddc_session JWT check, role from gateway cache, Origin check for writes | 200 |
| bin `pages/*.rs` | server-rendered HTML (maud or format templates, decided by existing repo convention), one request per page, data inlined | 1,800 |
| bin `api.rs` | JSON writes (submit, vote, bulk actions, project edits, publish), mutations return the changed row fragment | 700 |
| bin `upload.rs` | resumable upload (create/offset/chunk/complete) for clips and final MP4/thumbnail, checksum, size cap | 300 |
| bin `media.rs` | yt-dlp import, ffprobe (Deadlock-only can't be probed, so: Twitch via game_id, others by attestation + cutter check), min 720p, ClamAV + VT hash, quarantine dir | 450 |
| bin `youtube.rs` | OAuth connect (owner), resumable upload private, thumbnail, `publishAt` schedule, status poll, public confirm, O10 cleanup of own private failed uploads | 650 |
| bin `jobs.rs` | one outbox loop: scan, import, publish tick, vote close, announce, creator DM, team notify, retention | 350 |
| bin `discord.rs` | submit panel button linking to the site, announce post, result post, DMs through dm_gate | 250 |
| bin `events.rs` | one SSE stream for the studio, pushes `{kind,id,revision}`; client refetches only that row fragment | 120 |
| static `ccs.css`, `ccs.js` | fluid layout (clamp, %, fr), no framework, < 25 KB gz total | 1,400 |
| migration | one new migration: drop schema `community_clips` cascade, drop 10 contest tables in `clips`, create schema `clip_studio` | 450 |
| tests | contract tests only where they guard a checkable rule: voting rules, retention dates, CAS conflict, auth/role matrix, export layout | 1,200 |
| **Deadlock-Bots total** | | **~11,000** |

Data model (schema `clip_studio`):
- `settings` (guild_id PK, cutter_role_id, mod_role_id, submit/announce/team channel ids, community_name, pitch, invite_url, hashtags[], license_version, revision)
- `youtube_connection` (guild_id PK, channel_id, title, tokens tb-crypto encrypted, scopes, connected_by, connected_at)
- `license_versions` (version PK, text_hash, text, created_at)
- `consents` (id, subject_kind discord|twitch, subject_id, mode manual|auto, license_version, range_from, range_to, granted_at, revoked_at, keep_until)
- `clips` (id, guild_id, source_kind file|twitch|medal|youtube, source_url, external_id unique per source, creator_discord_id, broadcaster_id, credit_name, profile_url, consent_id, state, width, height, duration_ms, sha256, media_path, note, tags[], submitted_at, used_public_at, media_delete_after, revision)
- `projects` (id, guild_id, title, intro, state open|completed|published, assignee_id, updated_at, completed_at, revision)
- `project_items` (project_id, clip_id, position, PK project_id+clip_id)
- `exports` (id, project_id, path, created_at, expires_at)
- `publications` (id, project_id, video_id, state uploading|private|scheduled|public|failed|cleaned, publish_at, public_at, final_path, final_delete_after, revision)
- `vote_rounds` (publication_id PK, opens_at, closes_at, result_posted_at), `ballots` (round_id, voter_id, clip_id, updated_at, PK round_id+voter_id)
- `outbox` (id, kind, ref_id, due_at, attempts, last_error, done_at, unique kind+ref_id)
- `erasures` (id, subject_tag HMAC, scope, completed_at, keep_until) as deletion receipts and restore replay source
- `import_blocks` (subject_tag HMAC, kind, created_at, lifted_at)
- `audit` (id, actor_id, action, target, at)
About 14 tables instead of 90. No global advisory lock, no privacy fence; concurrency by `revision` CAS per row.

## 4. Routes (all under https://deutsche-deadlock-community.de/community-clips)

Member: `/` overview, `/einreichen`, `/abstimmung` (open rounds) and `/abstimmung/{publication}`, `/meine-clips` (status, withdraw, erasure request, consent revoke).
Team: `/studio` (pool + filters + bulk, Mod sees only moderation actions), `/studio/projekte/{id}` (order, notes, export ZIP), `/studio/veroeffentlichen/{id}` (final upload, description preview, schedule), `/studio/einstellungen` (Owner: roles, channels, YouTube connect, community texts, license version).
API: `/community-clips/api/*` same host, JSON, Origin check, SameSite=Lax cookie.
Internal: `/internal/master/v1/ccs/clips` (tb-bot push, broker auth), `/internal/master/v1/ccs/consents` (tb-bot consent sync).
Twitch-Bot dashboard: section "Community-Clips" in Social Media Studio: opt-in manual/auto, historical range picker, own clips list with select/withdraw, status and usages.

## 5. Twitch-Bot

| Part | Lines |
|---|---|
| remove `community_publish/`, `community_link_import.rs`, `clip_pool/community_capture.rs`, `community_promotion*`, 5 CCS migrations stay applied (files kept), `tb-chat/clip_contest_submit.rs`, relay route; move thumbnail + post-upload privacy out of the `#[path]` CCS include only if Social Media Studio uses them, else drop | removal |
| handler `community_clips.rs`: consent, range import job (reuse `clip_pool` import worker), new-clip push for opted-in channels, withdraw | 700 |
| React section `CommunityClips.tsx` + api | 600 |
| one migration for tb-side opt-in state if dl-bot is not the source of truth (prefer: dl-bot is the source, tb only caches nothing) | 0-80 |
| tests | 300 |
| **Twitch-Bot total** | **~1,700** |

## 6. Website

Remove dl-landing/community-clips/**, src/community-clips.css, src/delta-web-*.mjs, vite entries, dl-brand ccs.*, nav.js skip; add nav link "Clip Studio". About 50 new lines.

## 7. Budget

Deadlock-Bots ~11,000 + Twitch-Bot ~1,700 + Website ~50 = ~12,800 new lines, under the 20k cap. Old applied migration files stay (sqlx refuses missing applied versions) and are not counted.

## 8. Performance budget per page (logged in, measured through Caddy)

- Every page: one HTML response with all data inlined, TTFB < 150 ms, usable < 500 ms at 390/1280/2560 px; CSS+JS cached immutable with hashed names, < 25 KB gz.
- No remote call on the request path: session = local JWT check, membership/roles = gateway cache, DB only. At most 3 queries per page (settings cached in memory, refreshed on write).
- Studio pool: one query with joins and LIMIT/keyset pagination, 50 rows; SSE pushes deltas only.
- Media: dl-bot streams files with HTTP Range support after the role check; previews play the stored file directly.
- Measure: curl -w timings with a real member session and Moli load time at 390/1280/2560.

## 9. Build order and packages

All Deadlock-Bots work on `feat/ccs-rebuild` (this worktree), one gate at the end per repo; Twitch-Bot and Website in sibling worktrees `feat/ccs-rebuild`.
1. DB-A: removal of old CCS and contest code (incl. untangling `scout_privacy`, `privacy.rs` CCS hooks, points sync clip import, runtime_config keys, retired_buttons, dl-dashboard CCS OAuth special cases, fresh_migrations test refs) + drop/create migration + crate skeleton. Builds green.
2. DB-B: domain crate (store, consent, voting, retention, export, description) + tests.
3. DB-C: dl-bot module (auth, pages, api, upload, media, youtube, jobs, discord, events) + static.
4. TB: removal + streamer section, against the DB-C internal contract.
5. WEB + Caddy: removal, nav link, route switch.
6. Gate per repo, Moli check 390/1280/2560 logged in with timings, merge, deploy, live proof, owner reconnects YouTube and sets role IDs.
Workers: worker_gross (Opus 5.5, medium) per package, sequential on the same branch; critic review_1 (Opus 5.5, high).

## 10. Open for the critic

- Server-rendered pages vs. small SPA: chosen SSR for the 1 s budget.
- yt-dlp for Twitch inside dl-bot (tb-bot sends only metadata) vs. tb-bot downloading.
- Whether Deadlock-only can be enforced for file/Medal/YouTube sources beyond attestation + cutter review (no game id available).
