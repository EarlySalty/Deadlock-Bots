# Auftrag: Coach-Onboarding im Future-only-Modus reparieren

## Ziel
Bei einer echten neuen Vergabe der Discord-Coach-Rolle soll der Bot die bestehende Einrichtungs-DM senden (Coach-Bereich, Profil, Hilfe). Das gilt auch für einen zurückkehrenden Coach, der bisher keine Einrichtungs-DM erhalten hat. Keine Massen-DMs an bereits vorhandene Coaches, keine Rückmigration alter Anfragen.

## Nachgewiesene Ursache / Review-Lücke
- Produktiver Bot am 22.12.: `394c1a3fe99d800229c4c97d8d04f35ca5c5580c`. Der Rollen-Sync lief am 21.12. um 19:02 erfolgreich.
- PR #484, Commit `3ac3f192e25a9897b0291a23e1cc56d26016a80c` vom 03.12., hat in `rust/crates/dl-community/src/coaching_requests/coach_followups.rs` (50–73, 205–220) sowohl `run_followups` als auch `onboard_new_coach` für future_only pauschal deaktiviert. Ohne `coach_onboarding_seed` blockiert außerdem das alte Arming.
- Live-DB (read-only): `coaching.launch_steps` enthält genau `launch` + `future_only`, beide 03.12. 17:57:56 CET; `coaching.coach_onboarding` hat 0 Zeilen. Kein Hinweis auf einen fehlgeschlagenen DM-Sendeversuch: der Versandpfad wird nicht erreicht.
- Der damalige Auftrag `.tasks/2026-12-03-coaching-future-only/TASK.md` schloss separate Welcome-/Reminder-DMs für den initialen Rollout ausdrücklich aus. Der Test `future_only_activation_blocks_legacy_launch_and_survey` erwartet sogar ein stummes `onboard_new_coach`. Die positive Onboarding-Abdeckung nutzt den alten Launch/Seed-Modus. Der Gate konnte damit die nun gewünschte Semantik nicht absichern; kein bloßes Discord-Problem.

## Umsetzung / Grenzen
1. Von aktuellem origin/main in eigenem Worktree arbeiten; AGENTS.md und CODE-REVIEW.md beachten. Trace den echten RoleEvent-Gained-Einstieg bis `on_coach_role_gained`, den Live-Port und die Versand-Gates.
2. Trenne den Schutz alter Requests/Sessions und Legacy-Launch-Effekte von echtem Coach-Rollengewinn nach gültigem Launch-Anker. Future-only bleibt aktiv. Kein globaler Bypass, kein altes Launch-Kommando, keine ungezielte Reconcile-/Roster-DM. Bei unklarer Event-Historie fail closed.
3. Verwende bestehende Welcome-Texte und persistente Idempotenz; doppelte Events, Neustart und Wiedereintritt nach bereits erfolgreicher Zustellung dürfen keine Duplikate erzeugen. Ein nicht versandter Welcome darf nicht als erfolgreich markiert werden. Respektiere bestehende Berechtigungs-/DM-Regeln und den Ausschluss des Owners. Kläre die bisher unterdrückte 7-Tage-Profil-Erinnerung getrennt; keine alten Reminder wieder aktivieren.
4. Red/Green in isolierter Test-DB mit Live-Modus (`future_only_required=true`, nur launch/future_only Marker, kein Seed). Positive Probe: echter neuer Role-Gain bzw. Wiedervergabe ohne bisherige Welcome-DM, genau eine DM. Negative Proben: historischer Rollenbestand, fehlender/inkonsistenter Anker, Duplikat, Verlust der Rolle, DM-Fehler, alte Request-/Session-Benachrichtigungen und Legacy-Launch bleiben stumm. Prüfe ob weitere Gates den gleichen Fehler erzeugen. Passe widersprüchliche Tests und die Produktdoku an.
5. Einen fokussierten PR gegen main, aussagekräftige Tests, unabhängiger Review nach CODE-REVIEW.md. Nicht am laufenden Bot hantieren, keine produktiven DB-Änderungen/DMs, kein Merge/Deploy ohne Abnahme. Für den betroffenen Rückkehrer nach Freigabe einen gezielten Nachholweg anbieten, keine pauschale Rücksendung an alle Coaches.

