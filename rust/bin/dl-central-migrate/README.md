# Übernahme des alten Streamer-Abgleich-Stands

`dl-central-migrate --import-streamer-link-state <Datei> --config <Bot-TOML>`
übernimmt die alte JSON-Datei des Streamer-Abgleichs einmalig nach
`bot.streamer_link_state`. `--init-streamer-link-state` beginnt stattdessen
ausdrücklich mit einem leeren Stand. Ohne einen dieser beiden Schritte
verweigert der Bot jeden Abgleich und jede Kartenaktion.

Vorher muss der normale Migrationslauf erfolgt sein. Vorhandene Einträge werden
nicht überschrieben, ein zweiter Lauf schreibt nichts. Eine fehlende oder
falsch aufgebaute Datei bricht den Lauf ab. Ausgegeben werden nur Zahlen.

Ältere Stände führen bei manchen Entscheidungen statt einer Erwähnung `<@ID>`
nur den Benutzernamen der entscheidenden Person. Ein Name ohne ID ließe sich
auf Wunsch nicht löschen, deshalb wird er nicht übernommen und als
`namen_verworfen` gezählt. Die Entscheidung selbst bleibt erhalten.

# Begrenzte Steam-Migration

`dl-central-migrate --steam-credentials-only --config <Bot-TOML>`
ergänzt in einer bestehenden zentralen Datenbank ausschließlich die beiden
Versionen `20260930220100` und `20260930220400`. Sie legen die verschlüsselte
Steam-Zugangsablage und deren Refresh-Revision an.

Dieser operative Modus verlangt eine bereits kanonische Migrationshistorie.
Er repariert keine fremden Prüfsummen. Eine bekannte transiente Scrim-Prüfsumme
führt deshalb ausdrücklich zum Abbruch. Dieser Abbruch ist die vorgesehene
Grenze des Modus. Der allgemeine Migrator behält seinen vorhandenen
Kompatibilitätspfad; seine Ausführung wäre ein separater Auftrag mit größerem
Umfang.

Alle angewandten Versionen bleiben in der ausgewählten Liste. SQLx prüft ihre
Prüfsummen und lehnt unbekannte oder fehlerhafte Historie weiterhin ab.
`ignore_missing` bleibt `false`, `locking` bleibt `true`. Der begrenzte Modus
führt den historischen manuellen Scrim-Ledgerpatch nicht aus. Der offene
Tokenhash-Cutover und offene Browsermigrationen werden nicht aufgenommen.

Beide Modi laden die normale Bot-TOML über den vorhandenen gemeinsamen Lader.
Der zentrale Datenbankzugang kommt ausschließlich aus dem privaten FD3-Snapshot
des bestehenden Infisical-Launchers. Der begrenzte Modus verlangt einen
expliziten TOML-Pfad. Der normale Modus akzeptiert denselben `--config`-Pfad
oder die bestehende Standarddatei `config/bot.toml`.

Der operative Start erfolgt über denselben Rust-FD3-Launcher wie beim Bot.
Die bereits vorhandenen Bootstrapmetadaten liegen neben der Bot-TOML;
es gibt keine zusätzliche Zugangsdatei. Ohne gültige TOML, private FIFO oder
zentralen Snapshotwert bricht der Start vor der Datenbankverbindung ab.

## Geprüfter Live-Vertrag am 2. Oktober 2026

In `deadlock` fehlte `steam.account_credentials`. Der zentrale Pool verband
sich, der Core brach beim ersten Zugriff auf die fehlende Tabelle ab. Die
vorhandene Historie umfasste 111 erfolgreiche Einträge. Ihre Versionen lagen
alle vor den beiden erforderlichen Steam-Migrationen. Damit prüft SQLx diese
gesamte Historie vor der neuen Steam-DDL.

Die read-only Abfrage der Scrim-Version `2026071602` ergab bereits die
kanonische SHA384-Prüfsumme:

