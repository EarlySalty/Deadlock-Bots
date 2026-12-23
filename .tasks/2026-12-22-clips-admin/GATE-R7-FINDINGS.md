# Gate round 6 (manager round 2 of 4): BLOCK

```text
HIGH (Code): 2 | MEDIUM (Code): 0 | Gefiltert/Hinweise: 0
[claude-opus-5-6] BLOCK: All ten previous findings are fixed, but the new draft handling binds a finished save to whatever entry is open by then, so the next save overwrites the wrong reaction role mapping or Zeitvorlage.
1. service/static/dashboard.html:5198-5202 | BLOCKING | When a reaction role save answers, saveReactionRole writes the saved mapping's ID into the hidden ID field without checking that the form still shows that mapping. If the admin has opened another mapping or 'Neue Zuordnung' and started typing, the reload now keeps that draft, so the form holds the new content under the old mapping's ID. | An admin saves mapping A, clicks 'Neue Zuordnung' while the request is still running and starts typing. Neither the form nor the buttons are locked. The answer sets reactionRoleIdInput to A, and because the form is edited, loadReactionRolesRun does not refill it. The next 'Speichern' sends A's ID with the new content, and save_mapping (reaction_roles.rs:227-254) runs UPDATE ... WHERE id = A. Mapping A is overwritten, no new mapping is created, and the page reports 'Gespeichert.' Before this fix the reload refilled the form with A, so ID and content matched again. The hero form has the same mismatch at line 4906: selectedHeroId returns to the saved hero while another hero's draft is on screen, so 'Löschen' targets the wrong hero, although its question names that hero.
2. service/static/dashboard.html:5677-5680 | BLOCKING | saveScrimPreset sets scrimSelectedPresetId to the saved Zeitvorlage when the answer arrives, even if the admin has meanwhile opened another one or a new one. Since the reload now keeps an edited preset draft, that draft stays on screen under the wrong preset ID. | An admin saves Zeitvorlage A, clicks 'Neue Zeitvorlage' before the answer arrives and types a name. The answer sets scrimSelectedPresetId to A, and the reload skips selectScrimPreset because the draft is edited (line 6661). The next 'Zeitvorlage speichern' sends PUT /api/scrims/slot-presets/A with the new name and slots. A is overwritten and the new Zeitvorlage never exists, while the page says 'Zeitvorlage gespeichert.' Before this fix the reload loaded A into the editor again, so ID and content matched.
FIXED: #1
FIXED: #2
FIXED: #3
FIXED: #4
FIXED: #5
FIXED: #6
FIXED: #7
FIXED: #8
FIXED: #9
FIXED: #10
GATE: Diese Runde lief als Manager-Runde 2 von 4.
GATE: Der Gate-Manager gibt eine weitere Runde frei (Manager-Runde 3 von 4). Einen frischen Fixer mit seiner Begruendung beauftragen, dann das Gate erneut starten.
Begruendung des Gate-Managers:
Decision: one more round is permitted (manager round 3 of 4).

Reasoning

The rounds are converging, not circling. The last fix closed all ten blocking findings of the previous round: the missing CSV columns, the outage text on rejected input, the audit paging counters and the drafts lost on reload. None of them is reported again, and the placeholder class stays closed.

Two blocking findings are open, and they are one defect. Both are real and are side effects of the draft fix. A save answer writes the saved entry's ID into a form that has meanwhile moved on to another entry or a new one. Before, the reload refilled the form and hid this. Now the draft stays, so the next save overwrites the old entry and the page still says it saved. That is silent data loss, so it must be fixed before merge.

The fix needs no product decision and fits one pass. I did not read the diff; this rests on the findings and the ledger.

This is the second round in a row where a fix around save and reload timing opened a neighbouring defect. If the next round blocks again on a timing defect in these forms, I will stop and hand the user the choice between locking forms during save and the current free editing.

Instruction for the fixer

Fix the class "late save answer applied to a form that has moved on" as a whole, in `service/static/dashboard.html`.

1. Reaction roles, lines 5198-5202 (finding #11). `saveReactionRole` may write the saved ID into `reactionRoleIdInput` only if the form still shows the entry the request was sent for. If the admin has opened another mapping or 'Neue Zuordnung' meanwhile, leave the form and its ID alone and only update the list.

2. Hero form, line 4906 (same finding). `selectedHeroId` must not jump back to the saved hero while another hero's draft or a new-hero draft is on screen. 'Löschen' and 'Speichern' must always target the hero the form shows.

3. Zeitvorlage, lines 5677-5680 (finding #12). `saveScrimPreset` may set `scrimSelectedPresetId` only if the editor still shows the preset that was saved. A new draft started meanwhile must keep an empty ID, so its save creates a new Zeitvorlage.

4. Use one rule for all three: remember at send time which entry the form shows, and compare when the answer arrives. Do not solve this by going back to refilling the form on reload; the draft protection from the last round stays.

5. Search the rest of `dashboard.html` and the other scripts under `service/static` for every save, create or delete handler that sets a selected ID or hidden ID field from its answer. Apply the same rule to each, including the Scrim row inputs and the global build name. Check delete answers too: a late delete answer must not clear or reselect a form that shows another entry.

6. Noise: none. Both findings are real.

Before handing back, verify in the browser with a delayed API at 390 px and 1440 px. For each of the three forms:
- Save entry A, switch to a new entry before the answer arrives, type, then save again. A must be unchanged and a new entry must exist.
- Save A, open entry B before the answer arrives, then delete. B must be deleted, not A.

Then run `scripts/test_dashboard_ui.cjs` and the dl-dashboard build, format, lint and tests.
Alle BLOCKING-Funde (Gewicht high und medium) selbst an der Ursache beheben und die betroffenen Tests erneut ausführen. LOW-Zeilen sind optional und sperren nie: beheben, wenn es billig und sicher ist, sonst stehen lassen; eine LOW-Zeile, deren Text sagt, warum der Hook sie herabgestuft hat, nennt diesen Grund selbst. Jeder BLOCKING-Fund steht für eine Fehlerklasse: die ganze Klasse in den Dateien dieses Branches beheben, alle Zwillinge und alle Aufrufer derselben Stelle dort, nicht nur die genannte Zeile. Keine Dateien außerhalb des Branches anfassen, um Zwillinge zu jagen: was der Hook ins Backlog schreibt, steht als HOOK-BACKLOG im Urteil und ist für ein späteres Repo-Review notiert. Ein Zwilling außerhalb ohne HOOK-BACKLOG-Zeile blockiert (Pfad kein normaler Dateiname im Repo, geänderte Dateien nicht lesbar oder Backlog nicht geschrieben) und wird wie ein normaler Fund behoben. Ein Zwilling in einem anderen Repository ist kein Fund dieses Branches und wird hier nicht behoben; eine Notiz, die ihn nur erwähnt, ist selbst kein Zwilling. Zusammengehörige Funde in einer Fix-Runde lösen, keine weiteren Worker starten. Fixes als neue Commits ergänzen, nicht zwischen den Runden amendieren. Die nächste Runde prüft den vom Fix geänderten Code und dessen Aufrufer und meldet dort neue Funde, deshalb muss jeder Fix seine Invarianten und Eingabeklassen selbst einhalten. Nutzerseiten, Routen, Anmeldung und Seitenaufbau prüft jede Runde für die ganze Änderung neu, auch live im Browser: jeder Fix an einer Seite wird vor der nächsten Runde bei 390 und 1280 px und in jedem Sitzungszustand und Formularzustand, den er berührt, selbst angesehen (Skill `rolle-sicht-pruefer`, `claude-config/tools/sichtpruefung/produkt.mjs`). Ein offener Defekt bleibt gesperrt; ein fehlendes Urteil ist keine Freigabe. Vor dem Fix den Skill `gate-learning` laden: Ursache je Befund einordnen, neue Eingabekanten eines Fixes testen und je Befund eine Ledger-Zeile schreiben.

```
