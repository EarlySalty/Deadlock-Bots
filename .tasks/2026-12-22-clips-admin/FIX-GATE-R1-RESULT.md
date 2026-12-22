# Admin dashboard: result of the fixes after the first gate run

`D` = `service/static/dashboard.html`. No finding was proven wrong; every listed site was fixed.

## Classes

### A: nothing old stays after a cleared view
Search: every `loadPart(` call, every `catch` in a `load*` function, renderer ids against the ids the failure path clears.
Members (19): `loadServerStats`, member events, message activity (the three `loadPart` calls), `loadAttention`, `loadClips`, `loadVoiceHistory`, `loadCoNetwork`, `loadUserRetention`, `loadLeaveSurveys`, `loadScrims`, `loadScrimRuntimeControl`, `loadDeadlockHeroes`, `loadReactionRoles`, project activity, audit log, brain overview, insights `loadAll`, visual brain, operating config.
All fixed or already correct, checked by the sweep in `scripts/test_dashboard_ui.cjs` (all 10 tabs, rejected, temporary and agent failure). Deadlock builds keep hero data on a 503 and mark it as old.

### B: empty and loading texts
Search: every id containing `empty`, every `Wird geladen` / `Wird geprüft` in the markup.
Members (11): `deadlock-build-empty`, `audit-empty`, `brain-ledger-empty`, `insights-importedEmpty`, attention list, server stats summary, clip counts, co-player meta, brain verdict, brain report period and text.
All fixed. Exempt: `deadlock-build-empty` staying visible on a 503 belongs to the marked old state; `insights-importedEmpty` is the slot for the error message.

### C: tables with three or more columns stack
Search: `<table` and `createElement('table')` in `service/static`.
Members (17): 9 tables in the markup, 8 built by script (2 of them by the insights script). All stack in a narrow container.

### D: Discord IDs as strings
Search: `_id` fields in `json!` and serialised rows in `rust/crates/dl-dashboard/src`.
Members (43 fields): analytics 13, scrims 13, reaction roles 4, `server_stats.rs` 4, `web.rs` 4, audit 3 (`Snowflake`), names 1, insights 1. All send strings.
Exempt: team, match, participant, request, preset, batch, snapshot and row ids of the database, build and hero ids, Steam match and Twitch user ids. They are not Discord IDs. `PersistedSession.user_id` is stored server side and never sent to the browser.

### E: pollers and retry
Search: `setInterval`, `createPoller`, `scheduleAgentRetry` in `service/static`.
Members (7 pollers): attention, clips, voice history, co-players (tab bound, now with `hasAgentFailure`), user retention, leave surveys, server stats (not tab bound). `activity_stats.html` has its own retry helper and was already correct.

### F: status text says what happened
Search: status formatters and status maps, plus every value written by `dl-community/src/retention.rs`.
Members (5): DM status (fixed, blocked and failed are no longer "Ja"); `LEAVE_DELIVERY`, `SCRIM_STATUS_LABELS`, `deadlockBuildStatusMeta`, `reactionRoleStatus` (already correct).

### G: gaps and readable selects
Search: flex and grid rules that exist only in a media query, blocks in `details.group` (8), cells with two buttons.
Members: 9 fixed (listed below), 4 exempt entries (listed below), with 8 `details.group` blocks checked inside them.
Fixed: `.scrim-slot-row`, `.scrim-block-match-row`, `.scrim-manual-card .scrim-form` (selects at least 180 px), `.scrim-preset-editor` (gap), `.cell-actions` and `.brain-map-toolbar > div` (gap at every width), reaction role cell buttons, match action grid (stacks when narrow). Found in the browser afterwards: the attention count shrank at 390 px and touched its text (`.attention-list strong`, now `flex: none`; no other `min-width` in `ch` exists).
Exempt: `.nav-menu.open` is mobile only; `.stack-table td[data-label]` has a gap; the remaining rules without a gap hold no neighbouring controls; the other `details.group` blocks already have gaps.