```
423022abe243dbe00f81ac78fa7b159d842b5257cd38d67abf1fc4b432c00a471645a5fcb60d9fcfd301c74d625ddd78
```

Die bekannte transiente Variante lag nicht vor. Der unabhängige DB-Prüfer
bestätigte diesen Befund sowie Schema- und Rollenrechte. Die beiden additiven
Steam-Versionen benötigen keine weiteren Migrationen oder Datenübernahme.
Der Apply und die anschließende Live-Abnahme bleiben getrennte Schritte.

# Übernahme der Personentabellen in die Servertabellen

`guild_backfill --dry-run|--apply|--check|--undo --config <Bot-TOML>` kopiert
20 alte Personentabellen in ihre Tabellen je Server. Start, Bot-TOML und
Datenbankzugang laufen wie bei `dl-central-migrate` über denselben FD3-Launcher.
Genau ein Modus muss genannt sein. Ausgegeben werden nur Zahlen und
Spaltennamen.

| Modus | Wirkung |
|---|---|
| `--dry-run` | führt alles aus, vergleicht und rollt zurück |
| `--apply` | wie der Probelauf, speichert aber bei völliger Gleichheit |
| `--check` | vergleicht nur, in einer lesenden Transaktion |
| `--undo` | entfernt genau die Zeilen und Füllwerte, die dieses Werkzeug geschrieben hat |

Der Exit-Code ist nur dann 0, wenn jedes Paar in beide Richtungen gleich ist.
Zeilen, die sich nicht unverändert übertragen lassen, werden vor dem ersten
Schreiben mit Tabelle, Spalte und Anzahl genannt, der Lauf endet dann ohne
Änderung.

Werte werden kopiert und nie neu berechnet, auch die Schreibweise von Zahlen in
JSON-Spalten bleibt. Jeder Lauf gleicht die Heimatzeilen der neuen Tabellen an
die alten an, auch durch Löschen. Müsste er dabei eine Heimatzeile ändern, die
ein anderes Programm geschrieben hat, hält er an und nennt Tabelle und Anzahl.
`--replace-home` erlaubt das Ersetzen, zusammen mit `--dry-run` oder `--apply`.
Gebraucht wird es nur, wenn die Umstellung der Schreibwege zurückgenommen wurde
und wiederholt wird. Sobald die alten Tabellen nicht mehr geschrieben werden,
darf es nicht mehr benutzt werden, weil dann die neuen Tabellen den gültigen
Stand halten.

Zeilen anderer Server ändert oder löscht das Werkzeug nur, wenn es sie selbst
geschrieben hat. Steht dort eine fremde Zeile mit gleichem Schlüssel und anderen
Werten, wird der ganze Lauf zurückgerollt.

Was das Werkzeug geschrieben hat, merkt es sich in `bot.kv_store` unter
`guild_backfill`: die Nummern der eigenen Transaktionen und je Tabelle die
Zeilennummern der Füllwerte. Personen-IDs stehen dort nicht. Diesen Eintrag
nicht von Hand ändern.

`--undo` gilt nur bis zur Umstellung der Schreibwege. Findet es Heimatzeilen
anderer Programme, ändert es nichts und endet mit einem Fehler. Dasselbe gilt,
wenn sich ein eigener Füllwert nicht mehr sicher zuordnen lässt. Nach dem
Einspielen einer Sicherung per Dump erkennt es die eigenen Zeilen nicht mehr und
hält ebenfalls an.

`gesperrte_personen` zählt alte Zeilen von Personen mit Datenschutzsperre,
`anders_gesetzt` Füllwerte anderer Programme, die von der Elternzeile abweichen.

Während `--dry-run`, `--apply` und `--undo` wartet eine Personenlöschung auf das
Ende des Laufs und entfernt danach auch die Kopien. Alle anderen Schreibzugriffe
auf die alten Tabellen laufen weiter.
