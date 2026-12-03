# Nachweis Coaching-Incident 2026-12-02

**Ergänzung 2026-12-03:** Diese historischen Incident-Zählungen und die unten beschriebene ursprüngliche Allowlist gelten für den Legacy-Launch. Der neue `future_only`-Modus erlaubt keine Legacy-Launch-Schritte, keine Coach-Onboarding-/Takeaway-Erinnerungen und keine Website-Termin-DMs. Fehlender Empfängerschlüssel oder `[]` sperrt weiterhin alles; nur der ausdrücklich konfigurierte String `coaching_recipient_allowlist = "future_only"` öffnet den Transport bei gültigem DB-Startanker. DMs aus Anfragen brauchen eine ab dem Anker erstellte Anfrage, Abschluss-DMs zusätzlich eine ab dem Anker erstellte Session. Alte aktive Sessions werden nach gemeinsamem Voice ab Anker weiterhin automatisch abgeschlossen, jedoch ohne Abschluss-DMs. Alte Claim-Klicks geben bei unterdrückter DM einen klaren Abstimmungshinweis. Siehe `.tasks/2026-12-03-coaching-future-only/TASK.md` für den aktuellen Rollout-Vertrag; die historischen Zeilenreferenzen unten beziehen sich auf Incident-Commit `9a87d9cb`.

## Ursache (vier Schichten)

1. Mechanismus: `takeaway_reminders_due` wählte jede Session mit `takeaway_link_sent_at <= now() - 3 Tage` ohne geteilte Notiz, auch Alt-Sessions von vor dem Launch. Nach dem Deploy von c7877fc4 waren das in Prod 50 Sessions (`takeaway_reminder_sent_at IS NOT NULL` = 50). Ohne Gate wären heute 44 weitere fällig (Zählung unten). Der Test `takeaway_reminder_skips_sessions_from_before_the_launch` hält den Fall fest.
2. Warum möglich: periodische Schleifen hatten keine gemeinsame Launch-Grenze; die Empfänger-Allowlist war fail-open (fehlend = alle) und galt nur für DMs, nicht für Posts und nicht für den alten Website-Benachrichtigungspfad; OptedOut fiel auf den Coach-Chat-Ping zurück.
3. Warum unbemerkt: Tests legten nur Zeilen nach dem Launch an, es gab keinen Test „ohne Anker bleibt alles still“ und keine Due-Zählung gegen Prod vor dem Deploy.
4. Zwillinge: alle Schleifen mit Außenwirkung (Tabelle unten), dazu `send_dm_with_fallback`, Begrüßung, Onboarding-Erinnerung, Vorschlags-DM, Launch-DM, Takeaway-Link, `expire_roles`, der alte Website-Benachrichtigungspfad `CoachingGlue::send_dm` und alle Post-, Edit- und Thread-Methoden von `CoachingReqGlue`.

## Gates im Code

