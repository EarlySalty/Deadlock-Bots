# Rückwege (nicht von sqlx verwaltet)

Dateien hier liegen bewusst **nicht** unter `migrations/`: sqlx würde sie sonst
als Migration anwenden. Sie werden von Hand gefahren und von
`tests/fresh_migrations_schema.rs` mitgefahren — ein Rückweg, der nie läuft, ist
nicht getestet, sondern geraten.

## 2026081301 — Linked-Role-Provider-Dimension

**Zustand:** am 2026-08-13 auf der zentralen Produktions-DB angewendet
(`_sqlx_migrations` trägt Version `2026081301`, `success=true`, und sie ist dort
die höchste Version). Die Prüfsumme dort beginnt mit `c1176f3d59aac719` —
identisch mit `sha384sum` über die Datei in diesem Baum. Nachprüfbar mit:

```bash
sha384sum migrations/2026081301_discord_role_connection_provider.sql
psql "$DEADLOCK_CENTRAL_DSN" -Atq \
  -c "SELECT encode(checksum,'hex') FROM _sqlx_migrations WHERE version=2026081301"
```

**Die Migrationsdatei ist damit eingefroren.** Jede Änderung an
`migrations/2026081301_discord_role_connection_provider.sql` — auch ein
Kommentar — ändert die Prüfsumme, und der nächste `dl-central-migrate` bricht
mit `VersionMismatch` ab. Er läuft bei jedem Deploy dieses Repos. Korrekturen
gehören in eine neue Migration, nicht in diese Datei.

### Reihenfolge beim Ausrollen (nicht vertauschbar)

1. Caddy-Block `@linked_roles` installieren und reloaden
   (`Caddy/hosts/v50671/Caddyfile`). Fehlt er, läuft Discords Callback in
   einen 404.
2. `dl-central-migrate` gegen die zentrale DB.
3. Erst danach das Website-Binary tauschen und den Dienst neu starten.

Beide Richtungen sind eng: das Backend prüft die `provider`-Spalte beim Start
und bricht ohne sie ab (sonst schriebe es stumm falsche Zeilen). Umgekehrt läuft
das **alte** Binary nach der Migration nicht mehr, und zwar aus zwei Gründen —
`ON CONFLICT (discord_id)` findet keinen passenden Index (SQLSTATE 42P10), und
jedes `INSERT`, das `provider` nicht nennt, scheitert nach dem `DROP DEFAULT` an
`23502`. Der Kopf der Migrationsdatei nennt nur 42P10; wer beim Vorfall dort
zuerst liest, sucht sonst den falschen Fehler. Ein Rollback per Binary-Swap
allein reicht nicht; dafür ist die SQL-Datei hier.

### Rückweg fahren — Reihenfolge umgekehrt zum Ausrollen

1. **Erst das Website-Binary zurückrollen** (alte Fassung, Dienst neu starten).
2. Dann die SQL-Datei fahren.
3. Der Caddy-Block kann stehen bleiben; er schadet nicht, und ohne ihn läuft
   der Callback in einen 404.

Andersherum ist der Zwischenzustand schlimmer als der, aus dem man rollt: das
noch laufende provider-fähige Binary schreibt Creator-Tokens gegen eine Tabelle
ohne `(discord_id, provider)`-Unique auf `tokens` → 42P10 bei jedem Write, und
die zwischenzeitlich entstandenen Creator-Sync-Zeilen sind gerade gelöscht
worden.

```bash
psql "$DEADLOCK_CENTRAL_DSN" -f 2026081301_discord_role_connection_provider_rollback.sql
```

Er ist mehrfach ausführbar, löscht alle Creator-OAuth-Tokens aus den
Live-Tabellen und sichert sie vorher nach `core.*_rollback_backup`. Die Zeile in
`_sqlx_migrations` bleibt absichtlich stehen — ohne sie wendet der nächste
Migrator-Lauf die Migration erneut an und das zurückgerollte Binary ist ohne
einen einzigen Logeintrag wieder tot. Einzelheiten und die drei Dinge, die
zurückgebaut werden, stehen im Kopf der SQL-Datei.

Die Sicherungskopien tragen `rollback_expires_at` (180 Tage) und werden vom
Retention-Job in `dl-community/src/privacy.rs` geräumt. Der Name ist nicht
`expires_at`: den gibt es in der Tokens-Tabelle schon, und er ist der OAuth-
Ablauf des Tokens.

## 20261230: Tabellen für mehrere Server

