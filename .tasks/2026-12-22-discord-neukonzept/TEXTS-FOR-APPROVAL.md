# Texte zur Freigabe (Branch discord-neukonzept/account-link-main)

Every member-visible text the branch changes against `origin/main`. Nothing here is live yet. Wording is verbatim; a long dash in old texts is written as `[Gedankenstrich]`.

## 1. #rang-verknüpfen (<#1398021105339334666>)

Publisher: `POST /serversync/rang-guide-apply`. Before: hero plus three step banners and several messages. After: one card with the hero banner.

### Alt
> **Steam verknüpfen: Hol dir deinen Rang auf den Server**
> Deine Rang-Rolle, der Zugang zu den Ranked-Lanes und die Mitspieler-Suche hängen alle an einer Sache: Der Server muss wissen, wer du in Deadlock bist. Genau das erledigt die Steam-Verknüpfung in drei kurzen Schritten. Danach läuft alles von selbst.
>
> Das bekommst du damit:
> <:eternus:1316457737621868574> Deine Rang-Rolle: Dein In-Game-Rang wird erkannt und als Rolle angezeigt, immer aktuell
> <:dl_ranked:1522518271306366996> Zugang zum Ranked-Bereich: Die Ranked-Lanes stehen dir offen
> <:dl_casual:1522518264088100995> Bessere Mitspieler-Suche: Du findest Leute auf deinem Skill-Level, und in den Voice-Lanes sieht man live, wer gerade im Match ist
>
> Drück unten auf „Steam verknüpfen“. Du meldest dich kurz bei Steam an (offizieller Steam-Login, wir sehen dein Passwort nie) und gibst danach deinen Steam-Freundescode ein.
>
> Zur Sicherheit: Wir speichern nur, was für die Zuordnung nötig ist, also deine Discord-ID, deine SteamID und deine Rang-Daten. Keine Passwörter, keine Freundesliste, keine Spielstände, nichts geht an Dritte.
>
> Nimm die Freundschaftsanfrage an. Unser Bot <:bebot:1371194884547023080> schickt dir in Steam eine Anfrage. Sobald du sie annimmst, kann er deinen Rang abrufen. Alternativ schickst du selbst eine Anfrage an den Freundescode 820142646, wir nehmen automatisch an.
> Bleib danach mit dem Bot befreundet. Nur so kann er deinen Rang aktuell halten.
>
> Das war's schon: Dein Rang wird erkannt, du bekommst deine Rang-Rolle <:eternus:1316457737621868574> und die Ranked-Lanes <:dl_ranked:1522518271306366996> öffnen sich für dich. Ab jetzt bleibt alles automatisch aktuell, auch wenn du auf- oder absteigst.
> -# Bonus: Über den Servernamen oben links → Verknüpfte Rollen kannst du dir zusätzlich das offizielle Discord-Siegel „Steam Verifiziert“ für dein Profil holen.
>
> - Verknüpft, aber nichts passiert? Drück einmal auf „Rang prüfen“, sonst läuft der Abgleich automatisch alle paar Minuten.
> - Klappt es trotzdem nicht? Prüf die Steam-Freundschaft mit dem Bot (Freundescode 820142646) oder sag den Mods Bescheid.
> - Über „Freundescode eingeben“ kannst du deinen Code jederzeit nachtragen oder korrigieren.

Buttons: „🔗 Steam verknüpfen“, „✅ Discord-Verknüpfung herstellen“, „🔢 Freundescode eingeben“, „📊 Rang prüfen“, „🔓 Verknüpfung entfernen“

### Neu
> ### Account verknüpfen
> Freiwillig und in einem Schritt: Drück unten auf **Account verknüpfen** und melde dich bei Steam an. Mehr ist nicht nötig, du bekommst dabei keine Freundschaftsanfrage.
>
> Damit können wir deine MMR einschätzen und sehen, wo du gut hinpasst.
>
> **Was gespeichert wird**
> Deine Discord-ID, deine SteamID, dein Steam-Anzeigename und deine Rang-Daten. Dein Passwort sehen wir nie. Deinen Rang fragen wir bei der Deadlock-API ab, dafür geht nur deine Steam-Kontonummer dorthin.
>
> **Wieder lösen**
> Mit **Verknüpfung entfernen** löschst du die Verknüpfung jederzeit. Du kannst dich danach neu verknüpfen.
>
> -# Optional: Wenn du auf Twitch zuschaust, verknüpf dein Twitch-Konto, dann erkennt dich der Bot in Partner-Streams.

