# Gate retro: feat/ccs-ux-team-ui (W3, Community Clip Studio team UI)

Date: 2026-12-07. Gate counter: 4 consecutive BLOCK rounds (revision 6, anchor 80044633). Two rounds ran before the rebase onto origin/main a926c8ab, two after it.

## Why four rounds

- Rounds before the rebase: 25 findings in round 1 (missing enum-to-German maps, misleading labels, duplicated landing-route decision, client cache growth, field-name drift), then incomplete twins and regressions in rounds 3 and 4 (filter options from paginated results, studio links without the enabled check, lost staleness detection). Pattern: findings were fixed per site, so twins came back.
- Post-rebase round 1: 5 defects (10 lines). One came from the rebase itself: the page mode moved behind `?owner` and only one of the redirects into it got the flag (instance). The rest were defects that existed before but surfaced because the reviewer read the whole owner page fresh: owner-only actions offered in the UI (spec), an empty filtered select reported as a loading failure, tab-return refresh discarding edits, publish hint for terminal states.
- Post-rebase round 2: 1 regression caused by the round-1 fix. Guarding the tab-return refresh removed the only recovery path for loads discarded by tab hide. Fixed in 7fccef5c.
- Root cause across rounds: fixes were done against the reported site list, not against the class with its edges, and the integrator did not trace what a narrowed trigger used to recover. Reviewer drift was low: every BLOCKING finding was a real, reachable defect.

## Open findings and triage

Post-rebase round 2 BLOCKING:

- R2-1 ops.mjs tab return never reloads a discarded load in owner mode: REAL, fixed in 7fccef5c (a load cancelled by tab hide sets `lost`; the return reloads in that case; `lost` clears after any completed load).

Post-rebase round 1 NIT lines (round 2 had none):

