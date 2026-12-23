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
- A deferred script that fails or never arrives: the part shows its error text with
  a working "Neu laden" that reloads the page. A late script leaves the open tab as
  it is; the next opening loads.
- `visual-brain.js` wrote filter labels and status text on its own when the script
  arrived. It now does that with the first load, so a late script cannot change an
  open tab. The guard holds script requests separately and caught this.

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
| "Anmeldung noch nicht geprüft" | header auth state: only after an agent refusal was cleared while `/api/auth/me` has not answered; the header's first content is the server-rendered user label |
| "Ergebnis wird geladen", "Spieler werden eingeladen" | state of a server lobby |
| "Lobbycode erscheint gleich", "Mitglieder werden gesucht…", "Datei wird hochgeladen…", "Wird gezählt…" | feedback after a user action |
| "Code erscheint nur in der Technikansicht" | description of a mode |
| "… konnte nicht geladen/geprüft werden" | final error texts |
| "Nicht geladen" (settings card header) | final state: set only after a failed load without earlier data |
| "Bereich „X“ wird geöffnet" | the gate's own status while the tab is still hidden |

## Members: images and disabled controls

| Member | State |
|---|---|
| leave-survey thumbnails (the only created `<img>`) | exempt: fixed 88 x 88 box |
| CSS `url(` | exempt: fonts only |
| settings submit buttons | exempt: hidden while their card is not loaded |
| delete buttons without a selection | exempt: waiting for the admin, not for data |
| buttons disabled during a save, search, page change or map reload | exempt: state of a user action |
| insights import metric select | exempt: cleared after a failure |

## Proof

`node scripts/test_dashboard_ui.cjs <jsdom>`: exit 0.

```
PASS: 10 tabs open in one step, 148 held request cases
PASS: 2 deferred scripts missing or never arriving
PASS: delivered page, tab gate, stale answers, labels and change wording; every one of the 9 script-driven tabs ...
```

The new guard `checkTabsOpenSettled` reads the tabs from the page and the requests
from what each tab starts, holds back one at a time, and requires: hidden until the
answer or the limit, no change after opening without a user action, an enabled
"Neu laden" after the limit. Run against the page of `abee14d05`: exit 1, 57
problems.

Own choice in the guard: a panel that is visible while a request is pending counts
as a problem only if the answer then changes the panel. A request a tab starts but
does not draw is not a part of it.

Edge cases, probed on the delivered page with jsdom (temporary script, not kept):
503, 403 and 401 for Discord, Steam and both: tab visible with final error texts, no
script errors. Reopening after a timeout loads the Steam card. Switching between two
tabs that both still wait opens only the last one. An unsaved settings draft survives
a tab switch. A 503 body shown as `{}` in such a probe is the stub body: the server's
text is passed through for 503.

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
late answers were due.

`#brain` measured again after the `visual-brain.js` change, observer attached
before the opening: 390 px at 1.2 s delay height 2195 at opening and 7 s later;
1440 px at 2.5 s delay 1593 both times at window height 900 (the map is viewport
high; at 806 px it is the 1525 of the table). Shift 0.

The script list of the guard is read from the page's `<script src>` tags. The
expected tab, button and loaded state per script (`SCRIPT_PARTS`) are written by
hand; a new page script without a source or a case fails the test.

Error states viewed at 390 and 1280 px in the preview browser: missing settings
script, missing map script, Steam card after the limit, audit log, Discord-Statistik
with the dated hint. No horizontal overflow, reload buttons 44 px high.

`produkt.mjs bots-dashboard`: ten pages at 390 and 1280, `walked | 0 missing`.
`git diff --check` clean, `gitleaks` over the new commits without findings.

`scripts/test_operating_config_ui.cjs` was cross-read: it loads only the settings
panel, calls `loadOperatingConfig()` itself and asserts on loaded cards.

From round four, closed here: a late settings script no longer adds content under
the error sentence.

## Own choices

- 8 s as the limit.
- A tab that opens while the boot run is still pending or succeeded shares it;
  after a failed or aborted one it fetches anew.
- Scrims and clips are preloaded at boot as before, the knowledge map is not.
- When the page data is incomplete, the start view stays empty until the answers
  arrive (at most 8 s) instead of showing a half view.
- The new hint element in Discord-Statistik and the audit button appear only after
  a failure.
- "Neu laden" for a missing script reloads the whole page: a script cannot be
  fetched again for one part without rebuilding its wiring.

## Open

- After a later 401 or 403, the knowledge map and knowledge status stay on screen
  until "Karte neu laden": they are not refetched when the tab is reopened. Older
  than this round. "Karte neu laden" itself keeps both on a temporary failure and
  clears both on 401 or 403 since the integrator's fix (`SWEEP-R5.md`).
- With the map script missing, "Suchen" and the two view buttons stay visible but
  do nothing; the status text and "Neu laden" lead out of the state.
- Some error sentences append the server's message (also open after round four).
- `scripts/test_operating_config_ui.cjs` got one line (it calls
  `loadOperatingConfig` itself now) and was not run: it launches its own Chromium.
- This session ran on Sonnet, which the global rules forbid for agents.
- The open items of the previous round (preview tool, proxy coverage, HTTP client
  per request) are unchanged.
