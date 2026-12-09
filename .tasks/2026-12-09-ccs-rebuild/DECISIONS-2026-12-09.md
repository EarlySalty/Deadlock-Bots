# CCS rebuild: user decisions 2026-12-09

From the briefing:
1. Rebuild from scratch, lean; old code goes.
2. One clip pipeline; legacy clip contest (`clip_contest.rs`, `modglue.rs` wiring) is deleted.
3. One vote per person.
4. Consent: one checkbox.
5. Page usable in at most 1 s logged in, target clearly below.
6. Fluid layout, checked at 390, 1280, 2560 px.

Clarified in this thread:
7. Voting place: website only (deutsche-deadlock-community.de, Discord login). Discord posts the link. Native Discord polls are removed.
8. Who votes: current members of the DDC guild, checked from the bot's gateway member cache, one vote per Discord account.
9. Duration and result: vote starts automatically when the video goes public, runs 7 days, result is Top 3 by votes; ties share a rank. Bot posts the result in Discord.
10. Roles: Owner, Cutter, Mod.
    - Owner: everything including settings (channels, YouTube connection, role IDs).
    - Cutter (Discord role): review clips, build projects, download ZIP, upload and publish video.
    - Mod: only sort out / block clips (moderation), no publishing.
    - Members: submit and vote.
11. Retention: O4 complete. Used originals 14 days after public; unused 90 days (except while assigned to an active project and needed); ZIP 7 days; local final videos 30 days; project info 180 days; backups 30 days; rights evidence published: end of publication + 3 years, unpublished: 3 years after clip deletion; minimal deletion confirmations 3 years; re-import / DM blocks until renewed explicit consent.
12. Auto collection: streamer opt-in once in the Social Media Studio; all new Deadlock clips (min 720p) of the own channel from opt-in on, plus a one-time selectable historical range. Opt-out stops immediately.
13. Manual website submission: original file plus Medal, YouTube and Twitch links (O8); import path see 20.
14. Old data: new migration drops all old `community_clips` tables. Carry over only the YouTube connection (encrypted, row copied in SQL without reading content) and the channel IDs. Role IDs are set once anew by the owner.
15. Legacy clip contest: delete everything, code and data, no export. Goes: weekly Discord submission button and DM dump (`dl-community/src/clips.rs`), contest voting (`clip_contest.rs`), broker route `/clips/submit` and its Twitch-bot caller, clip point source in `dl-community-points-sync`. Contest tables dropped: clips.clip_votings, clip_voting_entries, clip_votes, clip_submission_replays, clip_contest_results, clip_windows, clip_submissions, clip_window_submissions, clip_contests, clip_contest_submissions. Twitch-bot tables clip_fetch_history, clip_templates_streamer, clip_templates_global, clip_last_hashtags stay (Social Media Studio). Checked: 0 contest results, 0 votes, 0 clip points in community_points.ledger.
16. Votes can be changed until the end; the last choice counts.
17. Live interim results are visible (after the member has voted).
18. Voting for one's own clip is allowed.
19. O4 start points confirmed: unpublished clips 90 days from submission; ZIP 7 days from creation; local final video 30 days from public; project info 180 days from project completion; backups 30 days from backup. Active project (extends the 90 days) = not completed and edited within the last 30 days.
20. Medal and YouTube links are downloaded automatically with yt-dlp. Owner decision overriding the O8 fail-closed rule, made knowing that YouTube's terms forbid tool downloads and Medal documents no download path. All downloaded bytes go through the same AV/media check; per O14 VirusTotal hash lookup applies to non-Twitch sources.
21. YouTube connection is not carried over (old encryption violates docs/token-storage-db.md). The owner reconnects YouTube once after deploy. Item 14 is reduced to: carry over channel IDs only.
22. Twitch monthly clip contest (/clips in tb-dashboard, ~2.2k lines, 6 twitch_clip_contest_* tables, 0 submissions, 0 votes): user wants exactly one clip system; integrate only if low effort, else delete. Decision by orchestrator: delete code, route and tables, because the new studio already covers submission and voting and the contest has no data.

Own choices (not asked, technical): all pages under https://deutsche-deadlock-community.de (O6, admin host taboo); owner = Discord guild owner; DM suppression per O4.5 as keyed HMAC tags shared with tb-bot; historical import range free, imported clips start their 90 days at import.

Live data check (psql, 2026-12-09): `community_clips` has 90 tables, 0 clips/sources/projects/grants; filled only config tables (guild_settings, discord_config, youtube_connections, 52 web_role_permissions, health_episodes 10). `web_vote_cutovers` = 0, so web voting was never on. Legacy contest: clips.clip_contests 1, clip_contest_submissions 1, clip_votings 10, clip_votes 0. The `clips` schema mixes contest tables with the Twitch clip pool (clip_fetch_history 2429 plus templates belong to the Twitch-Bot; clip_windows 62 and clip_submissions 26 belong to the contest); the split was verified against code, see 15.

23. Partner challenge quest `submit_clip` (user, 2026-12-09): couple it to the new studio. A streamer fulfils it when a clip of their channel lands in the Clip Studio through their manual selection in the Social Media Studio (TB `POST /clips` returns 200). Auto imports do not count (own choice: "einreichen" means an active pick). The 70 quests assigned this week stay and become completable; handout resumes. Built entirely in TB-B.

## 24. Two-stage go-live (user, 2026-12-09)
Stage 1 goes live now: Deadlock-Bots Clip Studio (submit, studio pool, projects, export package), Website nav and removals, Caddy route, and in Twitch-Bot only the contest removal with its /clips redirects. Stage 2 follows as its own branch: Twitch-Bot Community-Clips dashboard page, discovery, YouTube job API (incl. the DELETE call from CONTRACT-TB section B) and the submit_clip quest coupling (decision 23). Until stage 2 the dl-bot studio hides the YouTube upload when CLIP_STUDIO_TB_API_BASE is unset and the API answers 503; votes need a published video and therefore start with stage 2. The existing Twitch-Bot branch feat/ccs-rebuild is kept as the stage 2 source.

## 25. External routes stay with Website and Caddy (user, 2026-12-09, option A)
Login (`/api/auth/discord/login`), `/beitreten/`, `/brand/*` and the `/community-clips` proxy mount stay owned by the Website repo and the Caddy repo; dl-bot neither serves nor duplicates them. The merge gate counts paths of the Caddy repo's site block `deutsche-deadlock-community.de` on `origin/master` as served (gate change #39); the Caddy branch is merged before this branch. The dl-bot route probe is monitoring only: no hidden buttons, no 503, a route is reported missing only after three consecutive failed passes. Locations and live proof: `docs/community-clips-externe-routen.md`.