- N20 team.rs PAGE_CSP and Cache-Control in page() are overwritten by verified_guard security(): REAL, dead duplicate security config that misleads edits. Remove the page-level copies after confirming the guard sets both on every team route.
- N21 owner.rs directory answers 409 for a Discord REST failure and runs the two Discord calls in sequence: REAL, misleading status. Use the file's unavailable() (503) and run both calls concurrently.
- N22/N32/N36 editor.rs creators query: arbitrary LIMIT 500, nondeterministic display name, studio.mjs silently drops a selected creator not in the list: REAL. Remove the underived cap (the list is bounded by the guild's own clips), pick the name deterministically (latest credit), and keep a selected creator visible even when absent from the list.
- N23 config_data SQL (effect join, other_pending) has no DB test: REAL, untested path. Add a DB test: publish a panel, change permissions, assert panel_current stays true; add a second pending panel effect, assert it becomes false.
- N25 license field accepts http:// while the server requires https://: REAL, misleading failure. Client check with the message "Die Lizenzseite muss mit https:// beginnen."
- N26 problem and review count chips show a LIMIT 100 row count as exact: REAL, misleading number. The server fetches limit+1 and returns `more`; the chip shows "100+" when more is set.
- N27 vote rows labelled only by day; the start confirm does not name the video: REAL, ambiguous for same-day videos. Label with date and time (and title where the row has one) in row and confirm text.
- N28/N33 date formatters defined four times, team.mjs reimplements studioTabs with a different Team rule: REAL, duplicated code that already drifted. Use api.mjs `day`/`when` and `studioTabs` everywhere; team page uses the same cap rule.
- N30 team.mjs failed 'Gesehen' error is cleared by the following refresh: REAL, lost feedback. Keep the error status until the next user action.
- N31 studio.mjs filter control keeps a new value when the submit returns early: REAL, shown filter differs from applied filter. Reset the control to st.filters on every early return.
- N35 optional /creators lookup inside the main Promise.all: REAL, a non-essential source fails the whole studio refresh. Load it separately; on failure keep the last list.
- N24/N29/N34/N37 appearance unchecked and /brand assets not served by this repo: TRIVIA for code, no defect in the diff. Verification item: /brand/ccs.css is part of the W4 Website release (live check 2026-12-07: /brand/ccs.css 404, tokens.css and logo 200). Order is fixed: deploy W4 Website before this dl-bot release, then check ops.html, index.html and team.html live at 390 and 1280 px. Fixture check of ops.html with the W4 brand files at 390 and 1280 px passed (no overflow, no console errors).

## Fix plan

One fresh fixer pass over every REAL item above, each as a class with its search pattern:
- every page-level header that a router layer overwrites;
- every Discord REST failure status in owner.rs;
- every underived LIMIT in the branch diff and the UI that treats its result as complete;
- every number chip fed by a capped list;
- every date formatter and tab builder outside api.mjs;
- every status message that a following refresh clears;
- every auto-submitting control with early returns;
- every optional source inside a required Promise.all;
- every load that can end failed or discarded and the trigger that recovers it (tab return, pageshow from bfcache, poll restart);
- every user action that shares a busy flag with an automatic refresh;
- every ORDER BY that picks "latest" by a UUID or other non-time key.

Items added by the second opinion: R2-2, R2-3, N38 (REAL), N28/N33 narrowed by the rights boundary, N26 as filtered count plus "+".

The fixer self-reviews against this list. The integrator runs each search pattern over `git diff origin/main...HEAD` before the final round.

## Second opinion

Fable 5.2 ask_for_help at medium effort, 2026-12-07. Results and the decisions taken:

- 7fccef5c removes the reported mechanism; lost with busy, a hide during mutate's request, and signedOut are clean. Remaining twin: an owner-mode reload after a save that fails (network or 5xx) sets failed, clears lost, and idle() is false in owner mode, so the buttons stay disabled and the status does not ask for a reload. New item R2-2, REAL: treat a failed load like a lost one on tab return and give owner mode a reload hint. Same class: pagehide clears the poll timer and nothing restarts it after a bfcache restore. New item R2-3, REAL: on pageshow with persisted, reload and restart the poll.
- N20 confirmed: verified_guard runs security() on the normal path and on both early returns (dashboard.rs:152-153, 188), so removing the page-level CSP and Cache-Control is safe.
- N22: removing the creators cap is right, but clip_id is a UUID, so "latest credit" needs a real timestamp order. Covered by a positive DB test (two names per creator, an opt-out, a revoked grant), because the only existing assertion is the empty list.
- N28/N33 changed: team.mjs cannot import api.mjs. That module is served only under the guild route behind Read, while the team page needs only TeamRead, so a static import would break the page for team-only users. Sharing would need a new asset route, which is outside this change. Decision: delta_web_vote_manage.mjs and delta_web_control.mjs use api.mjs formatters (same route, same rights). team.mjs keeps its own builder but takes the same Team rule (cap.team_read) and the same date format as api.mjs. The leftover duplication in team.mjs is TRIVIA by reason: it follows a rights boundary, not a missing refactor.
- N26 changed: the caps sit in owner.rs:305 and 394 (in the branch) and review.rs:87 (outside the diff, same class). All three return a `more` flag (fetch limit+1). The chips count filtered rows, so they render the filtered count with a "+" when more is set, not a literal "100+".
- New item N38, REAL: team.mjs shares one busy flag between refresh and ack, so a "Gesehen" click during the poll is dropped without feedback. Give the ack its own guard or queue it.

## Fixer sweep

Search ran over `git diff origin/main...HEAD` plus the touched files.

- Page-level headers a router layer overwrites (`CONTENT_SECURITY_POLICY|CACHE_CONTROL|X_CONTENT_TYPE_OPTIONS` in added lines): team.rs page() CSP, nosniff, Cache-Control and style() nosniff. All removed; team router carries verified_guard (team.rs router layer), and host_guard sets no-store as well. No other member in the diff.
- Discord REST failure status in owner.rs (`conflict()` after Discord calls): directory() channel and role lookups and the missing bot id now answer unavailable() (503); the two lookups run with tokio::join!. guild_channel() already maps transport failures to 503. discord_refusal() keeps 409 only for Invalid, StaleLicense and Uncertain, which are not transport failures. Exempt.
- Underived LIMIT and UI treating it as complete (`LIMIT [0-9]` in diff and the endpoints the ops chips read): editor.rs creators LIMIT 500 removed. owner.rs dlq and uncertain, review.rs native review list and delta_web_submission_binding.rs web review list fetch limit+1 and return `more` (shared owner::Capped). Exempt: team.rs inbox LIMIT 100 (pre-existing, its count chip uses the server's `unacknowledged` total, not the row count); delta_web_voting.rs LIMIT 100 (outside the diff, no count chip).
- Number chips fed by a capped list (`chip(String(`): ops reviewCard Discord and Website, problemsCard. All render the filtered count plus "+" when `more` is set.
- Date formatters and tab builders outside api.mjs (`toLocale(Date)?String`, `function tabs`): delta_web_vote_manage.mjs and delta_web_control.mjs import `when` from api.mjs; ops.mjs already did. team.mjs keeps its own `when` and `tabs` (rights boundary, see second opinion) but now uses the api.mjs format with year and the Team rule cap.team_read. Exempt by reason: gb() in team.mjs, same boundary.
- Status messages a following refresh clears: team.mjs ack failure is kept in `note`, refresh renders it, the next pointerdown or keydown clears it. ops.mjs load() only clears its own load failure; mutate messages survive. studio.mjs unchanged (report() is not cleared by refresh).
- Auto-submitting controls with early returns: studio.mjs filters submit, both early returns (busy or pending, discarded confirm) call showFilters(), which writes st.filters back into every control. No other auto-submit control in the diff.
- Optional source inside a required Promise.all: studio.mjs /creators is loaded on its own and falls back to the last list. team.mjs Promise.all holds two required sources. Exempt.
- Loads ending failed or discarded and their recovery trigger: ops.mjs tab return reloads on `lost` or `failed`; owner mode failure says "Aktualisierung fehlgeschlagen. Bitte Seite neu laden.". pageshow with persisted reloads and restarts the poll in ops.mjs and team.mjs; poll loops carry a token so a poll in flight during pagehide cannot start a second loop. studio.mjs already restarts live refresh on pageshow. Exempt.
- User action sharing a busy flag with an automatic refresh: team.mjs ack has its own `acking` guard and checks that its row is still rendered instead of the refresh epoch; a refresh requested while one runs is queued (`again`). ops.mjs mutate already blocks refresh, not the reverse. Exempt.
- ORDER BY picking "latest" by a UUID: editor.rs creators orders by submitted_at DESC NULLS LAST, effective_from DESC, clip_id DESC (clip_id only as tie-break). DB test `creators_pick_latest_credit_and_skip_opt_out_and_revoked` puts the older credit on the larger UUID. The latest credit also decides opt-out: a creator whose latest clip is opted out is not listed. No other "latest" order in the diff.
- N23: `config_db_tests::panel_stays_current_after_permission_change_until_another_panel_is_pending` (owner.rs, via config_view). With a second pending panel effect, panel_current becomes null (unknown, UI shows "Unklar"), which is what panel_current() returns for other_pending; the test asserts null, not false.

## Integrator sweep before the final round

- Recovery triggers vs. unsaved edits (C4 rule, `visibilitychange|pageshow|pagehide` in ops.mjs, team.mjs, studio.mjs): the fixer reloaded on `failed` and on bfcache restore without the edit guard. Fixed by the integrator: one `recover()` used by tab return and pageshow; `lost` reloads (the load was discarded), `failed` reloads only when `engaged()` is false, otherwise the poll guard `idle()` decides. pagehide during a running load now sets `lost` like a tab hide. team.mjs has no inputs; studio.mjs keeps its own dirty-draft guard. Fixed or exempt.
- Capped list consumers (`dlq|uncertain|review` list responses): ops.mjs is the only reader of these endpoints and reads `items` and `more`. team.mjs reads health totals, not these lists. No other member.
- Team capability (`team_read`): served by dl-community-clips dashboard.rs:215, same key as api.mjs studioTabs. Consistent.
- Remaining classes match the fixer sweep above; checked against `git diff origin/main...HEAD`.
