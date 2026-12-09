# Gate fixer brief, Twitch-Bot round 2

Worktree /home/nathanael/.worktrees/Twitch-Bot-ccs-rebuild, branch feat/ccs-rebuild. Verdict: /tmp/claude-1000/-home-nathanael-repos-Deadlock-Bots/5b87eb54-d4b2-4f6e-82ec-d677c84cb0e2/scratchpad/gate-tb-r2.log (read fully). Context: WORKER-TB-A.md, WORKER-TB-B.md, CONTRACT-TB.md in this folder. Load skill gate-learning first; one ledger line per finding. Fix every BLOCKING finding at its cause and its whole class in this branch; cheap LOW ones too (28/39, 29, 31, 33, 35, 36/38: lease always longer than the configured timeouts).

## Orchestrator decisions
- 3, 4, 5, 6, 11 (contest leftovers): remove the contest page from the TB `website/` build and its sources; in the TB repo's ops Caddy file and its test, `/clips` and `/clips/*` become a permanent redirect to `/community-clips/` (matches the Caddy repo branch); drop `/clips` from ALLOWED_NEXT_PREFIXES; update TWITCH_PATH_MIGRATION.md and LANGUAGES-AND-DOMAINS.md. Search the whole repo for every other reference to the removed contest routes and fix them.
- 8, 15: every login and connect outcome that starts from the Community-Clips page returns to that page with a styled notice (non-partner, failure, rate limit, cancelled Google consent); check the CCS state before any generic error redirect.
- 9, 10, 13, 14, 23, 24 (staged load, remote calls per view): the page renders in one pass from one dashboard request that returns status, the first page of own clips and the first pick page together; opt-in data comes from a short-lived cache in tb-dashboard-api (invalidated on consent/opt-out), not a broker call per view; Helix picks may load lazily only behind an explicit action. No "Lädt" shell, no chained skeletons. Target: usable < 1 s.
- 16, 25: server clamps range_to to its own now (small tolerance) instead of rejecting.
- 17, 18, 22, 27: every push state update is guarded by `state = 'pending'` (and by the claim it holds); a terminal state is never overwritten; manual pick does not re-arm a pending row another worker holds. The submit_clip quest completes exactly once.
- 19, 37, 41: fetch_window reports an open cursor; covered_until and historical slices advance only to what was really read; long ongoing windows are sliced.
- 20: a 403 stops only that clip, or the streamer only while the opt-in snapshot says no consent; resume automatically when the snapshot shows consent again; show a stopped state in the dashboard.
- 21: token refresh persistence guarded by the connection's identity (channel_id plus connected_at or a generation column); never write an old account's token over a new connection.
- 7: invalid_grant marks the connection needs_reauth; jobs stay pending until reconnected, within the existing time limit, then fail with youtube_not_connected.
- 12, 26: update fresh_schema_snapshot.txt for the new tables (generate it the repo's way, not by hand-guessing).
- 1, 2 (visual check): register the touched dashboard pages (Community-Clips page, ClipCard.tsx, PipelineClips.tsx) in /home/nathanael/Documents/claude-config/tools/sichtpruefung/ziele.json (target "uplink" or the one covering the Social Media Studio) and fix the stale `community_promotion_runtime.rs` reference so the product walk runs. Commit that file in claude-config separately (stage only it). Then run fuer-kritiker.mjs and produkt.mjs until clean and look at the page yourself with Moli at 390, 1280 and 2560 (read claude-config/wissen/agent-browser.md, skill rolle-sicht-pruefer, ui-ux-design).

## Checks
No test-suite runs (user decision). cargo clippy -D warnings with SQLX_OFFLINE=true on touched crates (refresh sqlx offline data if queries change), rustfmt on touched files, dashboard_v2 tsc + build + eslint on touched files, website build.

## Report
Append "Gate round 2 fix" to WORKER-TB-B.md: per finding what changed, screenshots path, timings. Commit as new commits, push as its own plain git command, do not run the gate. Final reply: result, proof, open points.
