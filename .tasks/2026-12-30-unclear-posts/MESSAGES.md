# Unklare Discord-Posts: neue und geänderte Texte und Sendungen

Dieser Branch fügt keinen neuen Absender hinzu. Er verhindert, dass ein Post nach unklarer Antwort von Discord ein zweites Mal gesendet wird, ändert dafür vier Antworttexte (Teile 1 und 2) und ergänzt bzw. präzisiert Hinweise im Scrim-Log-Channel (Teil 3).

| Nachricht | Auslöser | Empfänger | Gate |
|---|---|---|---|
| „❌ Ich kann nicht bestätigen, dass das Panel gepostet wurde. Prüf den Channel <#…>. Beim nächsten Aufruf schaue ich dort nach, bevor ich neu poste.“ | `/faqpanel`, Discord antwortet unklar oder lehnt den Post ab | aufrufender Admin (ephemeral) | bestehende Rechteprüfung von `/faqpanel` |
| „⚠️ Das Panel steht im Channel, konnte aber nicht gespeichert werden: {Link} Beim nächsten Aufruf übernehme ich es, du musst nichts löschen.“ | `/faqpanel`, Panel gepostet, ID nicht speicherbar | aufrufender Admin (ephemeral) | bestehende Rechteprüfung von `/faqpanel` |
| „❌ Konnte den Panel-Status gerade nicht prüfen und habe nichts neu gepostet. Bitte prüf den Kanal direkt.“ | `/faqpanel`, gespeicherter Stand oder Kanalverlauf nicht lesbar | aufrufender Admin (ephemeral) | bestehende Rechteprüfung von `/faqpanel` |
| „Die zugehörige Umfrage war nicht mehr vorhanden. Deine Antwort konnte nicht gespeichert werden, und ich kann nicht bestätigen, dass sie beim Team angekommen ist.“ | Antwort im Umfrage-Formular, Umfrage fehlt und Team-Log nicht bestätigt | antwortende Person (ephemeral) | Antwort nur auf eigenen Klick |

## Geändertes Sendeverhalten bestehender Nachrichten (Texte unverändert)

| Sendung | Bei klarer Ablehnung | Bei unklarem Ausgang |
|---|---|---|
| FAQ-, Feedback- und Team-Panel, Paten-Panel, Paten-Leitfaden | nächster Lauf postet neu | nächster Lauf liest den Channel und übernimmt die vorhandene Nachricht |
| Patenschaft-Nachricht und Abschlussnachricht | Vormerkung zurück, neuer Versuch | bleibt als erledigt vermerkt, keine Wiederholung |
| Übrige Posts über `modglue.rs` | wie bisher | Zeitlimit 45 s, keine Wiederholung |

### Teil 3: Clip Studio und Scrims

„Keine Verbindung“ heißt: die Sendung hat den Bot nachweislich nicht verlassen. „Unklar“ heißt: Discord hat nicht geantwortet, die Nachricht kann angekommen sein.

