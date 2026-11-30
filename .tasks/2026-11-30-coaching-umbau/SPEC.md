# Spec: Coaching-Umbau

Stand 30.11.2026. Ergebnis des Interviews, 28 Entscheidungen. Ein Paket, ein Start.

## 1. Ziel

Jede Coaching-Anfrage wird zuverlässig von einem Coach übernommen. Coaches werden aktiv angesprochen
und in die Pflicht genommen, Spieler nicht. Die Webseite wird so strukturiert, dass Spieler und Coaches
sie ohne Erklärung verstehen.

Erfolg nach dem Start: Der Median bis zur Annahme sinkt unter den heutigen Wert von 8,8 Stunden, und
jede nach dem Start erstellte Anfrage ist spätestens an Tag 8 einem Coach zugewiesen.

## 2. Nicht im Paket

- Brain mit mehreren Wissensbereichen und zentraler Rechteverwaltung („Company Brain“), eigene Aufgabe.
- Annahme über die Webseite, Tickets, KI-Zusammenfassung, Ablauf offener Anfragen, Rückfragen an Spieler.
- Reservierung für den Wunschcoach (Einstellwert bleibt 0 h).

## 3. Ablauf in Discord

### 3.1 Anfrage und Karte
- Die Anfrage entsteht wie heute über das Formular auf der Webseite.
- Der Bot postet die Karte nur in `🎓coaching-anfragen`. Der Kanal ist für alle nur lesbar, auch für Coaches.
- Die Karte hat „Coaching übernehmen“ und „Keine Zeit“. „Keine Zeit“ gilt je Anfrage und steht mit Namen
  auf der Karte und in der Übersicht der Webseite.
- Im 💬coaching-chat erscheinen keine Karten mehr.
- Der Spieler bekommt die Rolle „Coaching aktiv“ beim Erstellen und behält sie bis zum Abschluss oder
  Schließen. Die heutige 7-Tage-Frist der Rolle entfällt.

### 3.2 Vorschlags-DM
- Sofort nach dem Erstellen geht eine DM an alle passenden Coaches und an alle mit leerem Profil. Passt
  die Anfrage auf niemanden, geht sie an alle. Coaches im Urlaub bekommen nichts.
- Ein Coach passt, wenn der Held der Anfrage in seinen Main Heroes oder Wunsch-Helden steht und der Rang
  in seinem Bereich liegt.
- Die DM nennt den Grund (Held, Rang, leeres Profil, Wunschcoach, „passt auf niemanden“) und hat
  „Coaching übernehmen“ und „Keine Zeit“. Wer zuerst drückt, bekommt die Anfrage. Alle späteren
  Klicks, auch auf alte DMs, bekommen die Antwort „bereits vergeben“.
- Hat der Spieler Steam verknüpft, stehen die Zahlen des Pre-Checks in der DM.
- Der Wunschcoach bekommt eine eigene DM mit dem Hinweis, dass er gewünscht wurde. Kein Vorrang.
- Sind die DMs eines Coaches geschlossen, erwähnt der Bot ihn im 🏴‍☠️coach-chat.
- Vorschlags-, Zuweisungs- und Sammel-DMs an Coaches umgehen die DM-Abmeldung. Alle anderen DMs
  beachten sie.

### 3.3 Annahme und Thread
- Angenommen wird nur in Discord, über Karte oder DM.
- Bei der Annahme verschwindet die Karte. Der Bot öffnet einen öffentlichen Thread im 💬coaching-chat,
  postet das Panel und erwähnt Coach und Spieler.
- In Threads schreiben nur die Coach-Rolle und „Coaching aktiv“. Alle anderen lesen nur.
- Im Panel: „Coaching abgeschlossen“ (Ausweg), „Freigeben“, „Abbrechen (User meldet sich nicht)“.

### 3.4 Freigeben
- „Freigeben“ geht vor und nach der Annahme. Die Karte erscheint wieder im Anfragen-Kanal, der Coach
  steht unter „Keine Zeit“, der Thread bleibt und wird vom nächsten Coach weiterbenutzt.