Die Migrationen `20261230130000` bis `20261230130900` und `20261230173000` bis
`20261230173600` sind additiv. Das alte
Binary läuft auf dem neuen Schema weiter, deshalb bleiben neue Tabellen und
Spalten bei einem Rückweg stehen. Ebenfalls stehen bleiben der Schutz der Zeile des
eigenen Servers (Trigger mit Funktion), die Sicht `core.foreign_ai_usage`, ihr Index
und die Prüfregeln auf `public.llm_usage`: das alte Binary benutzt nichts davon.
Zurückgenommen werden die Absender-Trigger und Prüfregeln der Patchnotes-Tabellen,
die neuen Prüfregeln der Moderationstabellen, der Zeitstempel-Trigger für `enabled_at` und die Freigabe von `NULL` in
`moderation.scam_image_hashes.case_id`, solange keine Zeile ohne Fall existiert.
Ebenso fallen die Opt-out-Trigger der drei Personentabellen je Server weg, und
`core.dm_optout_active_source` bekommt ihren früheren Rumpf zurück. Einträge in
`core.dm_optout` bleiben bestehen.
Die zweiten eindeutigen Indizes je Server auf `voice.lfg_posts` und
`bot.concierge_pate_requests` werden ebenfalls entfernt.

Vor einem erneuten Vorwärtsrollen muss eine neue Migration wieder anlegen, was ein
Rückweg entfernt hat: sqlx führt die alten Migrationen als angewendet und wendet sie
nicht noch einmal an.

Zurückgerollt wird der Code per Revert-Commit, nicht durch den Deploy eines alten
Standes: die neuen Migrationsdateien müssen im Baum bleiben, sonst lehnt
`dl-central-migrate` das neuere Schema ab.

Jede Datei ist mehrfach ausführbar und lässt die Zeile in `_sqlx_migrations`
stehen. Gefahren wird in umgekehrter Reihenfolge:

```bash
for datei in $(ls -r 20261230*_rollback.sql); do
  psql "$DEADLOCK_CENTRAL_DSN" -v ON_ERROR_STOP=1 -f "$datei"
done
```

Wichtig vor dem Rückweg zu `20261230130200`: danach verhindert nichts mehr, dass
ein Server mit Patchnotes-Bot auf den Master-Bot als Absender umgestellt wird.

## 20261231: Serverspalte in coaching, scrim und turnier

Die Migrationen `20261231090000` bis `20261231090800` sind additiv. Der Rückweg
entfernt die Trigger `guild_parent_*`, die Funktion
`core.refuse_foreign_guild_parent()` und die zweiten eindeutigen Indizes je Server.
Die Spalten `guild_id` und ihre Einträge in `core.guild_table_registry` bleiben
stehen: das alte Binary benutzt sie nicht, und jede neue Zeile bekommt über den
Standardwert weiter den eigenen Server.

Gefahren wird in umgekehrter Reihenfolge, vor den Dateien zu 20261230:

```bash
for datei in $(ls -r 20261231*_rollback.sql); do
  psql "$DEADLOCK_CENTRAL_DSN" -v ON_ERROR_STOP=1 -f "$datei"
done
```

Auch hier gilt: Vor einem erneuten Vorwärtsrollen muss eine neue Migration die
Trigger, die Funktion und die Indizes wieder anlegen.

## 20261231120000: Kanal für Coaching-Threads

`guild_config.coaching.thread_channel_id` ist eine neue leere Spalte. Der Rückweg
lässt sie stehen, das alte Binary nennt sie nicht.

## 20261231120100 bis 20261231120600: Serverspalte im Clip-Studio

Der Rückweg entfernt die beiden Trigger `guild_parent_*` auf
`clip_studio.publication_items`, die neun zusammengesetzten Fremdschlüssel
`*_guild_*_fkey` und die sieben zweiten eindeutigen Indizes `*_guild_*_uidx`. Die
alten Schlüssel und Indizes sind nie weg gewesen. Stehen bleiben die Spalten, die
leeren Tabellen `twitch_state` und `person_requests` und ihre Registereinträge:
das alte Binary nennt sie nicht, und jede neue Zeile bekommt über den Standardwert
weiter den eigenen Server.

Vor einem erneuten Vorwärtsrollen muss eine neue Migration Indizes, Schlüssel und
Trigger wieder anlegen.

## 20261231120700: leere Zeitangabe bei Tags

Die alten Tabellen `core.user_tags` und `core.user_mod_tags` erlauben ein leeres
`set_at`, die neuen Tabellen je Server jetzt auch. Der Rückweg verlangt den Wert je
Tabelle nur dann wieder, wenn dort keine Zeile ohne Zeit steht. Sonst meldet er das
und lässt die Spalte, wie sie ist.