### H: German texts without internals
Search: raw `error` / `detail` / `message` / `kind` / `revision` values put into the page, English fallback labels.
Members: the fixed and exempt items listed below.
Fixed: 4xx and 503 bodies, import kind codes, knowledge status hash, snapshot and revision, scrim channel ids, audit field and action names, brain source and reason codes, operating config hint, chart wording, retention text, fallback label `User <id>` to `Mitglied <id>` (names, analytics, invite groups, session name), English member source labels (`Public`, `Invite <code>`, `Bot Invite`, `Invite-Links`, `Build Publisher`, `Vanity-Link`, website subpage `Landing`), now worded like the page (`Einladung`, `Server-Link`, `Server entdecken`, `Startseite`).
Exempt: the English default labels in `dl_activity::join_source` (`Public`, `Vanity-Link`, `Bot Invite`) reach the dashboard only in `member_sources_30d.recent`, which the page does not render (it reads the breakdown and count fields only).
Exempt: entity numbers (match, team, build, hero) inform the reader; `Discord-ID` / `Mitglied <id>` is the only handle for unnamed members; audit keeps `name (id)` because the filters take IDs; file paths in the code map are content; `Aktiv: <model>` is information; chat messages are user text; server errors from `dl-core` and repo refresh are German; internal routes are not shown in the dashboard.

### I: sections appear complete
Search: placeholder words in the overview and clips tab.
Members (4): attention list, figures, clip counts, attention time. All fixed: one loading state per section, the time belongs to its list.
Exempt: `Noch nicht geladen` stamps on other tabs are outside this class.

### J: fonts
Search: font tokens and `@font-face` in `D` and `activity_stats.html`. Barlow Condensed and Manrope are self-hosted and served by the dashboard (`/fonts/{name}`). `Sora` in `activity_stats.html` is only the first fallback after that file's loaded fonts.

### K: UI test
`sweepEveryView` covers A, B, E and F; the PASS line counts the 10 tabs. Run against the old page (`6220e43c5`) it fails with 15 failure classes.

## Checks

| Check | Result |
|---|---|
| `node scripts/test_dashboard_ui.cjs <jsdom>` | PASS |
| `node --test service/static/*.test.cjs` | 86 pass, 0 fail |
| `cargo fmt --check --package dl-dashboard` | clean |
| `clippy -p dl-dashboard --no-deps -D warnings` | clean |
| `dl-dashboard` tests on ionos | 210 + 1 passed, 0 failed |

`clippy --all-targets` still fails on code this branch did not change (`dl-community` `result_large_err`, older unwraps in test code).

## Browser check (T3 preview, test data)

All 10 tabs measured at 390, 768, 1280 and 1440 px: no sideways scroll, no touching controls, no cut text. The last run compared text rectangles; the only contacts left are words of one sentence in separate elements, each with a literal space in its template. Overview screenshots at 390 and 1280, brain and audit at 390. A local proxy supplied clips, brain and audit data in the server shapes, because the preview fixture lacks or predates them. The brain mock used unmapped codes, so the fallback labels were seen, not the mapped ones.

Accepted:
- `.reload` text buttons pull 1rem to the left (existing rule); at 390 px the transparent hover box ends 4 px outside the screen, the text is fully visible.
- The save bar in Einstellungen is sticky and lies over content while scrolling (existing behaviour).
- The sidebar list has a 2 px gap.
- Hidden table heads of stacked tables are clipped on purpose.
- The preview fixture alone shows `undefined` as audit time and `Ohne Begründung (NaN)`, because it predates `AuditEntry.occurred_at` and `ReasonAgg`; with server shapes both render correctly.

## Open points

- `dl_activity::join_source` (out of scope) still produces English and ASCII default labels (`Public`, `Bot Invite`, `Persoenlich: Invite-Link`) for other consumers.
- The brain weekly report text is composed in `rust/bin/dl-brain-community` (out of scope) and contains internals such as `bot.ai_decision_ledger`, `brain.activation` and server IDs.
- The preview fixture `claude-config/tools/sichtpruefung/bots-dashboard-preview.mjs` needs the current audit and reason shapes and a clips endpoint.