- Die Fristen aus 3.5 beginnen mit der Freigabe neu.

### 3.5 Fristen
- **7 Tage offen:** Der Bot weist zu. Zuerst Coaches mit den wenigsten laufenden Coachings, bei
  Gleichstand Zufall, nie Coaches im Urlaub oder mit „Keine Zeit“ für diese Anfrage. Der Coach hat 24 h.
  Bei „Keine Zeit“ oder ohne Reaktion kommt der nächste. Sind alle durch, landet die Anfrage beim Owner.
- **Tag 14 nach Annahme ohne gemeinsames Voice:** Erinnerung im Thread an Coach und Spieler.
- **Tag 21:** Weitergabe an den nächsten Coach, 24 h je Coach.
- **Tag 30:** Die Anfrage wird still geschlossen, der Thread gesperrt und archiviert, keine Nachricht.
  Tag 30 zählt ab der ursprünglichen Annahme, auch nach einer Weitergabe.
- Offene Anfragen laufen nie ab.

### 3.6 Abschluss
- Automatisch über Voice wie heute, aber erst nach 10 Minuten Trennung.
- Beim Abschluss: Thread sperren und archivieren, Rolle „Coaching aktiv“ weg, Belohnungsrolle und
  Umfrage wie heute.
- Der Coach bekommt eine DM mit Link zum Eintragen der Key Takeaways. Der Spieler bekommt den Link zu
  seinem Dashboard per DM und zusätzlich im Thread, bevor dieser gesperrt wird.
- Fehlen die Takeaways nach 3 Tagen, erinnert der Bot den Coach genau einmal.
- Alles Weitere läuft über eine neue Anfrage.

## 4. Coaches

- **Profil:** Main Heroes, Wunsch-Helden, Rangbereich, Erfahrung, Zeiten, Urlaub mit Enddatum. Alles
  außer Urlaub steht im öffentlichen Profil. Urlaub sehen Coach und Owner.
- **Onboarding:** Ausgelöst durch die Coach-Rolle. Willkommens-DM mit Link, Checkliste im Coach-Bereich,
  eine Erinnerung nach 7 Tagen. Ein unvollständiges Profil sperrt nichts.
- **Urlaub:** Keine Vorschläge und keine Zuweisungen in der Zeit.
- **Coach-FAQ:** Eigener Kanal, nur für Coaches. Das Wissen wird getrennt geschrieben: Ablauf für alle,
  Erwartungen und Werkzeuge nur für Coaches.