## Four cause layers
1. Mechanism: `onboard_new_coach` returned `Ok(())` as soon as the port required future-only or the marker was active. A real gain wrote no row and sent no DM. Reproduced with `future_only_role_gain_welcomes_exactly_once_across_duplicate_restart_and_rejoin` on the unfixed code.
2. Why possible: one global switch covered two different things, the existing coach roster (periodic tick, launch steps) and new role events. Requests and sessions are gated by their creation time; onboarding had no such age check, only on or off.
3. Why unnoticed: the early return was a silent `Ok` without a log line, and `future_only_activation_blocks_legacy_launch_and_survey` asserted that silence. Positive onboarding tests ran only in the legacy seed mode. A `Suppressed` DM also ended as `Ok` without a log line.
4. Twins, all intentionally left off in future-only mode: `run_followups` (takeaway reminder, roster reconcile, 7-day profile reminder), the takeaway switch in `rust/bin/dl-bot/src/coaching_seam.rs` (`coaching_glue`), and the CoachingSync policy in `rust/bin/dl-bot/src/main.rs`.

## Resulting contract
- Active future-only mode: a role gain at or after the launch anchor creates the onboarding row and sends the existing welcome. No seed step is needed. The time of the gain counts, not the age of an existing row, so a returning coach who was never welcomed gets the DM.
- `welcome_sent_at` is the idempotency marker, claimed before the send with `welcome_channel = 'sending'`. Only a confirmed delivery turns it into `dm`. A crash or database failure in between leaves `sending`: it is not repeated automatically, because the DM may have arrived, and the next gain logs a warning. Failed, suppressed and closed-DM deliveries reset it, the next gain tries again. There is no automatic retry without a new gain. Opt-out is terminal. Closed DMs end silent with a log warning: no coach-chat mention, the row stays undelivered and a later gain tries again. This deviates from SPEC criterion 19 and INTERVIEW item 10 (2026-11-30) in favour of the later rule F21 (outward fallback after a closed DM); decided by the agent, open for the owner to revert.
- The takeaway and 7-day reminders (legacy mode only, still off in future-only mode) are claimed as given up before the send and marked as sent only after it. An interrupted send is therefore neither counted as sent nor repeated.
- Missing marker, or a gain before the anchor: no DM, no row, a warning in the log. Inconsistent marker: error, no DM.

## Gateway finding: placeholder members
serenity 0.12.5 (`cache/event.rs`, `PresenceUpdateEvent`) inserts a member with no roles and `joined_at: None` when a presence arrives for an uncached member. The next member update of a long-time coach would then look like a new coach role and now trigger a DM. `guild_member_update` therefore treats a previous member without `joined_at` like a missing one: unknown previous state, no derived role, onboarding, screening or supporter events, one info line with IDs only. The update itself fills `joined_at`, so the following update diffs roles normally. Cached onboarding flags can stay stale longer; that is existing serenity behaviour and does not affect roles. Trade-off: a real gain whose previous state is unknown is not welcomed either (fail closed). The same holds for a role granted while the bot is offline: there is no event, and the roster is deliberately not compared.

## Merge gate round 1: class sweep
Swept over `git diff origin/main...HEAD` and the files it touches, plus the coaching module for twins.

| Class | Search pattern | Members |
|---|---|---|
| Closed DM falls back to a channel ping | `send_dm_with_fallback(`, `send_coach_duty_dm(` | Welcome: fixed. Takeaway reminder, 7-day reminder: exempt, never run in future-only mode, fallback is the recorded owner decision. Takeaway link (`completion.rs`), request suggestions (`flow.rs`), assignment chain (`deadline_runner.rs`), collected DM (`launch.rs`): exempt, unchanged behaviour outside this task, owner decision INTERVIEW item 10. |
| Marked as sent before the send is confirmed | `_sent_at = $`, `done_at` inserts followed by a send | Welcome: fixed in `1e85bcf51`. Takeaway reminder, 7-day reminder: fixed here. Survey, takeaway link, player DM, dashboard: mark after the send, no member. Outside the branch files, follow-up: `deadline_runner.rs` `send_reminder_14_once` (`reminder_14_sent_at`), `launch.rs` `send_collected_dm` (`launch_steps.done_at`, manual step, blocked in future-only mode). |

Gate finding on the missing-marker warning (low): left as is. The production wiring derives the port flag from the marker itself, so the branch is a second safeguard.
