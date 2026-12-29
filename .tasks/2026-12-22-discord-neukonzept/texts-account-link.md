# Final German texts: "Account verknüpfen" and the remaining panels

Buttons are grey. Each card is one Components V2 container with the gold accent.

## Channel deadlock-rang (live only after `rang-guide-apply`)

`assets/rang_guide_texts.toml`:

```toml
# Rang-Guide Texte für /serversync/rang-guide-apply.
# Owner-Workflow: Datei editieren, dann POST /serversync/rang-guide-apply ausführen.
# Fehlende Felder fallen auf Compile-Defaults zurück.

[texts]
card = """### Account verknüpfen
Freiwillig und in einem Schritt: Drück unten auf **Account verknüpfen** und melde dich bei Steam an. Mehr ist nicht nötig, du bekommst dabei keine Freundschaftsanfrage.

Damit können wir deine MMR einschätzen und sehen, wo du gut hinpasst.

**Was gespeichert wird**
Deine Discord-ID, deine SteamID, dein Steam-Anzeigename und deine Rang-Daten. Dein Passwort sehen wir nie. Deinen Rang fragen wir bei der Deadlock-API ab, dafür geht nur deine Steam-Kontonummer dorthin.

**Wieder lösen**
Mit **Verknüpfung entfernen** löschst du die Verknüpfung jederzeit. Du kannst dich danach neu verknüpfen."""
twitch_hint = "-# Optional: Wenn du auf Twitch zuschaust, verknüpf dein Twitch-Konto, dann erkennt dich der Bot in Partner-Streams."

[buttons]
account_link = "Account verknüpfen"
unlink = "Verknüpfung entfernen"
twitch_link = "Twitch verknüpfen"
```

## Channel server-faq (card and answers, live only after `faq-apply`; click answers go live with the bot deploy)

`assets/faq_texts.toml`:

```toml
[texts]
title = '### Server-FAQ · Deutsche Deadlock Community'
body = '''Wähl unten deine Frage aus. Die Antwort siehst nur du.
Nichts Passendes dabei? Server-, Bot- und Concierge-Fragen stellst du in <#1491953161747955853>. Für Support oder Moderation öffnest du ein Ticket in <#1459628609705738539>.'''
placeholder = 'Wähl deine Frage …'

[[options]]
value = 'f1'
label = 'Wie bekomme ich einen Deadlock-Invite?'
answer = '''**Wie bekomme ich einen Deadlock-Invite?**
Frag in <#1464736918951432222> nach einem Invite und schreib deinen Steam-Freundescode dazu. Für die Einladung braucht unser Steam-Bot eine Steam-Freundschaft mit dir: Schickt er dir eine Anfrage, nimm sie auf Steam an. Danach kann dich der Bot oder jemand aus der Community einladen.'''

[[options]]
value = 'f2'
label = 'Muss ich dem Bot eine Steam-Freundschaftsanfrage schicken?'
answer = '''**Muss ich dem Bot eine Steam-Freundschaftsanfrage schicken?**
Nein, selbst schicken musst du keine. Braucht der Bot eine Steam-Freundschaft, etwa für eine Playtest-Einladung, schickt er **dir** die Anfrage und du nimmst sie nur an. Kam nichts an? Dann Steam → Freunde → „Freund hinzufügen“ → Freundescode **820142646** eingeben. Damit findest du unseren Bot eindeutig, unabhängig vom Anzeigenamen.'''

[[options]]
value = 'f3'
label = 'Wie lange dauert mein Invite?'
answer = '''**Wie lange dauert mein Invite?**
Sobald deine Steam-Freundschaft mit dem Bot bestätigt ist, dauert es in der Regel nur ein paar Stunden, oft schneller. Wenn es deutlich länger hängt, schau in „Mein Invite hängt: was tun?“.'''

[[options]]
value = 'f4'
label = 'Mein Invite hängt: was tun?'
answer = '''**Mein Invite hängt: was tun?**
Fast immer liegt es an einem von drei Punkten: Dein Steam-Freundescode fehlt (poste ihn in <#1464736918951432222>), die Freundschaftsanfrage des Bots ist auf Steam noch nicht angenommen, oder dein Steam-Account ist „limited“ (siehe die Frage dazu). Geh die drei kurz durch. Wenn es dann immer noch klemmt, frag dort nach. Bei einem konkreten technischen Problem öffnest du ein Ticket in <#1459628609705738539>.'''

[[options]]
value = 'f5'
label = 'Kann mich ein Mensch direkt einladen?'
answer = '''**Kann mich ein Mensch direkt einladen?**
Ja, Mitglieder mit verknüpftem Steam-Account können Freunde persönlich einladen. Frag am besten direkt die Person, die dich hergeholt hat, oder schreib in <#1464736918951432222>. Ist dein Steam-Account nicht verknüpft, häng deinen Steam-Freundescode an. Kennt der Bot deinen Code, fragt er nach einer halben Stunde nach, ob du schon eine Einladung hast. Hat dich unser Steam-Bot bis dahin schon eingeladen, spart er sich die Frage, und läuft gerade noch eine Einladung, wartet er sie ab. Antwortest du mit „nein“, lädt er dich direkt ein, wenn ihr schon Steam-Freunde seid. Sonst schickt er dir erst eine Freundschaftsanfrage, und sobald du sie annimmst, kommt die Einladung.'''

[[options]]
value = 'f6'
label = 'Steam sagt „limited account": warum kein Invite?'
answer = '''**Steam sagt „limited account": warum kein Invite?**
Das ist eine Beschränkung von Valve, kein Fehler bei uns: „Limited" sind Steam-Accounts, die noch nie mindestens 5 $ im Steam-Store ausgegeben haben. Solche Accounts können über unseren Weg keine Playtest-Einladung erhalten. Sobald du einmalig für 5 $ irgendwas auf Steam gekauft hast, fällt die Sperre weg. Wenn du unsicher bist, mach ein Ticket in <#1459628609705738539> auf. Das Team geht die Optionen mit dir durch.'''

[[options]]
value = 'f7'
label = 'Wie verknüpfe ich meinen Account?'
answer = '''**Wie verknüpfe ich meinen Account?**
Geh in <#1398021105339334666>, drück dort auf den Knopf zum Verknüpfen und melde dich auf der offiziellen Steam-Seite an. Mehr ist nicht nötig, du bekommst dabei keine Freundschaftsanfrage. Die Verknüpfung ist freiwillig: Damit können wir deine MMR einschätzen und sehen, wo du gut hinpasst.'''

[[options]]
value = 'f8'
label = 'Was passiert beim Verknüpfen mit meinen Daten?'
answer = '''**Was passiert beim Verknüpfen mit meinen Daten?**
Die Verknüpfung ist freiwillig. Damit können wir deine MMR einschätzen und sehen, wo du gut hinpasst. Sie läuft über den offiziellen Steam-Login (OpenID): Wir sehen nie dein Passwort und haben keinen Zugriff auf deinen Account. Gespeichert werden deine Discord-ID, deine SteamID, dein Steam-Anzeigename und deine Rang-Daten. Für den Rang kann deine Steam-Kontonummer an die Deadlock-API gehen. Deine Daten kannst du jederzeit exportieren oder löschen lassen.'''

[[options]]
value = 'f9'
label = 'Wie bekomme oder ändere ich meine Rang-Rolle?'
answer = '''**Wie bekomme oder ändere ich meine Rang-Rolle?**
Deinen Rang gibst du selbst an: beim Onboarding oder jederzeit im „Kanäle & Rollen“-Tab. Dafür brauchst du keine Verknüpfung. Hast du früher verknüpft und bist mit unserem Steam-Bot befreundet, hält er deine Rang-Rolle weiter aktuell.'''

[[options]]
value = 'f10'
label = 'Ich bin ganz neu. Hilft mir jemand?'
answer = '''**Ich bin ganz neu. Hilft mir jemand?**
Ja, genau dafür sind wir da: In der Neue-Spieler-Lane erwartet niemand, dass du schon irgendwas kannst. Spring einfach rein. Dazu gibt's unser komplett kostenloses Coaching (siehe die Frage dazu), und in <#1426220702054355077> ist keine Frage zu einfach. Sag dazu, dass du neu bist, dann holen dich alle da ab, wo du stehst.'''

[[options]]
value = 'f11'
label = 'Wie funktioniert das kostenlose Coaching?'
answer = '''**Wie funktioniert das kostenlose Coaching?**
Komplett kostenlos: Erfahrene Spieler aus der Community nehmen sich Zeit für dich, von den Grundlagen bis zum Rang-Aufstieg. Anmelden kannst du dich über den Coaching-Bereich auf unserer Website (https://deutsche-deadlock-community.de/coaching); deine Anfrage landet direkt beim Coach-Team hier im Discord und ein Coach übernimmt sie.'''

[[options]]
value = 'f12'
label = 'Wo finde ich Mitspieler?'
answer = '''**Wo finde ich Mitspieler?**
Zwei Wege: Schreib in <#1376335502919335936>, dass du Mitspieler suchst, zum Beispiel „Suche Leute für Ranked“. Der Bot antwortet mit passenden Lanes. Oder öffne über <#1513468476365209670> eine Lane für Normale Lane, Ranked oder Street Brawl. Reinsetzen ist ausdrücklich erlaubt, du musst niemanden um Erlaubnis fragen.'''

[[options]]
value = 'f13'
label = 'Wie funktionieren die Voice-Lanes?'
answer = '''**Wie funktionieren die Voice-Lanes?**
Du darfst in jede rein. Unsere Lanes haben keine Türsteher. Wer eine Lane öffnet, wählt den Modus; bei Ranked ist der Rang-Bereich eine Ansage, kein Schloss. Die Regel dahinter ist einfach: Der Lane-Ersteller entscheidet, wer bleibt. Bei Streit entscheiden die Mods. Die Chill-Lanes sind unser rang-egales Wohnzimmer, die Neue-Spieler-Lane ist für alle, die gerade erst anfangen. Nur zuhören ist übrigens auch völlig okay.'''

[[options]]
value = 'f14'
label = 'Pings & Benachrichtigungen einstellen'
answer = '''**Pings & Benachrichtigungen einstellen**
Oben links über dem Kanalbaum findest du „Kanäle & Rollen". Dort schaltest du Benachrichtigungs-Rollen selbst an oder aus und kannst auch deine Onboarding-Angaben jederzeit ändern (das sind reine Angaben über dich, keine Berechtigungen). Für einzelne Kanäle gilt der Discord-Standard: Rechtsklick auf den Kanal → Benachrichtigungen anpassen.'''

[[options]]
value = 'f15'
label = 'Wo fange ich an, und wo kann ich fragen?'
answer = '''**Wo fange ich an, und wo kann ich fragen?**
Folg einfach der Server-Guide-Checkliste oben im Kanalbaum: Sag Hallo in <#1426220702054355077>, such dir Mitspieler und verknüpf, wenn du magst, deinen Account. Am besten in dieser Reihenfolge, ohne Zeitdruck. Server-, Bot- und Concierge-Fragen stellst du in <#1491953161747955853>. Für offene Community-Fragen passt <#1426220702054355077>, für einen Deadlock-Invite <#1464736918951432222>.'''
```

