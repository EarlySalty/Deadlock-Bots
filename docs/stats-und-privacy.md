# Stats und Privacy

## Worum geht es?
Der Server sammelt sichtbare Aktivitäts- und Nutzungsdaten, damit du Statistiken, Leaderboards und persönliche Auswertungen bekommst. Gleichzeitig gibt es klare Opt-out- und Löschfunktionen, wenn du diese Speicherung nicht willst.

## Wie nutze ich das?
Für öffentliche Aktivitätsdaten gibt es eine Web-Ansicht unter dem Aktivitätsbereich der Website. Dort siehst du serverweite Heatmaps, Rang-Verteilungen, Lane-Tendenzen, Voice-Historien und öffentliche Leaderboards. Wenn du dich zusätzlich per Discord anmeldest, kannst du auch deine persönlichen Daten sehen, etwa deine eigene Historie oder wiederkehrende Mitspieler.

Im Discord selbst gibt es diese Stats-Kommandos:
- `!useranalysis` (auch `!ua`, `!analyze`) — persönliche Aktivitätsanalyse
- `!myactivity` — deine eigene Aktivität
- `!tleaderboard` (auch `!tlb`, `!texttop`) — Text-Leaderboard
- `!messagestats` (auch `!msgstats`) — Nachrichten-Statistiken
- `!memberevents` (auch `!mevents`) — Mitglieder-Ereignisse
- `!checkping` — Ping-Check
- Für Voice gibt es zusätzlich `!vstats` und `!vleaderboard` (siehe Voice-Doku)
- Team-Befehle mit besonderen Rechten: `!smartping` (Nachrichten-Verwaltung), `!serverstats` (Admin)

Zusätzlich kann der Server merken, wann du typischerweise aktiv bist und mit wem du oft zusammen spielst, damit Auswertungen und Empfehlungen sinnvoller werden.

Für Datenschutz und Kontrolle gibt es zwei Ebenen. `/datenschutz` zeigt dir zwei unabhängige Buttons: `Daten herunterladen` (Datenauszug als ZIP-Datei mit einer JSON-Datei, bei großem Umfang in mehreren Teilen, mit deinen archivierten Nachrichten; personenbezogene Fremd-IDs darin geschwärzt) und `Endgültig löschen` — du kannst also exportieren, löschen oder beides. Das Löschen setzt zugleich ein globales Opt-out, sodass neue Speicherung blockiert wird, bis du sie mit `/datenschutz-optin` wieder aktivierst.

Bei qualifizierten Twitch-Einladungen löscht der Antrag deine Nachrichten-, Voice- und persönlichen Zuordnungskopien. Ein getrennter Hash deiner Discord-ID mit Guildbezug und dem Merkmal einer früheren Mitgliedschaft bleibt als personenbezogenes Sperrmerkmal erhalten und erscheint im Datenauszug. Er verhindert einen zweiten Erstmitgliedschaftscredit; er enthält keine Namen, Joinzeiten, Voicekanäle oder Invitecodes. `/datenschutz-optin` erlaubt neue Aktivität wieder, hebt diesen Erstcredit-Nachweis aber nicht auf und stellt gelöschte Altwerte nicht wieder her. Für neue Twitchdaten musst du dein Konto anschließend selbst erneut verknüpfen.

Wenn du einen Twitchclip als Zuschauer oder Moderator einreichst, gehört deine Einreicher-ID ebenfalls zum Datenauszug. Beim Löschantrag wird diese ID anonymisiert; der Clip, die öffentliche Kanalzuordnung und die Contestnachweise bleiben erhalten. Alte Wiederholungen stellen die Einreicher-ID nicht wieder her. Nach Opt-in und erneuter Twitch-Verknüpfung kann eine neue Einreichung deine ID wieder speichern.

Für neue Scoutvorschläge bleibt die eigene Einwilligungsepoche mit ihrer Herkunftsgrenze als personenbezogenes Sperrmerkmal erhalten und erscheint im Datenauszug. Nach Löschung werden alte Vorschläge nicht erneut importiert. Ein rein kanalbezogener Nachweis ohne Autor, Zeitpunkt oder Ledgerverweis verhindert eine zweite Vergabe der einmaligen 150 Vorschlagspunkte, auch wenn persönliche Punkte gelöscht wurden.

Patchnotes-Freigaben und Guild-Einstellungen bleiben erhalten. Der Löschantrag entfernt daraus deine Freigabe- beziehungsweise letzte Änderungsakteur-ID.

