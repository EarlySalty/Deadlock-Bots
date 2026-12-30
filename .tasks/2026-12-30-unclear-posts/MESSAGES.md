# Unklare Discord-Posts: neue und geänderte Texte und Sendungen

Dieser Branch fügt keinen neuen Absender hinzu. Er verhindert, dass ein Post nach unklarer Antwort von Discord ein zweites Mal gesendet wird, und ändert dafür vier Antworttexte.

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
