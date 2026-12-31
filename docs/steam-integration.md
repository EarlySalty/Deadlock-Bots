# Steam-Integration

## Worum geht es?
Du kannst dein Discord-Konto mit deinem Steam-Account verknüpfen. Das ist freiwillig. Damit können wir deine MMR einschätzen und sehen, wo du gut hinpasst.

Eine Freundschaftsanfrage bekommst du beim Verknüpfen nicht, und eine Rang-Rolle vergibt die Verknüpfung auch nicht. Deinen Rang gibst du selbst an: beim Onboarding oder jederzeit unter „Kanäle & Rollen".

## Wie nutze ich das?
Öffne <#1398021105339334666> und drück auf `Account verknüpfen`, oder nutze `/account_verknüpfen`. Du meldest dich auf der offiziellen Steam-Seite an, und damit ist alles erledigt. Dein Passwort sehen wir nie. Der persönliche Link ist 15 Minuten gültig und einmal verwendbar.

Mit `Verknüpfung entfernen` löschst du die Verknüpfung jederzeit und kannst dich danach neu verknüpfen.

Nützliche Befehle: `/steam links` zeigt, was gespeichert ist, `/steam setprimary` setzt deinen Hauptaccount, `/steam whoami` löst eine Steam-ID auf, `/steam unlink` entfernt eine Verknüpfung. `/steam_rank` zeigt einen Rang nur an und ändert keine Rollen.

Hast du dich früher verknüpft und bist mit unserem Steam-Bot befreundet, bleibt alles, wie es war: Der Bot hält deine Rang-Rolle weiter aktuell, und mit `/checkrank` gleichst du sie selbst ab.

Für einen Beta-Invite: nett in <#1464736918951432222> fragen und deinen Steam-Freundescode dazu posten — ein Community-Mitglied lädt dich ein. Der Steam-Bot kann Invites zusätzlich automatisiert verschicken (Sicherheitsnetz). Details dazu stehen in „Onboarding und Invites".

## Kosten / Premium
Die Verknüpfung und der Beta-Invite sind kostenlos.

Im Beta-Invite-Flow gibt es zusätzlich eine optionale Ko-fi-Unterstützung. Das ist kein Pflichtkauf für den Invite. Wenn du unterstützen willst, bekommst du als Dankeschön 30 Tage Community-Extras; der Ko-fi-Token muss dabei als Nachricht bei Ko-fi angegeben werden (Zuordnung wartet max. 24 Stunden).

## Was passiert technisch (kurz)?
Die Verknüpfung nutzt die Steam-Anmeldung (OpenID). Gespeichert werden deine Discord-ID, deine SteamID, dein Steam-Anzeigename und deine Rang-Daten. Den Rang fragen wir bei der Deadlock-API ab, dafür geht nur deine Steam-Kontonummer dorthin.

Für Mitglieder, die schon mit dem Steam-Bot befreundet sind, gleicht ein Hintergrunddienst weiter die Freundesliste und die Rang-Rolle ab.

## Grenzen & häufige Fragen
- Für die Verknüpfung reicht die Steam-Anmeldung. Eine Steam-Freundschaft mit dem Bot brauchst du nur, wenn er dich zum Playtest einladen soll.
- **„Limited User"**: Steam blockiert Playtest-Invites, wenn auf dem Account noch keine ~5 $ ausgegeben wurden. Das ist eine Valve-Regel, keine Bot-Prüfung — sie schlägt erst beim Invite-Versuch zu. Beim automatisierten Weg wiederholt der Bot den Versuch von selbst (alle 3 Tage, bis zu 5-mal).
- Steam kann außerdem verlangen, dass die Freundschaft mit dem Einladenden mindestens 30 Tage besteht — auch das erkennt der Bot beim automatisierten Weg und versucht es später erneut.
- Wenn du mehrere Steam-Accounts verknüpft hast, zählt für viele Features dein gesetzter Primäraccount.
- Ein Invite erscheint nicht immer sofort — nach Erfolg kann es 1–2 Tage dauern, bis die Einladung bei Steam sichtbar ist.
- Vorübergehende Steam- oder Game-Coordinator-Probleme können einzelne Invite-Versuche verzögern. In solchen Fällen hilft meist ein späterer Retry.

## Für Devs
Rust live: Panel/Commands in `Deadlock-Bots/rust/crates/dl-bridges/src/steam.rs`; Link-, Rank- und Invite-Flows im Steam-Bot (`steam-flows/src/link.rs`, `rank.rs`, `friend_sync.rs`, `betainvite/`), Web-Routen in `steam-web/src/routes/link.rs`. Neue Verknüpfungen brauchen nur OpenID; die Bot-Freundschaft gibt es noch für Invites und für Mitglieder, die schon befreundet sind. Rank- und Invite-Funktionen greifen auf dieselbe Steam-Bridge zu, damit nicht mehrere Dienste direkt gegen Steam sprechen.