| Sendung | Bei keiner Verbindung | Bei unklarem Ausgang | Bei klarer Ablehnung |
|---|---|---|---|
| Clip Studio: gemeinsamer Post-Weg für Ankündigung, Ergebnis und Team-Hinweis | Auftrag läuft später erneut, höchstens bis zur Altersgrenze für Posts (24 h) | nächster Lauf liest den Channel und übernimmt genau diese Nachricht | Auftrag läuft erneut wie bisher |
| Clip Studio: Einreichungs-Panel | wie oben | wie oben, Erkennung über den Job im Button-Link | wie oben |
| Clip Studio: DM an die Einreichenden | Auftrag läuft später erneut | keine Wiederholung | keine Wiederholung, auch bei Opt-out |
| Scrim-Erinnerung | neuer Versuch jede Minute, höchstens 30 Minuten nach dem geplanten Zeitpunkt; verlässt der Bot den Legacy-Betrieb, stellt die Outbox sie zu | keine Wiederholung, Erinnerung gilt als fehlgeschlagen | keine Wiederholung |
| Scrim-Terminstatus | nur die nicht erreichten Teams, jede Minute innerhalb von 1 Stunde nach Freigabe; bei neuer Freigabe oder neuem Lauf wird der alte Wiederholungsstand verworfen | keine Wiederholung | keine Wiederholung |
| Scrim-Terminabfrage | nur die nicht erreichten Teams, jede Minute bis zur Antwortfrist | keine Wiederholung | keine Wiederholung |
| Lobby-Karte und Lobby-Code | nur die nicht erreichten Kanäle für 5 Minuten (ohne bereits gespeicherte Nachrichten neu zu bearbeiten), danach als fehlgeschlagen vermerkt; bei manuellem Zustandswechsel oder neuem Code startet das Zeitfenster neu | fehlgeschlagen, nicht automatisch wiederholt; ein späterer manueller Anlauf liest zuerst den Channel | fehlgeschlagen, nicht automatisch wiederholt |
| Scrim-Ergebnis | vor dem Senden je Kanal und Ergebnis-Vorkommen dauerhaft in der Outbox vorgemerkt; Outbox versucht es bis zu 60-mal im Minutenabstand (rund 1 Stunde); gibt die Outbox danach wegen reiner Verbindungsfehler auf, startet ein erneuter manueller Abruf desselben Ergebnisses einen neuen Sendeversuch; ein neueres oder korrigiertes Ergebnis verwirft wartende Einträge und wird neu gepostet (läuft gerade noch ein älterer Versand, wird es für danach vorgemerkt) | keine Wiederholung, auch nicht nach Absturz oder erneutem Abruf desselben Ergebnisses (auch bei abgebrochenem Eintrag ohne Beweis, dass nichts gesendet wurde) | keine Wiederholung |
| Outbox: verzögerte Posts, Änderungen und DMs | bis zu 60 Versuche, danach „nicht gesendet“ im Scrim-Log; eine neuere Änderung derselben Nachricht ersetzt die wartende | keine Wiederholung, Hinweis im Scrim-Log | keine Wiederholung |

Neue und geänderte Texte im Scrim-Log-Channel (nur Orga):

| Nachricht | Auslöser |
|---|---|
| „Scrim-Erinnerung nicht gesendet: {Grund}. reminder_id=… request_id=…“ mit Grund „Erinnerungszeitpunkt verstrichen“, „Terminabfrage geschlossen“ oder „Durch eine neuere Erinnerung ersetzt“ | fällige Erinnerung wird verworfen |
| „Scrim-Nachricht nicht gesendet: Auch nach {n} Versuchen gab es keine Verbindung zu Discord, es wird nicht weiter versucht. …“ | Outbox gibt nach 60 Versuchen auf |
| „Scrim-Ergebnis wurde nicht in die Teamkanäle gepostet (Match {match_id}): {Grund}.“ | Prüfung abgelaufener Sendesperren vor dem Ergebnis-Post schlägt fehl |
| „Scrim-Ergebnis gespeichert (Match {match_id}[, Sieger: Team {team_id}]). Teamkanäle: {Stand}.“ mit Stand aus „{n} gepostet“, „{n} für später vorgemerkt“, „{n} bereits gepostet (übersprungen)“, „{n} wegen unklarem Stand übersprungen“, „{n} bereits in Zustellung (übersprungen)“, „{n} fehlgeschlagen“ oder „keine Teamkanäle hinterlegt“ | Abschlussmeldung nach gespeichertem Scrim-Ergebnis (erweitert den bestehenden Text um den tatsächlichen Stand je Teamkanal) |
| Fehlergründe in bestehenden Fehlerzeilen für Terminstatus und Lobby-Karte/-Code: „{Team}: keine Verbindung innerhalb von 1 Stunde“, „post {channel_id}: keine Verbindung innerhalb von 5 Minuten“, „{Team}: Teamkanal fehlt“ | Wiederholungsfenster abgelaufen oder Teamkanal fehlt |

Geänderte Link-Ziele (sichtbarer Text unverändert): „Im Studio öffnen“ → `/studio#job-{Job}`, „Ergebnis ansehen“ → `/abstimmung/{Video}#ergebnis`, „Clip einreichen“ → `/einreichen#panel-{Job}`.