Daneben existiert das Retention-System. Wenn du früher regelmäßig im Voice aktiv warst und dann lange wegbleibst, kann der Bot dir eine freundliche „Wir vermissen dich"-DM schicken. Wenn du diese DMs nicht willst, nutze `/retention-optout`. Mit `/retention-optin` hebst du diese Abmeldung wieder auf, bei aktivem Datenschutz-Opt-out erst nach `/datenschutz-optin`. Eine globale Sperre für Bot-DMs bleibt dabei bestehen; die Antwort des Bots nennt dir dann den nächsten Schritt. Ist das Limit von einer solchen DM pro Person schon erreicht, kommt auch nach `/retention-optin` keine weitere. In solchen DMs gibt es auch einen Feedback-Button, falls du rückmelden willst, warum du weniger aktiv bist.

## Kosten / Premium
kostenlos

## Was passiert technisch (kurz)?
Die öffentliche Stats-Seite liefert aggregierte Daten aus Voice-, Text- und Aktivitätslogs (Heatmap, Rang-Verteilung, Lane-Präferenzen, Timeline, Bestzeiten, Voice-Historie, öffentliche Leaderboards). Für persönliche Web-Daten brauchst du eine Discord-Anmeldung, damit nur du deinen eigenen Verlauf siehst. Das Privacy-System exportiert oder löscht deine Daten tabellenübergreifend — inklusive Turnierdaten — und stoppt bei Opt-out auch künftige Erfassung für betroffene Features.

Außerdem speichert der Bot deine Nachrichten auf dem Server dauerhaft: Text, Bearbeitungen und Angaben zu Anhängen. Der Inhalt liegt verschlüsselt in der Datenbank, gelöschte Nachrichten bleiben mit Löschvermerk erhalten. Ein Löschantrag über `/datenschutz` entfernt auch dein Archiv, und bei aktivem Opt-out wird nichts Neues von dir archiviert.

## Grenzen & häufige Fragen
- Öffentliche Leaderboards können Anzeigenamen zeigen. Persönliche Detaildaten sind getrennt und nur nach Login sichtbar.
- `/datenschutz` löscht nicht nur Leaderboard-Daten, sondern auch viele zusammenhängende Tracking-Einträge aus anderen Features, bis hin zu Turnier-Anmeldedaten.
- Der Export ist keine Pflicht vor dem Löschen — beide Buttons sind unabhängig.
- `/retention-optout` betrifft nur die „Wir vermissen dich"-Nachrichten, nicht automatisch jede andere Datenspeicherung. Dafür ist `/datenschutz` zuständig.
- Wenn du global opt-out bist, können einige Komfortfunktionen weniger gut funktionieren, etwa persönliche Analysen oder Aktivitätsmuster. Fragen an das Brain beantwortet der Bot dann nicht, auch nicht im FAQ-Chat. Einen Hinweis dazu bekommst du, wenn überhaupt, privat.
- Retention-DMs sind selten und an Aktivitätsregeln gebunden (früher regelmäßig aktiv, dann mindestens 2 Wochen weg; maximal eine solche DM pro Person, frühestens 30 Tage nach der letzten). Nicht jeder inaktive User bekommt automatisch eine Nachricht.
- Join-Quellen, Website-Zugänge und ähnliche Herkunftsdaten können ebenfalls analytisch erfasst werden, solange kein Opt-out gesetzt ist.

## Für Devs (knapp)
- Rust live: Public-Stats-Service `dl-stats` (Web-API inkl. `/api/public/me/*` + Discord-OAuth), Prefix-Stats in `dl-activity/src/stats_cmd.rs` + `text_stats.rs`, Privacy in `dl-community/src/privacy_ui.rs` + `privacy.rs` (Export mit Schwärzung, Erasure inkl. Turnier-Scope, Opt-out-Tombstone `core.user_privacy`), Retention in `dl-community/src/retention.rs` (Antworten von `/retention-optin`: `retention.rs:1540-1695`, Limit: `retention.rs:41`)
- Voice- und Steam-Systeme respektieren das Privacy-Opt-out beim Schreiben (`dl-voice/src/tracker.rs`, Steam-Leave-Cleanup)
- Nachrichtenarchiv: `dl-activity/src/message_archive` (Opt-out-Prüfung `store.rs:179`, `:331`, `:479`). Aktiv nur mit Schlüssel `MESSAGE_ARCHIVE_KEY_V<n>` (`rust/bin/dl-bot/src/wiring/activity.rs`, `spawn_message_archive`), Default nicht gesetzt, Live-Stand 2026-12-11 aktiv (`.tasks/2026-12-10-discord-message-history/PROOF.md:8`)
- Export als ZIP in Teilen: `dl-community/src/privacy_ui.rs:161-237`, Archiv in Export und Löschung: `privacy.rs:4460` und `:353`
- Brain-Sperre bei Opt-out: `dl-community/src/brain_privacy.rs:109-126`, Hinweis per DM `rust/bin/dl-bot/src/wiring/brain/handler.rs`, `send_privacy_notice`