## Channel server-support (live only after `support-apply`)

# Server unterstützen

Hinter der Deutschen Deadlock Community stecken jede Menge Arbeit und eigene Projekte: unsere Bots, die Website, Turnier-Software, das Deadlock Brain und laufende Server-Infrastruktur. Alles davon entsteht direkt für die Community, und mit deiner Unterstützung hilfst du dabei, das Ganze am Laufen zu halten und weiter auszubauen.

## Deine Vorteile

**Rolle Server Unterstützer.** Zeig auf dem Server, dass du Teil der Leute bist, die diese Community und ihre Projekte erst möglich machen.
**Exklusiver VIP & Supporter Bereich.** Du bekommst Zugang zu einem eigenen Rückzugsort abseits vom großen Trubel, um entspannt mit anderen Unterstützern und dem Team zu quatschen, zu zocken und dich auszutauschen.
**Direkter Zugang zur Streamer-Area.** Als Unterstützer bist du bei uns ein vertrauenswürdiges Mitglied. Du kannst direkt mit unseren Streamern im Voice zusammen zocken, dich im Streamer-Bereich austauschen und live mitverfolgen, was wir für die Streamer aufbauen.
**Mittendrin im Turniergeschehen.** Du bekommst Zugang zum Turnier- und Caster-Chat und kannst rund um unsere Turniere direkt mitlesen, mitfiebern und mitschreiben.
**Blick hinter die Kulissen & früher Zugang.** Neue Features, Community-Projekte oder Clip-Ideen siehst du vor allen anderen, kannst sie vorab testen und direkt mitgestalten.

## Steam Bot

**Vollständige Match-Daten direkt von Steam.** Als Unterstützer holt unser Steam Bot deine Matches bevorzugt ab. So bekommst du deine komplette Match-Historie und deinen genauen Rang direkt über Steam, statt nur auf verzögerte Daten von außen zu warten.

## Woran wir noch bauen