- `launch_anchor_set_sql` `coach_followups.rs:22`: es gibt eine fertige Zeile `coaching.launch_steps` mit `step = 'launch'`.
- `after_launch_sql(col)` `coach_followups.rs:32`: `col >= A`; ohne Anker ist `A` NULL, also keine Zeile.
- `new_flow_sql(col)` `coach_followups.rs:28`: `col IS NOT NULL AND Anker gesetzt`. Für Anfragen im neuen Ablauf (`deadline_start_at` wird nur von der neuen Annahme `flow.rs` und der manuellen Launch-Migration gesetzt). Eine zwischen Deploy und Launch angelegte Anfrage startet so mit dem Anker, statt für immer liegen zu bleiben (Test `ohne_launch_anker_bleiben_alle_schleifen_stumm_und_starten_erst_mit_dem_anker`, Anker nach der Anfrage gesetzt).
- Umfrage aus Voice-Abfrage `load_survey_sessions` `coaching_requests.rs:2184`: gewählt wird eine aktive Session, wenn sie ab A angelegt ist, ihre Anfrage im neuen Ablauf läuft oder (nur mit Anker) Voice schon getrackt ist (`N(s.voice_started_at)`). Die letzte Gruppe darf nur das Voice-Tracking in der DB nachführen. Außenwirkung (Abschluss, Rollen, Umfrage-DM, Karte) nur bei `completion_allowed` `:2172` = die ersten beiden Bedingungen oder `COALESCE(voice_last_seen_at, voice_started_at) >= A`, also Coach und Spieler ab dem Anker gemeinsam im Coaching-Voice gesehen; geprüft in `process_survey_session` `:2275`. Der Klick „Coaching abgeschlossen“ ist eine manuelle Aktion des Coaches und setzt `completion_allowed` fest auf true (`:3033`).
- Alte Session mit Voice nur vor dem Anker (veraltetes Tracking, z. B. vom alten Bot b511acf4): bleibt still und `active`, ohne DM, Post oder Rollenänderung. Das ist der definierte Endzustand für solche Zeilen, bis Coach und Spieler ab dem Anker gemeinsam im Voice sind; dann schließt sie normal mit Umfrage und Belohnung ab. Eine Anfrage-Migration greift für sie nicht (`launch_plan.rs:124` nimmt nur `voice_started_at IS NULL`).
- Abgeschlossene Anfragen nachziehen `reconcile_terminal_requests` `coaching_requests.rs:1963`: zusätzlich `s.completed_at >= A`, damit eine alte Anfrage, deren Session ab dem Anker per Voice oder Klick abgeschlossen wurde, einen Nachholweg hat, falls der direkte Abgleich in `complete_session` fehlschlägt. Umfrage- und Rollen-Nachholen `reconcile.rs:141` greift für denselben Fall über `s.completed_at >= A`.
- Empfänger: `RecipientPolicy` `coaching_seam.rs:25`. `dm_allowed` `:40` und `posts_allowed` `:44` sperren bei fehlender oder leerer Allowlist alles.

## Prod-Zählungen (read-only, nur count)

Befehl je Zeile: `sudo -n -u postgres psql -d deadlock -Atc "SELECT count(*) ..."`. Gemessen am 2026-12-02. Abkürzungen:

- `A` = `(SELECT la.started_at FROM coaching.launch_steps la WHERE la.step = 'launch' AND la.done_at IS NOT NULL)`
- `E` = `EXISTS (SELECT 1 FROM coaching.launch_steps la WHERE la.step = 'launch' AND la.done_at IS NOT NULL)`
- `N(col)` = `(col IS NOT NULL AND E)`
- Spalte „Anker jetzt“: gleiche Abfrage mit `A = now()` und `E = true`, also der Zustand direkt nach dem manuellen Launch-Schritt.

