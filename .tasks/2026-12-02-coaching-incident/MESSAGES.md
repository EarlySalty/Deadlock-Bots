# Coaching: alles, was der Bot senden kann

| Nachricht | Auslöser | Empfänger |
|---|---|---|
| „Hey {coach_name}, ab heute laufen Coaching-Anfragen neu: Jede Anfrage bekommt eine Karte in {kanal_anfragen} … Gerade warten dort {anzahl_offen} ältere Anfragen auf einen Coach. … Coach-Hilfe: …/coaching/coach/hilfe“ | Launch-Schritt `collected_dm`, nur manuell | jeder Coach mit Coach-Rolle (DM) |
| „Hey {coach_name}, schön, dass du dabei bist 🙂 … richte hier kurz dein Profil ein: …/coaching/coach/profil … Alles andere steht hier: …/coaching/coach/hilfe“ | Coach-Rolle nach dem Launch erhalten, oder Launch-Schritt `welcome_existing_coaches` | neuer Coach (DM) |
| „Hey {coach_name}, dein Coach-Profil ist noch nicht vollständig. Trag Main Heroes, Wunsch-Helden, Rangbereich, Erfahrung und Zeiten ein, dann bekommst du Anfragen, die zu dir passen: …/coaching/coach/profil“ | 7 Tage nach der Begrüßung, Profil unvollständig | Coach (DM) |
| „Neue Coaching-Anfrage von {spieler} … Warum du sie bekommst: {grund} … Wer zuerst „Coaching übernehmen“ drückt, bekommt die Anfrage. Alle Infos findest du hier: {link}“ + Buttons „Coaching übernehmen“, „Keine Zeit“ | neue Anfrage | passende Coaches (DM) |
| „{spieler} hat dich als Wunschcoach angegeben! … Die Anfrage ist gleichzeitig für alle anderen Coaches offen. …“ + Buttons | neue Anfrage mit Wunschcoach | Wunschcoach (DM) |
| „Die Anfrage von {spieler} wartet seit 7 Tagen auf einen Coach, deshalb habe ich sie dir zugewiesen. … Bitte antworte bis {frist} …“ + Buttons | Anfrage 7 Tage ohne Coach, danach je 24 h der nächste | zugewiesener Coach (DM) |
| „Das Coaching von {spieler} ist seit 21 Tagen angenommen, aber es gab noch kein gemeinsames Voice. Deshalb gebe ich es an dich weiter. …“ + Buttons | 21 Tage nach Annahme ohne gemeinsames Voice | nächster Coach (DM) |
| „Die Anfrage von {spieler} hat bisher kein Coach übernommen, alle wurden schon gefragt. Sie liegt jetzt bei dir. …“ | alle Coaches der Kette haben abgelehnt oder nicht geantwortet | Owner (DM) |
| „{coach_mention} Ich konnte dir keine DM schicken, deshalb schreibe ich dir hier: {nachricht}“ | DM an einen Coach geschlossen (nicht bei Opt-out, nicht bei gesperrtem Empfänger) | Coach, Ping in 🏴‍☠️coach-chat |
| Karte „🎮 Neue Coaching-Anfrage“ mit Spielerangaben + Button „Coaching übernehmen“ | neue Anfrage | Kanal Coaching-Anfragen, ohne Ping |
| Karte bearbeitet zu „✅ Coaching abgeschlossen“ bzw. „🚫 Coaching abgebrochen“; Karte gelöscht nach Annahme | Abschluss, Abbruch, Annahme | Kanal Coaching-Anfragen, ohne Ping |
| „{coach_mention} {spieler_mention} Hier läuft euer Coaching. Sprecht euch ab und findet einen Termin. …“ + Button „Freigeben“ | Anfrage angenommen, Thread „Coaching {spieler} ({held})“ angelegt | Coach und Spieler, Ping im Thread |
| „{coach_mention} {spieler_mention} Hey ihr zwei 👋 Coachings laufen ab jetzt in eigenen Threads, deshalb ist eure Anfrage hierher umgezogen. …“ | Launch-Schritt `legacy_threads`, nur manuell | Coach und Spieler, Ping im Thread |
| „{coach_mention} {spieler_mention} Euer Coaching ist seit 14 Tagen angenommen, aber ihr wart noch nicht zusammen im Coaching-Voice. …“ | 14 Tage nach Annahme ohne gemeinsames Voice | Coach und Spieler, Ping im Thread |
| „Danke für dein Coaching mit {spieler}! Trag hier kurz die wichtigsten Punkte für deinen Spieler ein, das dauert nur ein paar Minuten: {link}“ | Coaching abgeschlossen | Coach (DM) |
| aus, nur nach Freigabe: „Kleine Erinnerung: Für dein Coaching mit {spieler} fehlen noch die Key Takeaways. Hier kannst du sie eintragen: {link}“ | 3 Tage nach dem Takeaway-Link ohne geteilte Notiz | Coach (DM) |
| „Dein Coaching mit {coach} ist abgeschlossen. Deine Takeaways, Ziele und Termine findest du unter Mein Coaching: …/coaching/mein-coaching …“ | Coaching abgeschlossen | Spieler (DM) |
| „{spieler_mention} Das Coaching ist abgeschlossen. Deine Takeaways, Ziele und Termine findest du unter Mein Coaching: … Für ein weiteres Coaching stell einfach eine neue Anfrage.“ | Coaching abgeschlossen, danach Thread gesperrt und archiviert | Spieler, Ping im Thread |
| Embed „🎮 Coaching abgeschlossen!“, „Deine Coaching-Session mit **{coach_name}** ist beendet. …“, „⭐ Gib uns Feedback“, „Du hast nun für **5 Tage** Zugriff auf unseren Feedback-Kanal. …“ | Coaching abgeschlossen (10 Min. getrennt im Voice) | Spieler (DM) |
| Coaching-Aktiv-Rolle vergeben bzw. entfernt | Anfrage gestellt bzw. abgeschlossen oder geschlossen | Spieler (Rollenänderung) |
| Feedback-Rolle für 5 Tage vergeben, danach entfernt | Coaching abgeschlossen | Spieler (Rollenänderung) |
| „👉 **Bereit loszulegen?** Stell deine Coaching-Anfrage direkt über den Button unten auf unserer Website …“ + Button „Coaching-Anfrage starten“ | Panel anlegen oder aktualisieren | Coaching-Kanal, ohne Ping |
| „Die Anfrage gehört jetzt dir. Weiter geht es im Thread: {thread}“ | Klick „Coaching übernehmen“ | klickender Coach (nur für ihn sichtbar) |
| „Die Anfrage gehört jetzt dir. Den Thread konnte ich gerade nicht anlegen, ich versuche es gleich noch einmal.“ | Klick „Coaching übernehmen“, Thread fehlgeschlagen | klickender Coach (nur für ihn sichtbar) |
| „Diese Anfrage ist bereits vergeben.“ | Klick auf vergebene Anfrage | klickender Coach (nur für ihn sichtbar) |
| „Alles klar, du stehst bei dieser Anfrage unter „Keine Zeit“. Ich frage den nächsten Coach.“ | Klick „Keine Zeit“ | klickender Coach (nur für ihn sichtbar) |
| „Du hast die Anfrage freigegeben. Sie ist wieder für alle Coaches offen, und du stehst bei ihr unter „Keine Zeit“.“ | Klick „Freigeben“ | klickender Coach (nur für ihn sichtbar) |
| „Diese Session läuft nicht mehr.“ | Klick auf beendete Session | Klickender (nur für ihn sichtbar) |
| „📅 **Coaching-Termin geplant** … {coach} hat ein Coaching mit dir angesetzt: **{datum}** …“ | Termin auf der Website angelegt | Spieler (DM, alter Website-Pfad) |
| „⏰ **Erinnerung** … dein Coaching mit {coach} startet **{datum}** (in unter 2 Stunden).“ | Termin in unter 2 Stunden | Spieler (DM, alter Website-Pfad) |
| „❌ **Termin abgesagt** … dein Coaching mit {coach} am {datum} findet nicht statt. Bei Fragen melde dich beim Coach.“ | Termin auf der Website abgesagt | Spieler (DM, alter Website-Pfad) |
