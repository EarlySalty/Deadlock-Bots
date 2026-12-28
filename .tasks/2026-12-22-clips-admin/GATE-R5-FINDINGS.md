HIGH (Code): 12 | MEDIUM (Code): 2 | Gefiltert/Hinweise: 1
[claude-opus-5-6] BLOCK: The broker call and the blocking CDN script are gone and most tabs now switch only when complete, but the Zweitgehirn tab (#10) still opens on reworded placeholders that later requests fill, and the fix makes the Einstellungen tab open with an unfinished Steam card.
1. service/static/operating-config.js:290 | BLOCKING | medium | The fix changed loadOperatingConfig from waiting for both services to waiting only for Discord. The settings tab now becomes visible while the Steam card is still an empty shell: heading, the placeholder 'Die Einstellungen für Steam erscheinen, sobald sie bereit sind.' (line 106), a search field, two filters and a disabled save button, but no settings. The separate Steam request fills it later. | An admin who opens Einstellungen while the Steam service answers more slowly than the Discord part sees a Steam form without any fields, and it fills in and shifts the page afterwards. At 61a4833b8 the function waited for both loads, so the tab stayed closed until the card had its content or its error text.
2. service/static/dashboard.html:9877 | LOW | Opening Discord-Statistik again now always reruns loadAll. Its catch block destroys all charts and clears the values even on a temporary failure, while the audit, project and brain tabs keep their last values with a dated hint. | An admin who returns to the tab during a short server fault loses figures that were already loaded. The page shows an honest error text with a reload hint, so no wrong value appears. (weight low: optional, never blocks the merge; the fixer may leave it)
STILL: #10
FIXED: #27
FIXED: #28
HOOK-BACKLOG: service/static/activity_stats.html:9 | twin outside this branch, logged for a repo review, not blocking
GATE: Der Gate-Manager gibt eine weitere Runde frei (Manager-Runde 1 von 4). Einen frischen Fixer mit seiner Begruendung beauftragen, dann das Gate erneut starten.
Begruendung des Gate-Managers:
Decision: one more round is permitted (manager round 1 of 4).

**Reasoning**

The branch is converging. Round 1 had about 28 blocking findings across many classes; rounds 2, 3 and 4 each had one or two. Everything outside one class is closed: error texts, label tables, login error pages, audit loader, join sources.

The remaining class is "page assembles behind placeholders". It has come back in every round, each time as a side effect of the previous fix:
- Round 2: the header showed both login and logout links until a fetch answered.
- Round 3: the page request now waited on an uncached broker call.
- Round 4: the settings tab opens before the Steam card has content.

That is close to circling. I still permit a round because both open findings have a concrete fix that needs no user decision, and the reviewer has already named the accepted pattern: a view stays closed until its content or its error text is there.

I could not read the 1 MB diff with the allowed tools, so this rests on the findings and the ledger only.

**Instruction for the fixer**

Fix the class as a whole in one pass, not line by line.

1. **#29, `service/static/operating-config.js:290`.** Restore the behaviour of 61a4833b8: `loadOperatingConfig` waits for both the Discord and the Steam load, and the settings tab becomes visible only when each card has its settings or its error text. A slow or failing Steam service must end in the error text within a bounded time, never in an empty form shell. Do not bring back whatever the round-3 change was meant to fix; read why line 290 was changed first.

2. **#10, `service/static/dashboard.html:2612`, 2619, 2625, 2669, 2856, 3207, 3208, 3239, 3243, 3244, 3352.** No view may be shown with a "Wird geladen…" block that a later request fills.
   - Start view (attention list, figures, clips counts): render from the start data delivered with the page, so no placeholder is ever visible.
   - Other tabs: use the same rule as the settings tab. The panel opens only when its content or error state is complete, in one step, not block by block.
   - Then search both files for every remaining loading placeholder and treat it the same way, including ones the reviewer did not list.

3. **Do not reintroduce the round-2 and round-3 defects.**
   - The page request must not wait on uncached or slow service calls (`fetch_public_links`, `page_data.rs:19`).
   - No blocking external script in the head.
   - The auth header must be correct in the delivered markup.

4. **Low, fix alongside: `dashboard.html:9877`.** When `loadAll` fails temporarily on reopening Discord-Statistik, keep the last values with a dated hint, as the audit, project and brain tabs do. Do not destroy the charts.

5. **Noise, leave as is.** The HOOK-TWIN lines (`attention-list`, `{{DISCORD_LOGIN_URL}}`, `Thema erstellt`, `Ohne Begründung`) are the same identifiers used in markup, style, script and test. Just keep `scripts/test_dashboard_ui.cjs` in step with any markup you change.

Before handing back, check in the browser at 390 px and 1440 px with a throttled connection and a delayed Steam service that no tab shows a placeholder or shifts after opening.

If the next round brings back the same class in a new place, I will stop and hand the user the underlying decision: deliver all tab data with the page, or accept lazily loaded tabs.
Alle BLOCKING-Funde (Gewicht high und medium) selbst an der Ursache beheben und die betroffenen Tests erneut ausführen. LOW-Zeilen sind optional und sperren nie: beheben, wenn es billig und sicher ist, sonst stehen lassen; eine LOW-Zeile, deren Text sagt, warum der Hook sie herabgestuft hat, nennt diesen Grund selbst. Jeder BLOCKING-Fund steht für eine Fehlerklasse: die ganze Klasse in den Dateien dieses Branches beheben, alle Zwillinge und alle Aufrufer derselben Stelle dort, nicht nur die genannte Zeile. Keine Dateien außerhalb des Branches anfassen, um Zwillinge zu jagen: was der Hook ins Backlog schreibt, steht als HOOK-BACKLOG im Urteil und ist für ein späteres Repo-Review notiert. Ein Zwilling außerhalb ohne HOOK-BACKLOG-Zeile blockiert (Pfad kein normaler Dateiname im Repo, geänderte Dateien nicht lesbar oder Backlog nicht geschrieben) und wird wie ein normaler Fund behoben. Ein Zwilling in einem anderen Repository ist kein Fund dieses Branches und wird hier nicht behoben; eine Notiz, die ihn nur erwähnt, ist selbst kein Zwilling. Zusammengehörige Funde in einer Fix-Runde lösen, keine weiteren Worker starten. Fixes als neue Commits ergänzen, nicht zwischen den Runden amendieren. Die nächste Runde prüft den vom Fix geänderten Code und dessen Aufrufer und meldet dort neue Funde, deshalb muss jeder Fix seine Invarianten und Eingabeklassen selbst einhalten. Nutzerseiten, Routen, Anmeldung und Seitenaufbau prüft jede Runde für die ganze Änderung neu, auch live im Browser: jeder Fix an einer Seite wird vor der nächsten Runde bei 390 und 1280 px und in jedem Sitzungszustand und Formularzustand, den er berührt, selbst angesehen (Skill `rolle-sicht-pruefer`, `claude-config/tools/sichtpruefung/produkt.mjs`). Ein offener Defekt bleibt gesperrt; ein fehlendes Urteil ist keine Freigabe. Vor dem Fix den Skill `gate-learning` laden: Ursache je Befund einordnen, neue Eingabekanten eines Fixes testen und je Befund eine Ledger-Zeile schreiben.