| Schleife | Gate (Datei:Zeile) | Basis-SQL (`WHERE`) | ohne Gate | mit Gate | Anker jetzt |
|---|---|---|---|---|---|
| Anker gesetzt | | `coaching.launch_steps WHERE step = 'launch' AND done_at IS NOT NULL` | | 0 | |
| Takeaway-Erinnerung | Schalter `coach_followups.rs:46`, `s.created_at >= A` `:78` | `coaching.sessions s`: `takeaway_link_sent_at IS NOT NULL AND takeaway_link_sent_at <= now() - interval '3 days' AND takeaway_reminder_sent_at IS NULL AND NOT EXISTS (geteilte Notiz)` | 44 | 0 | 0 |
| Onboarding-Erinnerung | `welcome_sent_at >= A` `coach_followups.rs:361`, `welcome_channel IS DISTINCT FROM 'opted_out'` `:352` | `coaching.coach_onboarding`: `welcome_sent_at IS NOT NULL AND welcome_sent_at <= now() - interval '7 days' AND reminder_sent_at IS NULL AND reminder_given_up_at IS NULL` | 0 | 0 | 0 |
| Fristen (Zuweisung, Erinnerung 14, Übergabe 21, stilles Schließen) | `N(r.deadline_start_at)` `deadline_runner.rs:165` | `coaching.requests r`: `bot_request_id IS NOT NULL AND silent_closed_at IS NULL AND status IN ('analyzed','matched')` | 15 | 0 | 0 |
| Thread für angenommene Anfrage | `N(r.deadline_start_at)` `deadline_runner.rs:632` | `requests r JOIN sessions s`: `s.status = 'active' AND (r.thread_id IS NULL OR s.discord_thread_id IS NULL OR s.discord_thread_id::text <> r.thread_id)` | 8 | 0 | 0 |
| Schließ-Aufräumen | `N(silent_closed_at) OR (N(deadline_start_at) AND status IN ('completed','cancelled'))` `deadline_runner.rs:680-681` | `coaching.requests`: `close_cleanup_done_at IS NULL AND bot_request_id IS NOT NULL AND (silent_closed_at IS NOT NULL OR status IN ('completed','cancelled'))` | 107 | 0 | 0 |
| Coaching-Aktiv-Rolle | `N(r.deadline_start_at)` `reconcile.rs:90` | `coaching.requests r`: `NOT COALESCE(is_legacy,false) AND role_assigned_at IS NULL AND status IN ('analyzed','matched') AND discord_user_id IS NOT NULL AND bot_request_id IS NOT NULL` | 0 | 0 | 0 |
| Abschluss-Belohnung | `s.completed_at >= A` `reconcile.rs:141` | `coaching.sessions s`: `status = 'completed' AND end_reason = 'completed' AND discord_user_id IS NOT NULL AND reward_role_expires_at > now()` | 0 | 0 | 0 |
| Karten | `N(r.deadline_start_at)` `reconcile.rs:191` | `coaching.requests r`: `bot_request_id IS NOT NULL AND ((status IN ('pending','analyzed') AND claimed_at IS NULL AND card_message_id IS NULL) OR (status = 'matched' AND card_message_id IS NOT NULL))` | 7 | 0 | 0 |
| Abgeschlossene Anfragen nachziehen | `N(r.deadline_start_at) OR r.created_at >= A OR s.completed_at >= A` `coaching_requests.rs:1963` | `requests r JOIN sessions s`: `r.bot_request_id IS NOT NULL AND r.status NOT IN ('completed','cancelled','invalid') AND s.status IN ('completed','cancelled')` | 0 | 0 | 0 |
| Umfrage aus Voice-Abfrage, Auswahl | `s.created_at >= A OR N(r.deadline_start_at) OR N(s.voice_started_at)` `coaching_requests.rs:2184` | `sessions s LEFT JOIN requests r`: `s.status = 'active' AND s.survey_sent_at IS NULL` | 8 | 0 | 0 |
| Umfrage aus Voice-Abfrage, Abschluss mit Außenwirkung | `completion_allowed` `coaching_requests.rs:2172`, `:2275` | wie oben | 8 | 0 | 0 |
| `expire_roles` Spielerrolle und Text „⏰ Die 48h …“ (ohne Aufrufer) | `created_at >= A` `coaching_requests.rs:1824` | `coaching.requests`: `role_removed_at IS NULL AND role_expires_at IS NOT NULL AND role_expires_at < now() AND deadline_start_at IS NULL` | 18 | 0 | 0 |
| `expire_roles` Feedback-Rolle (ohne Aufrufer) | `completed_at >= A` `coaching_requests.rs:1894` | `coaching.sessions`: `reward_role_removed_at IS NULL AND reward_role_expires_at IS NOT NULL AND reward_role_expires_at < now()` | 40 | 0 | 0 |

