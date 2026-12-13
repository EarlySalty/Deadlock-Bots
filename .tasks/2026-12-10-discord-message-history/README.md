# Discord message history (2026-12-10)

## Goal
Keep every Discord message of guild 1289721245281292288 permanently: full-year text stats for Deadlock Wrapped from 2026 on, plus an encrypted message history for moderation.

## What changed
- `dl-activity/src/journey.rs`: message compaction (`compact_messages_tx`) removed. `activity.message_metadata_events` is never deleted by retention anymore. Voice, interaction, presence and journey compaction are unchanged.
- Migration `20261211100000_message_archive.sql`:
  - `activity.message_archive`: one header per message, with `deleted_at` and `source` live/backfill/edit.
  - `activity.message_archive_versions`: one encrypted row per original, edit or snapshot, with `key_id`, a 24-byte nonce and the ciphertext.
  - `activity.message_archive_backfill`: per-channel progress.
  - Registry rows in `core.privacy_field_registry`.
- `dl-activity/src/message_archive/`:
  - `cipher.rs`: XChaCha20-Poly1305 with a fresh random nonce per row. The AAD binds guild, message and version. Keyring from `MESSAGE_ARCHIVE_KEY_V1..V32`; the highest version encrypts and older ones still decrypt.
  - `store.rs`: live store, versioned edits, delete markers, backfill pages and progress.
  - `live.rs`: one task reading message, edit and delete events for the main guild only.
  - `backfill.rs`:
    - Discovers text, voice, news and stage channels, active threads, archived public threads, and archived private threads (403 is ignored).
    - Pages backwards with `before` in steps of 100, then catches up forwards with `after` for finished channels.
    - Resumable and idempotent: `ON CONFLICT DO NOTHING` on metadata and on the archive.
- `dl-discord`: new `MessageRevisionEvent` and `MessageDeleteEvent`, published from `message_update`, `message_delete` and `message_delete_bulk`.
- `dl-community/src/privacy.rs`: `activity.message_archive` is in `USER_TABLES`; versions are removed by cascade.
- `dl-bot/src/main.rs`: `spawn_message_archive` reads the key from the Infisical snapshot and starts live capture and backfill.
- Secret: `MESSAGE_ARCHIVE_KEY_V1`, 32 random bytes as hex, in Infisical prod `/`.

## Choices made by the worker
- Only human messages are archived (`is_user_message`: no bots, no webhooks, no system messages). This matches the metadata path.
- The backfill writes `message_metadata_events` rows but no journey `first_message` events, and it never touches `activity.message_activity`. The live counter stays as it is.
- Members who opted out are skipped live and in the backfill. The opt-out is checked under the same advisory lock as the metadata path.
- No reading UI, command or endpoint. Decryption exists only as the library function `store::load_version`.

## Checks
- `cargo-slot clippy` reports no new warnings in the touched crates.
- Database tests through `test-db-run` on ionos:
  - `message_archive` tests (3 DB tests, 5 cipher tests).
  - The journey retention lock test.
  - `privacy::tests::delete_loescht_alle_seiten_und_setzt_grabstein`.
  - The `dl-discord` gateway tests.
- Existing failures that are also present on `origin/main` (HEAD equals `origin/main`, files untouched):
  - `dl-activity analyzer::tests::opt_out_leave_updates_only_qualified_membership_state` fails with RowNotFound.
  - `dl-central-db migration_grants_guarded` fails on `20261209120000_clip_studio_rebuild.sql: expected 0, found 2`.

## Live baseline before deploy (2026-12-10)
`message_metadata_events` for the guild had 34365 rows, first 2026-07-02, with these monthly counts:

| Month | Rows |
|---|---|
| 2026-07 | 7825 |
| 2026-08 | 7740 |
| 2026-09 | 5684 |
| 2026-10 | 6287 |
| 2026-11 | 6055 |
| 2026-12 | 774 |

`message_daily_aggregates` had 0 rows, so compaction had not yet removed anything.

## Live proof
See `PROOF.md` (written after deploy).

## Gate Runde 1: BLOCK, Ursachen und Zwillingssuche

Ursachen: spec 2 (Datenschutztext, Auskunft), untested 1 (Discover ohne Wiederholung).

| Klasse | Suchmuster | Mitglieder | Stand |
|---|---|---|---|
| Sichtbarer Datenschutzhinweis entspricht den gespeicherten Daten | `git grep -iE "(keine\|nicht).{0,40}(nachrichten\|inhalt).{0,40}gespeichert"`, `nur Metadaten`, `ohne Inhalt` in assets und rust | 2 (assets/regelwerk_texts.toml, REGELWERK_SECTION_DATENSCHUTZ) | beide angepasst, Gleichheitstest grün |
| Jeder Discord-REST-Aufruf im Langläufer wiederholt begrenzt | `http\.` in message_archive/backfill.rs und live.rs | 4 (channels, active_threads, archived_threads, messages) | alle über `with_retry` (5 Versuche, 30 s); Läufe mit Übergangsfehlern werden bis zu 12 Mal mit wachsender Pause wiederholt |
| Auskunft enthält verschlüsselte persönliche Daten entschlüsselt | Tabellen mit `ciphertext` und `user_id` in USER_TABLES | 1 (activity.message_archive, Versionen per Join) | `export_user_messages` in der Auskunft, Test `auskunft_enthaelt_entschluesselte_versionen_nur_des_autors` |

## Gate Runde 2: BLOCK, Ursache und Zwillingssuche

Ursache: regression 1 (die Auskunft aus Runde 1 hängt das ganze Archiv ungebunden an eine Discord-Datei).

| Klasse | Suchmuster | Mitglieder | Stand |
|---|---|---|---|
| Jeder Datei-Anhang einer Antwort ist größenbegrenzt und meldet Fehler sichtbar | `BridgeAttachment {` und `attachments:` im Branch-Diff und in den Aufrufern von `export_user_data` | 1 (privacy_ui::export_reply, einziger Produktionsaufrufer) | Export als ZIP mit Deflate, Prüfung gegen `dl_discord::MAX_ATTACHMENT_BYTES` (eine Quelle, auch von serversync genutzt), zu groß ergibt einen Hinweistext, abgelehnter Upload ergibt den Fallback-Text; Tests `erfolgreicher_export_enthaelt_lokale_und_remote_daten`, `zu_grosser_export_meldet_sich_statt_still_zu_scheitern` |

LOW 2 (Abbruch bei dauerhaftem Fehler der archivierten Threads) bleibt bewusst: ein unvollständiges Kanalverzeichnis soll nicht still als vollständig gelten; der Lauf zählt als Übergangsfehler und wird bis zu 12 Mal wiederholt.

## Gate Runde 3: BLOCK, Ursache und Zwillingssuche

Ursache: regression 1 (der Hinweis aus Runde 2 versprach einen zweiten Lieferweg, den es nicht gibt).

| Klasse | Suchmuster | Mitglieder | Stand |
|---|---|---|---|
| Ein Nutzerhinweis verspricht nur, was der Code liefert; jede Auskunft kommt vollständig an | Texte mit `Moderator/Owner` und `auf anderem Weg` im Branch-Diff; Aufrufer von `export_user_data` | 1 Text (entfernt), 1 Aufrufer (privacy_ui::export_reply) | Export wird nach Tabellenzeilen in Teile unter `MAX_ATTACHMENT_BYTES` zerlegt (privacy_export_parts.rs); Teil 1 ist die Antwort, weitere Teile gehen als Folgenachrichten (`BridgeReply::followups`, dispatch `send_followups`); jede Nachricht hat einen Fallback-Text ohne Versprechen |