**Patch-Watchlist.** Du hinterlegst deine Lieblingshelden und Items und bekommst bei neuen Patches gezielt genau die Änderungen, die für dich wichtig sind.
**Deadlock Brain & Build-Helfer.** Nicht einfach nur irgendein Build hingeworfen, sondern echte Erklärungen, welche Items zu deinem Spielstil und gegen bestimmte Gegner passen.
**Coaching-Material.** Zusätzliche Guides, Übungspläne und Lernmaterial speziell für Unterstützer.
**Mitbestimmen.** Du entscheidest mit, welche Features und Projekte wir als Nächstes angehen.

## Was natürlich kostenlos bleibt

Der ganze Kern vom Server bleibt für alle offen. Mitspieler suchen, normale Voice-Channels, Community-Abende, reguläre Turniere, Scrims und das normale Coaching bleiben kostenlos und ohne Pay-to-Win.

**Monatsziel:** {stand} / {ziel}
{balken}

## So kannst du unterstützen

**Monatlich.** {stufen} im Monat, jederzeit kündbar.
**Einmalig.** Betrag frei wählbar, ganz ohne Abo.
**Server-Boost.** Ein Boost für den Server zählt genauso und schaltet dir alle Vorteile frei.

**Twitch-Abo.** Mit einem passenden Twitch-Abo bekommst du die Discord-Unterstützer-Vorteile direkt mit dazu und brauchst kein zweites Abo.

**Twitch-Abo.** Mit einem passenden Twitch-Abo bekommst du die Discord-Unterstützer-Vorteile ebenfalls mit dazu (Freischaltung aktuell kurz über das Team, bis die automatische Abo-Prüfung aktiv ist). Dein Twitch-Konto kannst du unten schon global verknüpfen.

Danke an jeden Einzelnen, der den Server und die Projekte mitträgt ❤️

-# Hinweis: Als Unterstützer bist du auch ein Stück weit Aushängeschild unserer Community. Bei Fehlverhalten (z. B. Verstößen gegen unsere Serverregeln oder Twitch-TOS) können die Vorteile und Zugänge wieder entzogen werden.

(`SUPPORT_TWITCH` or `SUPPORT_TWITCH_MANUAL` depending on the panel options.)

## Coaching panel (live with the bot deploy)

### Deadlock Coaching
Du willst besser werden? Unsere Coaches helfen dir, dein Spiel gezielt zu verbessern.

**Ablauf**
1. Formular ausfüllen
2. Du bekommst die Coaching-Rolle
3. Ein Coach meldet sich bei dir

**Wichtige Regeln**
• Die Kommunikation findet **ausschließlich** im Coaching-Chat statt.
• Bitte sende **keine** Freundschaftsanfragen oder DMs an die Coaches.
• Sei bereit zu antworten, wenn sich ein Coach meldet.

**Fragen nach dem Coaching?**
Stell sie in <#1426220702054355077> statt per DM an deinen Coach. Dann sehen alle die Antwort und andere mit dem gleichen Thema lesen direkt mit.

**Bereit loszulegen?** Stell deine Coaching-Anfrage direkt über den Button unten auf unserer Website. Dort füllst du in einer Minute alles aus, der Rest läuft von selbst.

## Replies and panels the bot sends by itself (live with the bot deploy)

- Steam panel buttons: "Account verknüpfen", "Verknüpfung entfernen"
- Command descriptions: "Zeigt deinen Link, um deinen Account zu verknüpfen.", "(Admin) Panel „Account verknüpfen“ in diesem Channel posten."
- Concierge button: "Account verknüpfen"
- Voice nudge DM, title "Account verknüpfen": Schön, dass du so oft in unseren Voice-Lanes bist. Wenn du magst, verknüpf deinen Account. Das ist freiwillig, läuft über die Anmeldung bei Steam und hilft uns, deine Spielstärke (MMR) einzuschätzen und zu sehen, wo du gut reinpasst. Den Knopf dafür findest du unten. Und wenn du Fragen hast, schreib mir einfach, ich bin per DM da.
- Dashboard, Steam already linked: "Dein Steam-Konto ist bei uns auch schon verknüpft, da musst du nichts weiter tun."
- Dashboard, in Discord only: "... aber noch nicht verknüpft. Wenn du magst, drück im Server auf „Account verknüpfen“. Das ist freiwillig und hilft uns, deine Spielstärke einzuschätzen."

## Server rules and mentor guide (live only after `regelwerk-apply` / next guide update)

- Regelwerk "Wegweiser": "Account verknüpfen (freiwillig)", find teammates links to <#1376335502919335936>.
- Paten-Leitfaden: "Account verknüpfen: <#1398021105339334666>", "Mitspieler suchen: <#1376335502919335936>".