Die Spalte „ohne Gate“ ist die Basisbedingung ohne Effekt-Ledger-Spalten, also eine Obergrenze. Alle Zählungen mit Gate und mit „Anker jetzt“ sind 0. „Anker jetzt“ ist für Takeaway, Onboarding, Belohnung, `expire_roles` und den `created_at`-Zweig per Konstruktion 0 (keine Zeile ist jünger als `now()`); für die Anfrage-Schleifen ist es 0, weil in Prod keine Anfrage `deadline_start_at` hat. Erst die manuelle Launch-Migration setzt es für ausgewählte Anfragen.

`expire_reservations` hatte keinen Aufrufer und wurde gelöscht. `expire_roles` hat ebenfalls keinen Produktionsaufrufer, ist aber jetzt gegated.

Alter Website-Benachrichtigungspfad (`CoachingSync.process_notifications` `coaching.rs:405`, Quelle Website `/api/coaching/platform/notifications/due`), gleicher Befehl gegen `coaching.appointments` und `coaching.requests`: Termin angelegt offen 0, Erinnerung fällig 0, Termin abgesagt offen 0, `request_created` offen 0. `CoachingGlue::send_dm` `modglue.rs:2831` gibt bei gesperrtem Empfänger `Ok(false)` zurück: die Benachrichtigung wird quittiert und verworfen, ohne Zustellung. So entsteht beim späteren Öffnen der Allowlist kein Nachholschwall alter Benachrichtigungen, gleiche Semantik wie Suppressed im neuen Fluss.

Weitere Prod-Fakten (gleicher Befehl): `coaching.requests` gesamt 145, `deadline_start_at IS NOT NULL` 0, `legacy_migrated_at IS NOT NULL` 0, `silent_closed_at IS NOT NULL` 0; `coaching.sessions` gesamt 120, aktiv 8 (alle 8 mit `voice_started_at IS NULL`), `takeaway_link_sent_at IS NOT NULL` 101, `takeaway_reminder_sent_at IS NOT NULL` 50, `created_at IS NULL` 0.

## Empfängerpolitik und Opt-out

- `RecipientPolicy::new` `coaching_seam.rs:25`: fehlend und `[]` ergeben dieselbe leere Menge. Dann ist `dm_allowed` immer false, `posts_allowed` immer `Err`, `restrict_legacy` `:75` entfernt Erwähnungen immer.
- Startlog `coaching_seam.rs:107`: „Coaching-Empfängerpolitik: blockiert, keine Coaching-DM, kein Coaching-Post und kein Ping an irgendwen; Takeaway-Erinnerung aus“ bzw. „Allowlist mit {n} IDs“.
- Aufrufer der Politik in `modglue.rs`: `dm_allowed` in `CoachingGlue::send_dm` `:2832`, `send_dm` `:4791`, `send_dm_embed` `:4869`, `send_dm_message` `:5042`; `posts_allowed` in `post_panel` `:4655`, `edit_panel` `:4665`, `edit_request_message` `:4764`, `send_channel_text` `:4779`, `post_card` `:4890`, `edit_card` `:4907`, `post_message` `:4920`, `edit_message` `:4933`, `create_thread` `:4972`; `restrict_legacy` `:4768`, `:4786`. `CoachingGlue` bekommt die Politik in `main.rs:1759`. Nicht gesperrt: Rollen, Löschen, Sperren und Archivieren von Threads (keine Nachricht).
- Deploy-Plan: `/etc/deadlock-svc` bot.toml bekommt `coaching_recipient_allowlist = [662995601738170389]`. Die Live-Datei wurde nicht angefasst.
- OptedOut ist endgültig: Coach-Chat-Ersatz nur bei `Closed` `flow.rs:513`. Aufrufer von `send_dm_with_fallback`: `coach_followups.rs:144`, `:274`, `:421`, `flow.rs:534`, `completion.rs:144`; jeder behandelt OptedOut ohne Ping. Die Begrüßung merkt sich OptedOut als `welcome_channel = 'opted_out'` `coach_followups.rs:282`, die Onboarding-Erinnerung überspringt solche Coaches `:352` (Test `welcome_on_opt_out_stays_silent_and_is_marked_permanently`).
- Nicht in MESSAGES.md, weil nie an Discord gesendet: der Sperrtext „Du bist aktuell für Coaching-Anfragen gesperrt …“ `coaching_requests.rs:1560` ist ein `Err` von `upsert_request_created_notification`, den `process_notifications` nur loggt (`coaching.rs:427`). `lock_and_archive_thread` und `unarchive_thread` `modglue.rs:5003` ändern nur den Thread-Zustand; Threads entstehen nur über das gesperrte `create_thread`. Rollen-Audit-Gründe („Coaching Session gestartet“ usw.) erscheinen nur im Server-Audit-Log.
- Aufrufer der Schleifen: `run_coaching_tick` `deadline_runner.rs:119` ruft `retry_failed_closes`, `reconcile_claimed_threads`, `reconcile_cards`, `reconcile_active_roles`, `reconcile_completion_rewards`, `load_deadline_snapshots`, `run_followups`. `load_survey_sessions` wird von `scan_survey_sessions` und `survey_sessions_for_member` aufgerufen.

