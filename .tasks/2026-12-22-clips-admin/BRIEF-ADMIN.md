# Package C: admin dashboard

Repo Deadlock-Bots, own worktree. Create branch `clips/admin-dashboard` from your start commit. You own `service/static/**` and `rust/crates/dl-dashboard/**`. Do not touch `rust/bin/dl-bot/src/clip_studio` or `rust/crates/dl-clip-studio`.

Goal: all nine tabs of `/admin` plus a new "Clips" tab are clean, clear and in one look. Findings: TASK.md. Direction: mockup.html. Load the `ui-ux-design` skill.

- Look: take the tokens and type of `rust/bin/dl-bot/src/clip_studio/static/ccs.css`. One token block, no second system. No boxes in boxes, no colored left borders, no large header box per page; page title, short line, content.
- Übersicht: first "what needs me now" (waiting clips, failed tasks, other open items the existing data already provides), then few key figures. Statistics move to their tabs. No invented data.
- New tab "Clips": counts for waiting, ready, open projects, failed tasks and one main link to https://deutsche-deadlock-community.de/community-clips/studio. Read-only query on schema `clip_studio` through the existing dashboard pool and access gate; check that the database role may read it, a missing right or table shows an error state and never zeros.
- Helden & Rollen: fix the undeclared `reactionRoleMsg` (dashboard.html:4895) with the four cause layers from CODE-REVIEW.md section 1 in the commit message, search all scripts for other undeclared names; fix the cut-off form and hidden table columns; "Bestehende Reaktionen nachverarbeiten" is off by default and says that it sends messages to members; show role and channel names instead of raw IDs where the data has them.
- All tabs: natural German without technical words (Backfill, Override, Code-Default, Invite-Deltas), no em dashes, dates in German format without seconds, no duplicated titles, one main button per view ("Neu laden" is quiet), loading, empty and error states, touch targets at least 44 px, no horizontal page scroll at 360 px, keyboard focus visible. Long pages (Insights, Übersicht, Zweitgehirn) get shorter through grouping, not by dropping functions.
- Keep every function, route, field name and permission. Do not click anything that writes on the live site.

Checks: CODE-REVIEW.md section 12 for dl-dashboard, the existing tests in service/static, a real browser run without console errors. Local server: /home/nathanael/Documents/claude-config/tools/sichtpruefung/bots-dashboard-preview.mjs `--repo <worktree> --port <free port>`. Look at the images of every tab at 390 and 1440 px in the T3 preview browser. Close your tab, stop your servers. Commit and push small verified states. No merge, no deploy.
Final report at most 15 lines: SHA, checks, what you looked at, open points.
