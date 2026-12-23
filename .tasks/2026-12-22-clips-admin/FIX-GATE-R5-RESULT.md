# Fix round after gate round five

## Result

Each of the ten tabs becomes visible in one step, when every part has its content or
its final error text. No Rust changed. Not merged, not deployed, no gate run.

Class: a view is visible while a part of it still waits for its first content.
Cause: the gate waited per tab, but "what belongs to the tab" was hand-kept (some
loads were not awaited, the start view was visible by markup) and empty markup was
covered with placeholder sentences.

## What changed

- One time limit for the first opening, `PART_LIMIT_MS = 8000`. Reason: well under
  the 30 s general request limit, long enough for the slow Steam call measured at
  4 s, short enough for a busy tab button. At the limit the request is aborted, so a
  late answer does not exist; it is fetched on the next reload or opening.
- A tab whose first opening ran into the limit or failed runs the gate again the
  next time it is opened.
- `complete` from the page data decides whether the start view is shown at once.
  The overview markup no longer starts as `active`.
- Settings, knowledge map, knowledge status and both libraries are awaited by their
  tab. The two deferred scripts are awaited before their loaders are called.
- Placeholder sentences removed; elements without content are empty.
- Audit tab got a "Neu laden" button that is shown after a failed load (it had only
  "Filtern").
- LOW finding: `loadAll` (Discord-Statistik) keeps figures and charts with a dated
  hint on a temporary failure; 401, 403 and a range change clear them.

## Members: requests that a tab starts

The list is taken from the generic guard, which records them itself.

| Tab | Requests | State |
|---|---|---|
| overview | user-retention, leave-surveys, server-stats, member-events, message-activity, clips/overview, scrims, brain/overview | fixed: gated, 8 s; shown at once only if complete from page data |
| clips | clips/overview | gated, 8 s |
| insights | seven `/api/insights/*`, server-stats, member-events, message-activity, chart library | fixed: server link, stats and library awaited |
| activity | voice-history, co-player-network, chart library | gated, 8 s |
| scrims | scrim-runtime-control, scrims, match-requests/defaults | gated, 8 s |
| brain | brain/overview, knowledge-status, graph, graph library | fixed: map, source state, game knowledge and knowledge status awaited, map drawn in the step that shows the tab |
| deadlock | deadlock/heroes, reaction-roles | gated, 8 s; hero "Neu laden" also reloads reaction roles after an error |
| audit | audit-log | fixed: gated, "Neu laden" added |
| betrieb | both settings endpoints | fixed: Discord and Steam card awaited |
| entwicklung | repo-activity, chart library | gated, 8 s |

Exempt: `/api/auth/me` (header, not a tab view; its sentences are auth states) and
all writing requests and searches that start from a user action.

## Members: texts shown before their data

Search: `sobald|geladen|lädt|bereit|geprüft|erscheint|…` over the markup and the
three scripts.

Removed: the four brain placeholders in the markup, "Noch nicht geprüft" and "Die
Kennzahlen liegen noch nicht vor" in the overview.

Exempt:

| Text | Reason |
|---|---|
| "Dateien wählen…" | button label |
| "…sobald die Gruppen stehen" | message template the admin copies |
| "Anmeldung noch nicht geprüft" | header auth state |
| "Ergebnis wird geladen", "Spieler werden eingeladen" | state of a server lobby |
| "Lobbycode erscheint gleich", "Mitglieder werden gesucht…", "Datei wird hochgeladen…", "Wird gezählt…" | feedback after a user action |
| "Code erscheint nur in der Technikansicht" | description of a mode |
| "… konnte nicht geladen/geprüft werden" | final error texts |
| "Bereich „X“ wird geöffnet" | the gate's own status while the tab is still hidden |

## Proof

`node scripts/test_dashboard_ui.cjs <jsdom>`: exit 0.

```
PASS: 10 tabs open in one step, 148 held request cases
PASS: delivered page, tab gate, stale answers, labels and change wording; every one of the 9 script-driven tabs ...
```

The new guard `checkTabsOpenSettled` reads the tabs from the page and the requests
from what each tab starts, holds back one at a time, and requires: hidden until the
answer or the limit, no change after opening without a user action, an enabled
"Neu laden" after the limit. Run against the page of `abee14d05`: exit 1, 57
problems.

Edge cases, probed on the delivered page with jsdom (temporary script, not kept):
503, 403 and 401 for Discord, Steam and both: tab visible with final error texts, no
script errors. Reopening after a timeout loads the Steam card. Switching between two
tabs that both still wait opens only the last one. An unsaved settings draft survives
a tab switch.

Preview browser, all API calls delayed 1.2 s and Steam 4 s, ten tabs at 390, 1280
and 1440 px: every tab opened, no placeholder at opening, text identical 7 s later,
no horizontal overflow. Layout shift after opening 0, except scrims 0.0002 (1440)
and 0.0003 (1280) from the regular refresh after switching.

| Tab | height at opening = height 7 s later, 390 px | 1440 px |
|---|---|---|
| overview | 507 | 324 |
| clips | 203 | 126 |
| activity | 1611 | 1177 |
| deadlock | 2536 | 1587 |
| scrims | 1800 | 1273 |
| audit | 1058 | 377 |
| brain | 2195 | 1525 |
| insights | 4123 | 3037 |
| entwicklung | 1481 | 812 |
| betrieb | 1586 | 940 |

Wait until opening: about 1.3 s for most tabs, 2.6 to 3.0 s insights, about 4.1 s
betrieb. `#betrieb` and `#brain` by address: opened, shift 0. Steam, graph and
message-activity delayed 14 s: opened at 8.0 s, shift 0, text unchanged after the
late answers were due. Settings and audit error states checked visually.

`produkt.mjs bots-dashboard`: ten pages at 390 and 1280, `walked | 0 missing`.
`git diff --check` clean, `gitleaks` over the new commit without findings.

## Own choices

- 8 s as the limit.
- A tab that opens while the boot run is still pending or succeeded shares it;
  after a failed or aborted one it fetches anew.
- Scrims and clips are preloaded at boot as before, the knowledge map is not.
- When the page data is incomplete, the start view stays empty until the answers
  arrive (at most 8 s) instead of showing a half view.
- The new hint element in Discord-Statistik and the audit button appear only after
  a failure.

## Open

- After a later 401 or 403, the knowledge map and knowledge status stay on screen
  until "Karte neu laden": they are not refetched when the tab is reopened. Older
  than this round; the guard leaves these elements out of its refusal check.
- If one of the two deferred scripts never arrives, its part asks to reload the
  page; there is no button inside the tab for that.
- `scripts/test_operating_config_ui.cjs` got one line (it calls
  `loadOperatingConfig` itself now) and was not run: it launches its own Chromium.
- This session ran on Sonnet, which the global rules forbid for agents.
- The open items of the previous round (preview tool, proxy coverage, HTTP client
  per request) are unchanged.