## Randwerte neuer Schlüssel

| Schlüssel | Werte | Leser | Wirkung |
|---|---|---|---|
| `coaching_takeaway_reminder_enabled` (`runtime_config.rs:298`, Katalog `settings_catalog.tsv` geschützt) | fehlt / false / true / Nicht-Bool | `coaching_seam.rs:105` → `modglue.rs:4648` → `coach_followups.rs:46` | fehlt = aus, false = aus, true = an, Nicht-Bool = Konfig-Fehler beim Laden (Test `runtime_config.rs:1184`) |
| `coaching_recipient_allowlist` | fehlt / `[]` / `[ids]` / doppelte IDs | `coaching_seam.rs:25` für beide Glue-Typen | fehlt und `[]` = nichts senden, IDs = DMs und Erwähnungen nur an diese, Posts erlaubt, doppelte zählen einmal. Gesperrter Post einer Schleife mit Effektversuchen zählt als Fehlschlag (`effect_attempts.rs`, `MAX_EFFECT_ATTEMPTS` 5, Backoff ab 60 s) und wird nach 5 Versuchen aufgegeben, ohne späteres Nachholen. Gesperrter Post aus einem Klick endet als Fehlerantwort an den Klickenden. Gesperrte DM = Permanent, sofort aufgegeben. Alter Website-Pfad: quittiert ohne Zustellung |
| Launch-Anker `launch_steps.step='launch'` | fehlt / `done_at` NULL / gesetzt | `coach_followups.rs:22`, `:28`, `:32` | fehlt oder nicht fertig = keine Zeile in irgendeiner Schleife |
| `sessions.created_at` | NULL / vor A / ab A | `coach_followups.rs:78`, `coaching_requests.rs:2184` | NULL und vor A = keine Erinnerung, keine Umfrage aus diesem Zweig (Prod: 0 NULL) |
| `sessions.voice_started_at` / `voice_last_seen_at` | NULL / nur vor A / ab A gesehen | `coaching_requests.rs:2172`, `:2184`, `:2275` | NULL = nicht aus diesem Zweig gewählt; nur vor A = gewählt, nur Tracking, still; ab A gesehen = Abschluss mit Umfrage. Ohne Anker keine Zeile (Prod: 0 mit `voice_started_at`) |
| `requests.deadline_start_at` | NULL / gesetzt vor A / gesetzt ab A | `new_flow_sql` | NULL = keine Schleife; gesetzt = ab Anker in den Schleifen, auch wenn vor dem Anker gesetzt |
| `coach_onboarding.welcome_channel` | NULL / `dm` / `mention` / `opted_out` | `coach_followups.rs:352` | `opted_out` = keine Erinnerung, keine erneute Begrüßung. Spalte `TEXT` ohne CHECK (`20261130120000_coaching_rework.sql:15`), kein weiterer Leser im Bot oder im Website-Repo |