- **Deadlock Brain:** Der Ablauf für alle („So läuft's“) kommt als öffentliche Docs-Seite ins Brain. Das
  Wissen nur für Coaches kommt erst mit dem Company Brain dazu.

## 5. Webseite

Festes Menü links, auf dem Handy hinter einem Knopf. Jede Seite beginnt mit einem Satz, wozu sie da ist.
Alle Links aus Bot und DMs führen auf `https://deutsche-deadlock-community.de/coaching/...`.

| Gruppe | Sichtbar für | Seiten |
|---|---|---|
| Coaching | alle | Coaches, Coaching anfragen, So läuft's |
| Mein Bereich | eingeloggt | Mein Coaching (Anfragen mit Status, Takeaways, Ziele, Termine) |
| Coach-Bereich | Coach-Rolle | Übersicht, Meine Coachings, Offene Anfragen, Termine, Mein Profil, Coach-Hilfe |
| Leitung | Owner | Gesamtübersicht |
| Scrims | wie heute | unverändert |

- **Formular:** Erfahrung und Zeiten als feste Auswahl statt Freitext. Wunschcoach als freiwilliges Feld.
  Steam bleibt freiwillig.
- **Meine Coachings:** Nur die eigenen Spieler. Je Coaching eine Seite mit Takeaways, Zielen,
  Meilensteinen, Pre-Check und Link zum Thread.
- **Offene Anfragen:** Nur lesen, mit „Keine Zeit“-Anzeige und Link zur Karte in Discord.
- **Pre-Check:** Nur für Coaches, nur bei verknüpftem Steam, unter „Offene Anfragen“ und auf der Seite
  des Coachings. Zeigt Zahlen und Matchliste, ohne KI.
  Matchdaten werden nicht gespeichert und beeinflussen das Matching nicht.
- **Takeaways:** Freiwillig, vom Coach auf der Webseite eingetragen. Sichtbar für Spieler, Coach und Owner.
- **Ziele, Meilensteine, Terminplaner** bleiben erhalten.
- **Gesamtübersicht:** Vier Kopfzahlen (offene Anfragen mit Alter der ältesten, Median bis zur Annahme,
  Anteil per Zuweisung vergeben, Anteil Abschlüsse mit Takeaways) und je Coach für 30 Tage: Vorschläge
  bekommen, übernommen, „Keine Zeit“, nicht reagiert, Zuweisungen, Freigaben, Abschlüsse, davon mit
  Takeaways, Profil vollständig, Urlaub. Jeder Coach sieht im Coach-Bereich nur die eigenen Zahlen.

### Fehler, die mitbehoben werden
- „0 Sessions“ und „Neu im Roster“ bei jedem Coach: Die Zahl wird aus abgeschlossenen Sessions gezählt.
- „Jüngste Sessions“ endet im Juni: Sortierung nach Erstelldatum statt nur nach Voice-Start.
- „Session mit Coach“ und `SURVEY_COMPLETED`: Coach-Name wird geliefert, Status wird übersetzt.
- „Deine Spieler“ zeigt alle 61 Spieler: Filter auf den eigenen Coach.

## 6. Daten

Nur neue Migrationen, nichts Bestehendes wird gelöscht oder umgedeutet.

- **Coach:** Helden (Main, Wunsch), Rangbereich, Erfahrung, Zeiten, Urlaub von/bis, Zeitpunkte von
  Willkommens-DM und Erinnerung.
- **Anfrage:** Erfahrung und Zeiten als feste Werte, Thread, Zeitpunkt der Annahme, Startpunkt der
  Fristen, Zeitpunkte von Erinnerung und Weitergabe.
- **Vorschlagsprotokoll (neu):** je Anfrage und Coach: Art (Vorschlag, Wunsch, Zuweisung, Weitergabe),
  gesendet am, Weg (DM oder Erwähnung), Reaktion (übernommen, Keine Zeit, keine), reagiert am. Daraus
  kommen die Zahlen der Gesamtübersicht. Die heutige Tabelle `coaching.request_opt_outs` speichert nur
  „Keine Zeit“ und bleibt dafür bestehen.
- **Takeaways:** je Session, über die bestehenden Session-Protokolle mit „Für Spieler sichtbar“.

## 7. Start und Altanfragen

1. Migration einspielen.
2. Rechte setzen: `🎓coaching-anfragen` nur lesbar, im 💬coaching-chat Schreiben in Threads nur für
   Coach-Rolle und „Coaching aktiv“.
3. Bot und Webseite ausrollen.
4. Altanfragen übernehmen, einmalig und wiederholsicher:
   - Testanfrage Nr. 76 schließen.
   - Jede offene Anfrage bekommt eine Karte im neuen Kanal. Die Coaches bekommen eine einzige Sammel-DM
     mit Link zum Kanal, ohne Knöpfe je Anfrage.
   - Jede angenommene Anfrage ohne gemeinsames Voice bekommt einen Thread mit Erwähnung von Coach und
     Spieler.
   - Jeder Spieler mit offener oder angenommener Altanfrage bekommt die Rolle „Coaching aktiv“ zurück.
     Der Bot hat sie heute nach 7 Tagen entfernt.
   - Alte Karten im 💬coaching-chat löschen.
   - Alle Fristen zählen ab dem Starttag. In den Median bis zur Annahme gehen Altanfragen nicht ein.
5. Die 9 bestehenden Coaches bekommen die Willkommens-DM.

Vor Schritt 4 und 5 sieht der Owner die Texte von Sammel-DM, Willkommens-DM und Thread-Nachricht und
gibt sie frei.

## 8. Zurückdrehen

- Bot und Webseite: vorheriger Stand wird wieder eingespielt. Die neuen Datenfelder stören ihn nicht.
- Von Hand nötig: offene Karten wieder im 💬coaching-chat posten (der alte Bot bearbeitet Karten nur
  dort) und die Kanalrechte zurücksetzen.
- Nicht umkehrbar: gesendete DMs, gelöschte alte Karten, erstellte Threads. Die Threads bleiben lesbar
  und schaden nicht.

## 9. Annahmen

Diese Punkte habe ich festgelegt, sie wurden nicht einzeln entschieden.

- **Matching:** Held und Rang müssen beide passen. Fehlt im Profil eines von beiden, zählt nur das
  andere. Zeiten und Erfahrung stehen in der DM, entscheiden aber nicht.
- **Owner:** Du bekommst keine Vorschlags-DMs. Du bist nur das Ende der Zuweisungskette.
- **Zuweisung:** Coaches mit den wenigsten laufenden Coachings zuerst, bei Gleichstand Zufall.
- **Fristen nach Coach-Wechsel:** Nach der Weitergabe an Tag 21 bleibt Tag 30 bestehen. Nur eine
  freiwillige Freigabe startet die Fristen neu.
- **Freigabe nach Annahme:** Die laufende Session endet als abgebrochen, der nächste Coach bekommt eine
  neue. So zählt der freigebende Coach nicht mehr als beschäftigt.
- **Abschluss:** Erst nach 10 Minuten Trennung. Der Knopf „Coaching abgeschlossen“ bleibt als Ausweg.
- **Takeaways:** Eine Erinnerung nach 3 Tagen. Sichtbar für Spieler, Coach und dich.
- **DM-Abmeldung:** Nur Vorschlags-, Zuweisungs- und Sammel-DMs umgehen sie. Bei allen anderen DMs an
  Coaches erwähnt der Bot sie stattdessen im 🏴‍☠️coach-chat.
- **Urlaub:** Hat ein Enddatum.
- **Zurückdrehen:** Nur eingeschränkt möglich, siehe Abschnitt 8.
- **Beim Bauen zu prüfen:** Was die Rolle „Coaching aktiv“ in Discord sonst noch freischaltet, weil
  Spieler sie künftig behalten, solange ihre Anfrage offen ist.

## 10. Akzeptanzkriterien

Nummern in Klammern verweisen auf die Entscheidungen im Interview.

**Discord**
1. Eine neue Anfrage erzeugt genau eine Karte in `🎓coaching-anfragen` und keine Nachricht im
   💬coaching-chat. (2, 3)
2. Ein Mitglied ohne Coach-Rolle und ein Coach können im Anfragen-Kanal nicht schreiben. (2)
3. Bei 9 Coaches mit leerem Profil bekommen alle 9 eine DM mit Grund und beiden Knöpfen; ein Coach im
   Urlaub bekommt keine. (8, 9, 17)
4. Mit gefüllten Profilen bekommt nur, wer nach Held und Rang passt, plus alle mit leerem Profil. (8, 20)
5. Drücken zwei Coaches gleichzeitig „Coaching übernehmen“, bekommt genau einer die Anfrage, der andere
   liest „bereits vergeben“. (9)
6. Ein Coach mit geschlossenen DMs wird im 🏴‍☠️coach-chat erwähnt. (10)
7. Ein Coach mit DM-Abmeldung bekommt die Vorschlags-DM trotzdem. (16)
8. Nach der Annahme ist die Karte weg, und im 💬coaching-chat existiert ein öffentlicher Thread mit
   Panel und Erwähnung beider. (4)
9. Ein Mitglied ohne Coach-Rolle und ohne laufende Anfrage kann im Thread lesen, aber nicht schreiben.
   Der Spieler kann auch am Tag 20 noch schreiben. (5)
10. „Keine Zeit“ zeigt den Namen des Coaches auf der Karte und auf der Webseite, nur für diese Anfrage. (15)
11. „Freigeben“ nach der Annahme bringt die Karte zurück, der Coach steht unter „Keine Zeit“, der Thread
    bleibt und wird beim nächsten Coach wiederverwendet. (7)
12. Eine Anfrage, die 7 Tage offen ist, wird einem Coach zugewiesen; nach „Keine Zeit“ oder 24 h geht sie
    an den nächsten, am Ende an den Owner. (12)
13. Eine offene Anfrage wird auch nach 60 Tagen nicht geschlossen, der Spieler bekommt keine Rückfrage. (13)
14. Angenommen ohne Voice: Erinnerung im Thread an Tag 14, Weitergabe an Tag 21, stilles Schließen an
    Tag 30 mit gesperrtem und archiviertem Thread. (14)
15. Trennen sich Coach und Spieler im Coaching-Voice für 5 Minuten, läuft das Coaching weiter; nach 10
    Minuten wird es abgeschlossen. (25)
16. Beim Abschluss ist der Thread gesperrt, archiviert und weiter lesbar. (6)
17. Nach dem Abschluss hat der Coach eine DM mit Takeaway-Link, der Spieler hat den Dashboard-Link per DM
    und im Thread. Nach 3 Tagen ohne Takeaways kommt genau eine Erinnerung. (25)
18. Der Wunschcoach bekommt eine eigene DM, die Anfrage ist gleichzeitig für alle anderen annehmbar. (11)

**Coaches und Webseite**
19. Wer die Coach-Rolle bekommt, erhält die Willkommens-DM (bei DM-Abmeldung eine Erwähnung im
    🏴‍☠️coach-chat) und nach 7 Tagen mit unvollständigem Profil genau eine Erinnerung. Ohne Profil kann er trotzdem Anfragen annehmen. (22)
20. Das öffentliche Coach-Profil zeigt Helden, Rang, Erfahrung und Zeiten. (20)
21. Das Formular lässt bei Erfahrung und Zeiten nur die feste Auswahl zu. (21)
22. Das Menü links zeigt je Rolle nur die erlaubten Gruppen; ein Spieler erreicht keine Seite des
    Coach-Bereichs oder der Leitung, auch nicht per direkter Adresse. (26)
23. „Meine Coachings“ zeigt nur die eigenen Spieler. Takeaways sehen nur Spieler, Coach und Owner. (24, 25)
24. Der Pre-Check erscheint nur für Coaches und nur bei verknüpftem Steam, in der Vorschlags-DM und im
    Coach-Bereich; nach dem Aufruf liegen keine Matchdaten in der Datenbank. (19)
25. Die Webseite bietet keinen Weg, eine Anfrage anzunehmen. (18)
26. Ein Coach mit 3 abgeschlossenen Sessions zeigt „3 Sessions“. „Jüngste Sessions“ zeigt die neuesten
    zuerst. „Mein Coaching“ zeigt Coach-Namen und deutschen Status. (27)
27. Die Gesamtübersicht zeigt die vier Kopfzahlen und die Coach-Tabelle; die Zahlen stimmen mit dem
    Vorschlagsprotokoll überein. Ein Coach sieht nur die eigenen Zahlen.
28. Der Kanal für die Coach-FAQ existiert, ist nur für Coaches sichtbar, und die Seiten „So läuft's“ und
    „Coach-Hilfe“ sind gefüllt. (23)
29. Kein Link aus Bot, DM oder Webseite zeigt auf den Admin-Host.

**Start**
30. Nach der Übernahme hat jede offene Altanfrage eine Karte im neuen Kanal, jede hängende einen Thread,
    und im 💬coaching-chat steht keine alte Karte mehr. Nr. 76 ist geschlossen. Jeder betroffene
    Spieler hat die Rolle „Coaching aktiv“ und kann in seinem Thread schreiben. (28)
31. Ein Neustart des Bots während oder nach der Übernahme erzeugt keine zweite Sammel-DM, keine doppelten
    Karten und keine doppelten Threads. (28)
32. Sammel-DM, Willkommens-DM und Thread-Nachricht gehen erst nach Freigabe der Texte durch den Owner raus.
33. Das Zurückdrehen ist einmal auf einem Teststand durchgespielt: alter Bot läuft mit den neuen
    Datenfeldern, offene Karten stehen wieder im 💬coaching-chat.
