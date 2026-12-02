# Nachweis Coaching-Incident 2026-12-02

## Ursache (vier Schichten)

1. Mechanismus: `takeaway_reminders_due` wählte jede Session mit `takeaway_link_sent_at <= now() - 3 Tage` ohne geteilte Notiz, auch Alt-Sessions von vor dem Launch. Nach dem Deploy von c7877fc4 waren das in Prod 50 Sessions (`takeaway_reminder_sent_at IS NOT NULL` = 50). Nachgestellt in Prod per Zählung: ohne Gate wären heute 44 weitere Sessions fällig (Tabelle unten). Der Test `takeaway_reminder_skips_sessions_from_before_the_launch` hält den Fall fest.
2. Warum möglich: periodische Schleifen hatten keine gemeinsame Launch-Grenze; die Empfänger-Allowlist war fail-open (fehlend = alle); OptedOut fiel auf den Coach-Chat-Ping zurück.
3. Warum unbemerkt: Tests legten nur Sessions nach dem Launch an, es gab keinen Test „Altbestand bleibt still“ und keine Due-Zählung gegen Prod vor dem Deploy.
4. Wo sonst: alle Schleifen mit Außenwirkung (Tabelle unten), dazu `send_dm_with_fallback`, Begrüßung, Onboarding-Erinnerung, Vorschlags-DM, Launch-DM, Takeaway-Link.

## Prod-Zählungen (read-only, nur count)

Befehl je Zeile: `sudo -n -u postgres psql -d deadlock -Atc "<SQL>"`, Skript mit allen SQL-Texten: `/tmp/claude-1000/-home-nathanael-repos-Deadlock-Bots/48239bb2-9aac-470c-835c-49396929244f/scratchpad/inc/counts.sh`. Anker `A` = `(SELECT la.started_at FROM coaching.launch_steps la WHERE la.step = 'launch' AND la.done_at IS NOT NULL)`. Gemessen am 2026-12-02.

| Schleife | Gate (Datei:Zeile) | ohne Gate | mit Gate |
|---|---|---|---|
| Anker gesetzt | `coaching.launch_steps step='launch'` | | 0 |
| Takeaway-Erinnerung | Schalter `coach_followups.rs:42`, `s.created_at >= A` `coach_followups.rs:74` | 44 | 0 |
| Onboarding-Erinnerung | `welcome_sent_at >= A` `coach_followups.rs:353` | 0 | 0 |
| Fristen (Zuweisung, Erinnerung 14, Übergabe 21, stilles Schließen) | `r.deadline_start_at >= A` `deadline_runner.rs:165` | 15 | 0 |
| Thread für angenommene Anfrage | `r.deadline_start_at >= A` `deadline_runner.rs:632` | 8 | 0 |
| Schließ-Aufräumen | `silent_closed_at >= A` bzw. `deadline_start_at >= A` `deadline_runner.rs:680-681` | 107 | 0 |
| Coaching-Aktiv-Rolle | `r.deadline_start_at >= A` `reconcile.rs:90` | 0 | 0 |
| Abschluss-Belohnung und Umfrage | `s.completed_at >= A` `reconcile.rs:141` | 0 | 0 |
| Karten | `r.deadline_start_at >= A` `reconcile.rs:191` | 7 | 0 |
| Abgeschlossene Anfragen nachziehen | `r.created_at >= A OR r.deadline_start_at >= A` `coaching_requests.rs:2002-2003` | 107 | 0 |
| Umfrage aus Voice-Abfrage | Anker existiert und `voice_started_at IS NULL OR >= A` `coaching_requests.rs:2208-2209` | 8 | 0 |

Die Zählungen „ohne Gate“ sind die Basisbedingung ohne Effekt-Ledger-Spalten, also eine Obergrenze. Alle Zählungen mit Gate sind 0. Ohne Anker liefert `after_launch_sql` (`coach_followups.rs:28`) einen Vergleich mit NULL, also keine Zeile.

Weitere Prod-Fakten (gleicher Befehl): `coaching.requests` gesamt 145, `deadline_start_at IS NOT NULL` 0, `legacy_migrated_at IS NOT NULL` 0, `silent_closed_at IS NOT NULL` 0; `coaching.sessions` gesamt 120, aktiv 8, `takeaway_link_sent_at IS NOT NULL` 101, `takeaway_reminder_sent_at IS NOT NULL` 50, `created_at IS NULL` 0.

## Empfängerpolitik und Opt-out

- `RecipientPolicy::new` `coaching_seam.rs:24`: fehlend und `[]` ergeben dieselbe leere Menge, `dm_allowed` `coaching_seam.rs:38` ist dann immer false, `restrict_legacy` `coaching_seam.rs:65` entfernt Erwähnungen immer.
- Startlog `coaching_seam.rs:97`: „Coaching-Empfängerpolitik: blockiert, keine Coaching-DM und kein Ping an irgendwen; Takeaway-Erinnerung aus“ bzw. „Allowlist mit {n} IDs“.
- Deploy-Plan: `/etc/deadlock-svc` bekommt `coaching_recipient_allowlist = [662995601738170389]`. Die Live-Datei wurde nicht angefasst.
- Coach-Chat-Ersatz nur bei `Closed` `flow.rs:513`. OptedOut wird wie Suppressed behandelt: `flow.rs:467`, `deadline_runner.rs:454`, `coach_followups.rs:143`, `:277`, `:416`, `launch.rs:452`, `:462`, `completion.rs:146`. Kein Zustellmarker, kein Ping.

## Randwerte neuer Schlüssel

| Schlüssel | Werte | Leser | Wirkung |
|---|---|---|---|
| `coaching_takeaway_reminder_enabled` (`runtime_config.rs:298`) | fehlt / false / true / Nicht-Bool | `coaching_seam.rs:95` → `modglue.rs:4640` → `coach_followups.rs:42` | fehlt = aus, false = aus, true = an, Nicht-Bool = Konfig-Fehler beim Laden (Test `runtime_config.rs:1184`) |
| `coaching_recipient_allowlist` | fehlt / `[]` / `[ids]` / doppelte IDs | `coaching_seam.rs:24` | fehlt und `[]` = blockiert, IDs = nur diese, doppelte zählen einmal |
| Launch-Anker `launch_steps.step='launch'` | fehlt / `done_at` NULL / gesetzt | `coach_followups.rs:22`, `:28` | fehlt oder nicht fertig = keine Zeile in irgendeiner Schleife |
| `sessions.created_at` | NULL / vor A / ab A | `coach_followups.rs:74` | NULL und vor A = keine Erinnerung (Prod: 0 NULL) |

## Keine Backfill-Migration

Nicht nötig: Anker-Gate und Schalter schließen alle Altzeilen aus (Tabelle oben, alle 0), ohne Daten zu ändern. Angewandte Migrationen bleiben unverändert.

## Tests

- `test-db-run deadlock_test -- cargo-slot test -p dl-community --features testing --lib coaching -- --include-ignored`: 146 passed, 0 failed.
- `cargo-slot test -p dl-bot coaching_seam`: 9 passed. `cargo-slot test -p dl-core runtime_config`: 7 passed, 1 ignored.