## Keine Backfill-Migration

Nicht nötig: Anker-Gates, Schalter und Allowlist sperren alle Altzeilen (Tabelle oben, alle 0), ohne Daten zu ändern. Angewandte Migrationen bleiben unverändert.

## Offene Punkte

- Alt-Sessions, deren Voice nur vor dem Launch getrackt wurde, bleiben still `active`, bis das Paar ab dem Anker gemeinsam im Voice ist (siehe „Gates im Code“). Prod: 0 solche Sessions (alle 8 aktiven haben `voice_started_at IS NULL`).
- MESSAGES.md hat das Owner-Format (drei Spalten `Nachricht | Auslöser | Empfänger`); das Gate jeder Zeile steht in „Auslöser“, die Belege mit Datei:Zeile stehen hier. Zeilen mit „Allowlist entfällt“ sind Antworten nur an den Klickenden oder Rollen und Sperren ohne Nachricht.
- Entscheidung offen: Mit der geplanten Allowlist `[662995601738170389]` werden Website-Termin-DMs (angelegt, Erinnerung, abgesagt) an alle anderen Spieler quittiert und endgültig verworfen. Alternative wäre Halten (unquittiert), mit Nachholschwall beim Öffnen der Allowlist. Prod heute: 0 offene Benachrichtigungen.

## Tests

- `test-db-run deadlock_test -- cargo-slot test -p dl-community --features testing --lib -- --include-ignored`: 710 passed, 0 failed, 0 ignored.
- `alte_session_mit_voice_vor_dem_anker_schliesst_erst_nach_gemeinsamem_voice_ab_dem_anker` legt eine Session an, deren Voice vor dem Anker lag. Ohne Anker und nach dem Anker ohne neues Voice bleibt sie still und aktiv; erst nach gemeinsamem Voice von Coach und Spieler ab dem Anker schließt sie mit Survey-DM, Anfrage `completed`, entfernter Aktiv-Rolle und vergebener Feedback-Rolle ab. Die reine Altsession `legacy-active` bleibt dabei aktiv und ohne DM. Gegenproben: ohne Abschluss-Gate (`completion_allowed`) beide Deadline-Tests rot, ohne die Voice-Auswahl nach dem Anker der neue Test rot; mit beiden grün.
- `ohne_launch_anker_bleiben_alle_schleifen_stumm_und_starten_erst_mit_dem_anker` legt zusätzlich Altzeilen an (abgelaufene Aktiv-Rolle, abgelaufene Feedback-Rolle, aktive Session mit altem Voice) und prüft, dass sie ohne und nach dem Anker unberührt bleiben. Gegenproben, je ein Gate entfernt: Aktiv-Rollen-Gate `left: (1, 0, 0)`, Feedback-Rollen-Gate `left: (0, 1, 0)`, Survey-Gate 2 DMs und 1 Rollenvergabe mehr; jede Gegenprobe rot, mit allen Gates grün.
- `SQLX_OFFLINE=true cargo-slot check -p dl-community -p dl-bot`: grün nach dem Löschen der zwei veralteten `.sqlx`-Einträge (`expire_reservations`, alte Feedback-Rollen-Abfrage).
- `cargo-slot test -p dl-core`: 79 passed, 0 failed, 2 ignored (darin `admin_settings::tests::every_config_leaf_is_explicitly_classified`).
- `cargo-slot test -p dl-bot coaching_seam`: 10 passed.
- `cargo-slot test -p dl-bot` ohne Test-DB: 354 passed, 114 failed, 9 ignored. Baseline vor dieser Runde: 353 passed, 114 failed. Alle 114 sind Umgebungsfehler (`CENTRAL_TEST_DSN muss gesetzt sein` bzw. `peer_database.rs:20`), keiner in Coaching.
- `cargo-slot clippy -p dl-community -p dl-bot -p dl-core --all-targets`: keine Warnung in geänderten Dateien.