Buttons: „Account verknüpfen“, „Verknüpfung entfernen“, „Twitch verknüpfen“ (Twitch line unchanged, button before: „🟣 Twitch verknüpfen“).

## 2. Bot panel and commands for linking

Live with the bot deploy (the Steam panel is posted by the admin command).

| Where | Alt | Neu |
|---|---|---|
| Steam panel buttons | „🔗 Steam verknüpfen“, „🔢 Freundescode eingeben“, „📊 Rang prüfen“, „🔓 Verknüpfung entfernen“ | „Account verknüpfen“, „Verknüpfung entfernen“ |
| Command description (link) | Zeigt den Steam-OpenID-Link zur Account-Verknüpfung. | Zeigt deinen Link, um deinen Account zu verknüpfen. |
| Command description (admin panel) | (Admin) Steam-Verknüpfen-Panel in diesem Channel posten. | (Admin) Panel „Account verknüpfen“ in diesem Channel posten. |
| Concierge button | Steam verknüpfen | Account verknüpfen |
| Voice router guide, rank gate hint | (Steam verknüpfen in <#1398021105339334666>) | (Account verknüpfen in <#1398021105339334666>) |

## 3. Website: page after the Discord login (dashboard)

Live with the dashboard deploy.

| Case | Alt | Neu |
|---|---|---|
| Already linked | Dein Steam-Konto ist bei uns auch schon verknüpft, dein Rang wird weiter automatisch erkannt. | Dein Steam-Konto ist bei uns auch schon verknüpft, da musst du nichts weiter tun. |
| Only in Discord profile | In deinem Discord-Profil ist auch ein Steam-Konto hinterlegt, bei uns ist es aber noch nicht verknüpft. Drück im Server auf „Steam verknüpfen“, dann erkennt der Server deinen Rang automatisch. | In deinem Discord-Profil ist auch ein Steam-Konto hinterlegt, bei uns ist es aber noch nicht verknüpft. Wenn du magst, drück im Server auf „Account verknüpfen“. Das ist freiwillig und hilft uns, deine Spielstärke einzuschätzen. |

## 4. Voice reminder DM (switched off by default, not being enabled)

| Part | Alt | Neu |
|---|---|---|
| Title | Dein Rang gehört auf den Server | Account verknüpfen |
| Text | Schön, dass du so oft in unseren Voice-Lanes bist. Ein Tipp von mir: Verknüpf einmal kurz deinen Steam-Account, dann bekommst du deinen Deadlock-Rang als Rolle, wirst in der Spielersuche richtig einsortiert und dein Live-Status in den Lanes stimmt. Dauert keine Minute, der Knopf unten bringt dich direkt hin. Und wenn du dabei Fragen hast, schreib mir einfach, ich bin per DM da. | Schön, dass du so oft in unseren Voice-Lanes bist. Wenn du magst, verknüpf deinen Account. Das ist freiwillig, läuft über die Anmeldung bei Steam und hilft uns, deine Spielstärke (MMR) einzuschätzen und zu sehen, wo du gut reinpasst. Den Knopf dafür findest du unten. Und wenn du Fragen hast, schreib mir einfach, ich bin per DM da. |

## 5. Voice router guide, player search

Publisher: voice guide publisher / `router-apply`. Removing the 🔔 sentence was the agent's own choice (the button is not visible to members).

| Where | Alt | Neu |
|---|---|---|
| Detail text, variant 1 | „Gesuch posten“ im Textchat deiner Lane (Modus, Rang, Wann), erscheint in <#1522769149208821881>; 🔔 im Info-Post dort benachrichtigt dich bei passenden Gesuchen. | „Gesuch posten“ im Textchat deiner Lane (Modus, Rang, Wann) oder schreib in <#1376335502919335936>. |
| Detail text, variant 2 | Gesuch per Klick (Modus, Rang, Wann), erscheint in <#1522769149208821881>; 🔔 benachrichtigt dich bei passenden Gesuchen. | Gesuch per Klick (Modus, Rang, Wann) oder schreib in <#1376335502919335936>. |

Two error messages were removed because nothing can trigger them any more:

- Für Ranked brauchst du einen verifizierten Rang. Verknüpf dein Steam-Konto in <#1398021105339334666>, dann geht's hier weiter.
- Für Ranked-Lanes brauchst du einen verifizierten Rang. Verknüpf dein Steam-Konto in <#1398021105339334666>.

## 6. Regelwerk, Wegweiser

Publisher: `POST /serversync/regelwerk-apply`. The same apply also publishes the privacy paragraph that `main` has changed in the meantime (commit 0836f31d, not part of this branch).

| Alt | Neu |
|---|---|
| - <#1398021105339334666>: Steam verknüpfen, Rang eintragen | - <#1398021105339334666>: Account verknüpfen (freiwillig) |
| - <#1522769149208821881>: Mitspieler finden | - <#1376335502919335936>: Mitspieler finden |

## 7. Paten-Leitfaden (bot knowledge and guide for mentors)

Live with the bot deploy.

| Alt | Neu |
|---|---|
| Rang verknüpfen: <#1398021105339334666> | Account verknüpfen: <#1398021105339334666> |
| Mitspieler suchen: <#1522769149208821881> | Mitspieler suchen: <#1376335502919335936> |

## 8. Support panel

Publisher: `POST /serversync/support-apply`. Wording unchanged. Layout only: three messages become one card, all buttons grey.

## 9. Coaching panel (static)

Live with the bot deploy (the bot updates its own panel).

### Alt (embed)
> **🎮  Deadlock Coaching**
> Du willst besser werden? Unsere Coaches helfen dir, dein Spiel gezielt zu verbessern.
>
> **⚠️ Wichtige Regeln:**
> • Die Kommunikation findet **ausschließlich** im Coaching-Chat statt.
> • Bitte sende **keine** Freundschaftsanfragen (FAs) oder DMs an die Coaches.
> • Sei bereit zu antworten, wenn sich ein Coach meldet.
>
> 👉 **Bereit loszulegen?** Stell deine Coaching-Anfrage direkt über den Button unten auf unserer Website [Gedankenstrich] dort füllst du in einer Minute alles aus, der Rest läuft von selbst.
>
> **📋 Ablauf**
> 1. Formular ausfüllen
> 2. Du bekommst die Coaching-Rolle
> 3. Ein Coach meldet sich bei dir
>
> **❓ Fragen nach dem Coaching?**
> Hau sie einfach in <#1426220702054355077> raus statt per DM an deinen Coach. Dann sehen alle die Antwort und andere mit dem gleichen Thema lesen direkt mit.

### Neu (one card)
> ### Deadlock Coaching
> Du willst besser werden? Unsere Coaches helfen dir, dein Spiel gezielt zu verbessern.
>
> **Ablauf**
> 1. Formular ausfüllen
> 2. Du bekommst die Coaching-Rolle
> 3. Ein Coach meldet sich bei dir
>
> **Wichtige Regeln**
> • Die Kommunikation findet **ausschließlich** im Coaching-Chat statt.
> • Bitte sende **keine** Freundschaftsanfragen oder DMs an die Coaches.
> • Sei bereit zu antworten, wenn sich ein Coach meldet.
>
> **Fragen nach dem Coaching?**
> Stell sie in <#1426220702054355077> statt per DM an deinen Coach. Dann sehen alle die Antwort und andere mit dem gleichen Thema lesen direkt mit.
>
> **Bereit loszulegen?** Stell deine Coaching-Anfrage direkt über den Button unten auf unserer Website. Dort füllst du in einer Minute alles aus, der Rest läuft von selbst.

The last paragraph is also the private reply to the old coaching button (same change).

## 10. Coaching threads (PR #500, already on main, nothing to approve here)

Reported live with release 49c05d59. Thread messages are now cards with the coaching banner and the headline „## Euer Coaching“; the server logo on the request card is gone.

| Where | Alt | Neu |
|---|---|---|
| Thread opening | <Coach> <Spieler> Hier läuft euer Coaching. Sprecht euch ab und findet einen Termin. | ## Euer Coaching / <Spieler> mit Coach <Coach> / Sprecht euch hier ab und findet einen Termin. |

The second paragraph („Sobald ihr gemeinsam im Coaching-Voice wart, ...“) is unchanged; the opening card also shows Rang, Hero, Games / Stunden and Probleme from the request. Reminder, cancel and expiry notices keep their wording.

## 11. Server FAQ panel (removed)

Publisher `faq-apply` is gone. The posted message `1523251449411403786` has to be deleted by hand after the deploy. The bot's „Frage stellen“ panel stays.

### Alt
> **❓ Server-FAQ · Deutsche Deadlock Community**
> Wähl unten deine Frage aus. Die Antwort siehst nur du.
> Nichts Passendes dabei? Server-, Bot- und Concierge-Fragen stellst du in <#1491953161747955853>. Für Support oder Moderation öffnest du ein Ticket in <#1459628609705738539>.
>
> Auswahlfeld: Wähl deine Frage …

Removed answers:

> **🔑 Wie bekomme ich einen Deadlock-Invite?**
> Der Weg ist kurz: Verknüpf deinen Steam-Account in <#1398021105339334666> (der Guide dort führt dich durch) und nimm danach die Freundschaftsanfrage unseres Steam-Bots an. Dein Invite kommt dann automatisch. Alternativ frag einfach in <#1464736918951432222> nach einem Invite. Pack am besten direkt deinen Steam-Freundescode dazu, dann kann dich der Bot oder jemand aus der Community einladen.

> **🤝 Muss ich dem Bot eine Steam-Freundschaftsanfrage schicken?**
> Normalerweise nicht. Nach dem Verknüpfen schickt unser Bot **dir** eine Anfrage, du musst sie auf Steam nur annehmen. Kam nichts an? Dann geh den Weg selbst: Steam → Freunde → „Freund hinzufügen" → Freundescode **820142646** eingeben. Damit findest du unseren Bot eindeutig, unabhängig vom Anzeigenamen. Sobald die Freundschaft steht, läuft dein Invite automatisch weiter.

> **⏳ Wie lange dauert mein Invite?**
> Sobald deine Steam-Freundschaft mit dem Bot bestätigt ist, dauert es in der Regel nur ein paar Stunden, oft schneller. Unsicher, ob alles durch ist? Über das Panel in <#1398021105339334666> kannst du deine Verknüpfung jederzeit neu prüfen lassen. Wenn es deutlich länger hängt, schau in „Mein Invite hängt: was tun?".

> **🛠️ Mein Invite hängt: was tun?**
> Fast immer liegt es an einem von drei Punkten: Steam ist noch nicht verknüpft (<#1398021105339334666>), die Freundschaftsanfrage des Bots wurde auf Steam noch nicht angenommen, oder dein Steam-Account ist „limited" (siehe die Frage dazu). Geh die drei kurz durch. Wenn es dann immer noch klemmt, frag in <#1464736918951432222> nach. Bei einem konkreten technischen Problem öffnest du ein Ticket in <#1459628609705738539>.

> **💌 Kann mich ein Mensch direkt einladen?**
> Ja, Mitglieder mit verknüpftem Steam-Account können Freunde persönlich einladen. Frag am besten direkt die Person, die dich hergeholt hat, oder schreib in <#1464736918951432222>. Ist dein Steam-Account nicht verknüpft, häng deinen Steam-Freundescode an. Kennt der Bot deinen Code, fragt er nach einer halben Stunde nach, ob du schon eine Einladung hast. Hat dich unser Steam-Bot bis dahin schon eingeladen, spart er sich die Frage, und läuft gerade noch eine Einladung, wartet er sie ab. Antwortest du mit „nein“, lädt er dich direkt ein, wenn ihr schon Steam-Freunde seid. Sonst schickt er dir erst eine Freundschaftsanfrage, und sobald du sie annimmst, kommt die Einladung.

> **🚧 Steam sagt „limited account": warum kein Invite?**
> Das ist eine Beschränkung von Valve, kein Fehler bei uns: „Limited" sind Steam-Accounts, die noch nie mindestens 5 $ im Steam-Store ausgegeben haben. Solche Accounts können über unseren Weg keine Playtest-Einladung erhalten. Sobald du einmalig für 5 $ irgendwas auf Steam gekauft hast, fällt die Sperre weg. Wenn du unsicher bist, mach ein Ticket in <#1459628609705738539> auf. Das Team geht die Optionen mit dir durch.

> **🔗 Wie verknüpfe ich meinen Steam-Account?**
> Geh in <#1398021105339334666>. Der Guide dort führt dich Schritt für Schritt durch: Button klicken, auf der offiziellen Steam-Seite einloggen, Freundschaftsanfrage des Bots annehmen, fertig. Über dasselbe Panel kannst du den Stand jederzeit neu prüfen lassen.

> **🛡️ Was passiert bei der Verifizierung mit meinen Daten?**
> Was du davon hast: deine echte Rang-Rolle (hält sich ab dann von selbst aktuell), Zugang zu den Ranked-Funktionen (Ranked-Lanes öffnen und Ranked-Gesuchen beitreten) und du kannst Freunde per Invite reinholen. Zur Technik: Die Verknüpfung läuft über den offiziellen Steam-Login (OpenID). Wir sehen nie dein Passwort und haben keinerlei Zugriff auf deinen Account, wir bekommen nur deine Steam-ID. Deine Daten kannst du jederzeit exportieren oder löschen lassen.

> **🏆 Wie bekomme oder ändere ich meine Rang-Rolle?**
> Zwei Stufen: Beim Onboarding gibst du deinen Rang selbst an und bekommst die passende Rolle. Das kannst du jederzeit im „Kanäle & Rollen"-Tab ändern. Verknüpfst du zusätzlich deinen Steam-Account in <#1398021105339334666>, bekommst du deine echte Rang-Rolle aus dem Spiel, die sich ab dann automatisch aktuell hält. Da musst du nie wieder etwas anfassen.

> **🌱 Ich bin ganz neu. Hilft mir jemand?**
> Ja, genau dafür sind wir da: In der Neue-Spieler-Lane erwartet niemand, dass du schon irgendwas kannst. Spring einfach rein. Dazu gibt's unser komplett kostenloses Coaching (siehe die Frage dazu), und in <#1426220702054355077> ist keine Frage zu einfach. Sag dazu, dass du neu bist, dann holen dich alle da ab, wo du stehst.

> **🎓 Wie funktioniert das kostenlose Coaching?**
> Komplett kostenlos: Erfahrene Spieler aus der Community nehmen sich Zeit für dich, von den Grundlagen bis zum Rang-Aufstieg. Anmelden kannst du dich über den Coaching-Bereich auf unserer Website (https://deutsche-deadlock-community.de/coaching); deine Anfrage landet direkt beim Coach-Team hier im Discord und ein Coach übernimmt sie.

> **🎯 Wo finde ich Mitspieler?**
> Zwei Wege: Poste ein Gesuch in <#1522769149208821881>. Modus, Rang-Bereich und Spielzeit wählst du einfach per Klick, und mit 🔔 kannst du dich benachrichtigen lassen, sobald ein passendes Gesuch reinkommt. Oder spring direkt in eine Voice-Lane: Über das Panel in <#1513468476365209670> öffnest du eine Lane für Normale Lane, Ranked oder Street Brawl (für Ranked brauchst du die Steam-Verknüpfung). Reinsetzen ist ausdrücklich erlaubt, du musst niemanden um Erlaubnis fragen.

> **🎙️ Wie funktionieren die Voice-Lanes?**
> Du darfst in jede rein. Unsere Lanes haben keine Türsteher. Wer eine Lane öffnet, wählt den Modus; bei Ranked ist der Rang-Bereich eine Ansage, kein Schloss. Die Regel dahinter ist einfach: Der Lane-Ersteller entscheidet, wer bleibt. Bei Streit entscheiden die Mods. Die Chill-Lanes sind unser rang-egales Wohnzimmer, die Neue-Spieler-Lane ist für alle, die gerade erst anfangen. Nur zuhören ist übrigens auch völlig okay.

> **🔔 Pings & Benachrichtigungen einstellen**
> Oben links über dem Kanalbaum findest du „Kanäle & Rollen". Dort schaltest du Benachrichtigungs-Rollen selbst an oder aus und kannst auch deine Onboarding-Angaben jederzeit ändern (das sind reine Angaben über dich, keine Berechtigungen). Für einzelne Kanäle gilt der Discord-Standard: Rechtsklick auf den Kanal → Benachrichtigungen anpassen.

> **🧭 Wo fange ich an, und wo kann ich fragen?**
> Folg einfach dem Server-Guide oben im Kanalbaum, Schritt für Schritt und ohne Zeitdruck. Server-, Bot- und Concierge-Fragen stellst du in <#1491953161747955853>. Für offene Community-Fragen passt <#1426220702054355077>, für einen Deadlock-Invite <#1464736918951432222>.

### Neu
No panel.

## 12. Docs the bot answers from

Also changed under `docs/`: haeufige-probleme, onboarding-und-invites, rules-und-channels, scrims, steam-integration, tempvoice-guide, voice-features. They follow the changes above (linking is voluntary, no rank role, no friend request). Read with `git diff origin/main...HEAD -- docs/`.
