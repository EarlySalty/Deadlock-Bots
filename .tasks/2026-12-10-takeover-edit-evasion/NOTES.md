# Takeover-Welle per Edit (2026-12-10)

## Vorfall

User 650748710543687735 (gekapertes Bestandskonto) postete in 26 s "." in 7 Kanälen und
editierte jede Nachricht danach auf leeren Inhalt plus 4 Scam-Bilder. Der Bot tat nichts.
Löschen, 24-h-Timeout und DM wurden von Hand erledigt.

## Vier Ursachenschichten

1. Mechanismus (im Test nachgestellt: `incident_replay_*` in `moderation_system.rs`)
   - Die dritte "."-Nachricht löste einen BurstRate-Treffer aus. Der Detector setzte den User
     für 600 s auf stumm und leerte dabei seinen Verlauf.
   - Fireworks antwortete mit 412. `Err` wurde zu `None`, `parse_content_analysis(None)` ergab
     `Other/parse_error`, die Policy machte daraus `Ignore` (fail-open).
   - Das Gateway leitete MESSAGE_UPDATE nie weiter. Die Edits mit den Bildern erreichten die
     Moderation gar nicht.
2. Warum es möglich war
   - Ein KI-Ausfall war in der Datenstruktur von "harmlos" nicht zu unterscheiden
     (`Option` → Default-Verdict). Die Heuristik hatte ohne KI-Bestätigung kein eigenes Gewicht.
   - Die Moderation lief direkt gegen einen Provider statt über das Gateway mit
     Fallback/Retry (Commit 7c037ab7 hatte außerdem die Takeover-DM entfernt).
   - Der Detector-Zustand wurde beim ersten schwachen Treffer verworfen. Eine Eskalation zum
     stärkeren Muster war ausgeschlossen.
3. Warum es niemand bemerkte
   - Der Test `missing_content_verdict_is_logged_and_persisted_without_discord_action`
     schrieb genau das fail-open-Verhalten als gewollt fest. Er ist jetzt korrigiert zu
     `missing_content_verdict_turns_a_burst_into_a_review_proposal_without_sanction`.
   - Es gab keinen Test mit Edits. `parse_error`-Drafts landeten als "ignored" und erzeugten
     keinen Alarm.
4. Wo dasselbe Muster noch lebt (Zwillinge, außerhalb dieses Branches)
   - Handler, die Edits ignorieren: 23 weitere Abonnenten von `subscribe_messages()` (FAQ,
     invite_lounge, passive_help, concierge, lfg, lfg_freetext, Brain-Command in modglue.rs:1778,
     master.rs:512, Voice/Activity-Statistik). Das sind Antwort-, Statistik- und
     Komfortpfade, keine Sanktions-Gates; dass Edits keine zweite Antwort auslösen, ist dort
     gewollt. Das Legacy-`AiModerator`-Spawn (`dl-moderation/src/lib.rs:1043`) ignoriert Edits
     und kollabiert KI-Fehler ebenfalls zu "keine Aktion". Es ist in dl-bot aber nicht
     verdrahtet (einziger Spawn: `moderation_system::spawn` in main.rs:1896), also toter Code.
   - Wurzel der fail-open-Klasse: Die Traits `TextGenerator::generate_text` und
     `VisionGenerator::generate_multimodal` (`dl-ai/src/lib.rs:140/157`) geben `Option<String>`
     zurück und verlieren damit den Unterschied zwischen Fehler und leerer Antwort. Aufrufer mit
     Außenwirkung: dl-moderation (content_analyzer, content_verifier; jetzt über
     `is_unavailable()` abgesichert), der Legacy-`AiModerator` (tot) und turnierglue.rs
     (Turniervorschlag, kein Gate). dl-brain-feeder und dl-knowledge erzeugen Inhalte und sind
     ebenfalls keine Gates. Ein Umbau der Trait-Signatur auf `Result` steht als Backlog-Punkt
     aus.
   - Noch direkt auf Fireworks: `dl-knowledge` main.rs:745, `dl-brain-feeder` main.rs:815 und
     die zwölf Nicht-Moderations-Use-Cases der Textfabrik (siehe offene Entscheidung).

## Umsetzung

- `dl-ai/src/gateway_chat.rs`: `GatewayChatProvider` (Text) und `GatewayVisionClient` (Bilder als
  base64) gegen `POST /v1/messages` mit Slot-Header. `ModerationText` und `ModerationVerify`
  laufen über das Gateway (`LlmProviderKind::Gateway`), die Bildanalyse und -prüfung ebenfalls.
- `config/dl-ai-gateway.toml`: drei neue Slots `moderation_text`, `moderation_verify` und
  `moderation_image`. `max_request_bytes` liegt jetzt bei 32 MiB (4 Bilder à bis zu 5 MB in
  base64).
- Moderation: `ModerationVerdict::ai_unavailable()`. Ist die KI nicht erreichbar, entscheidet
  die Heuristik. Ein starker Takeover (Bilder in mindestens 3 Kanälen in 30 s) führt zu
  Timeout und Löschen der Welle, nie zu einem Bann. Burst und schwacher Takeover werden zu
  einem Review-Vorschlag. Der Grund steht im Draft als "KI nicht erreichbar, Heuristik
  entschieden".
- Detector: Der Verlauf bleibt nach einem Treffer erhalten. Upsert per message_id (Edits
  ersetzen die Nachricht). Die Unterdrückung ist gestuft (Behavior < Takeover < StrongTakeover),
  ein stärkerer Treffer kommt also trotz Sperre durch.
- Gateway: `message_update` mit `edited_timestamp`, nicht-Bot-Autor und guild_id wird über
  `apply_to_message` zur `MessageEvent` und läuft über einen eigenen Kanal
  (`subscribe_message_edits`). Die Moderation hört auf beide Kanäle (`select!`, `biased`,
  Creates zuerst). Gleiche Edit-Versionen (message_id plus Inhalt plus Dateinamen) werden nur
  einmal moderiert, damit Pin- oder Embed-Updates keinen zweiten Case erzeugen.
- Zeitbasis: Der Detector stempelt jede Nachricht mit der Empfangszeit (`event_to_recent`,
  `created_at: now`). Ein Edit ersetzt den Eintrag per message_id mit neuer Zeit. Ein
  Angreifer, der Minuten zwischen "." und Edit wartet, fällt deshalb trotzdem in das
  30-s-Fenster der Edit-Welle.
- Takeover-DM: Der Text aus 7c037ab7 ist wiederhergestellt und wird nach erfolgreichem Timeout
  über `deliver_dm(..., DmIntent::Moderation, ...)` verschickt.

## Eigene Entscheidungen (nicht vom Nutzer vorgegeben)

- Schwelle für die Heuristik-Sanktion ohne KI: Bilder in mindestens 3 Kanälen in 30 s.
- Ohne KI gibt es nur Timeout (Dauer aus `timeout_minutes`), keinen Bann. Burst und schwacher
  Takeover werden nur vorgeschlagen.
- Slot-Timings: Moderation 15 s pro Versuch, 40 s Deadline, 2 Versuche, Fallback claude_plan
  nach 20 s. Andere Slots: 20 s/40 s, bot_pate 45 s/100 s.
- Eigener Provider-Pool `anthropic_moderation` (concurrency 4, Queue-Timeout 20 s,
  Request-Timeout 60 s), getrennt vom Brain-Pool `anthropic_api`.
- Datenschutztext nennt Anthropic (Claude), Text und Bilder bei auffälligen Nachrichten. Die
  frühere Aussage "trainieren damit keine KI-Modelle" ist entfallen: über den Fallback
  `claude_plan` (Abo-CLI) ist sie nicht technisch belegbar.

## Nutzerentscheidungen (2026-12-10)

- Modell: Option A freigegeben. Moderations-Slots laufen über `claude-haiku-5-5` per
  `anthropic_api` mit Fallback `claude_plan`.
- Ohne KI-Urteil geht jeder Heuristik- oder Keyword-Treffer als Vorschlag an die Mods, wie
  zuvor (Wortlaut: "Wie vorher, ohne KI immer an die Mods und auf Heuristik basierend"). Der
  starke Takeover setzt weiterhin selbst einen Timeout. Damit ist Gate-Befund 7 per
  Nutzerentscheidung beantwortet, nicht per Unterdrückung.

## Offene Entscheidung (nicht gebaut)

Die zwölf übrigen Text-Use-Cases (bot_pate, faq, lfg_freitext, scrim_lagebild,
verbinder_match, verbinder_kritik, ai_onboarding, brain_antwort, coaching_anfrage,
streamer_matcher, turnier_vorschlag, voice_hint) laufen weiter direkt auf Fireworks. Für den
Umzug ins Gateway braucht es eine Modellwahl, die noch nicht freigegeben ist:

- Option A: Haiku 5.5 über anthropic_api. Das ist ein Anbieter- und Kostenwechsel weg von
  Fireworks.
- Option B: einen Fireworks-Provider im Gateway anlegen, mit dem bisherigen Modell. Dafür muss
  der Fireworks-Schlüssel im Infisical-Scope des Gateway-Launchers liegen (nicht geprüft). Das
  Modell wird heute dynamisch gewählt (`fireworks_model_selection`); im Gateway wäre es
  statisch.

Der Code ist dafür vorbereitet: `default_provider_for` in `dl-ai/src/chat_provider.rs` plus je
ein Slot in der Gateway-Config.
- Edits werden vollständig moderiert, auch Text-Edits. Ein Edit einer bereits geahndeten
  Nachricht kann einen zweiten Case erzeugen.

## Deploy-Reihenfolge

1. Gateway-Config installieren und `dl-ai-gateway` neu starten. Die neuen Slots müssen live
   sein, bevor der Bot sie anfragt, sonst liefert das Gateway einen Fehler für einen
   unbekannten Slot. Die Heuristik greift dann zwar, die KI-Urteile fehlen aber.
2. Danach dl-bot deployen und neu starten.
3. Live-Prüfung: Log `dl_ai_gateway/<slot>` bei einer Moderationsentscheidung. Im
   Gateway-Ledger erscheinen die Slots `moderation_text` und `moderation_image`.
4. Der Release-Weg `rust/bin/dl-bot/examples/install_discord_release.rs` installiert die
   Gateway-Config nach `~/.config/deadlock-bots/dl-ai-gateway.toml` und baut beide Binaries aus
   demselben Stand. Der neue Provider nutzt denselben `ANTHROPIC_API_KEY` wie der Brain-Pool,
   es braucht keinen neuen Schlüssel.
5. Der neue Datenschutztext wird erst sichtbar, wenn `/serversync/regelwerk-apply` läuft.

## Gate-Runde 1 (BLOCK, mechanisch)

- Klasse: Duration-Literal in einer produktiven Timeout-Zeile. Suchmuster:
  `git diff origin/main...HEAD -- '*.rs' | grep -E '^\+.*Duration::from_'`.
- Treffer im Produktivcode: 2, beide behoben (`MODERATION_VISION_TIMEOUT` in dl-bot main.rs,
  `IMAGE_DOWNLOAD_TIMEOUT` in gateway_chat.rs). Der Timeout kommt jetzt aus
  `dl_ai::request_timeout_for(use_case, lookup)`, also aus der bestehenden Use-Case-
  Konfiguration (`DL_LLM_REQUEST_TIMEOUT_SECONDS_<USE_CASE>`, sonst Default der Fabrik).
  Bilddownloads nutzen denselben Timeout.
- Übrige Treffer: 7, alle in `#[cfg(test)]` (Fake-Server-Tests), ausgenommen.

## Gate-Runde 2 (BLOCK, Kritiker)

Ursachen: spec 2 (Modellwahl, Signalumfang), untested 1 (Teilausfall).

- Klasse "Sanktion ohne KI, obwohl ein KI-Urteil vorliegt" (Befunde 2 und 4). Suchmuster:
  jede Stelle, die `is_unavailable`, `ai_unavailable` oder das Platzhalter-Urteil
  `parse_error` liest. Mitglieder:
  - `content_analyzer.rs` `is_more_severe`: behoben. Eine beantwortete Bildanalyse schlägt
    eine ausgefallene Textanalyse. Eine beantwortete Textanalyse schlägt eine ausgefallene
    Bildanalyse nur bei Schadensbefund; sonst gelten die Bilder als ungeprüft und die Heuristik
    entscheidet (starker Takeover: Timeout).
  - `content_analyzer.rs` `evaluate_behavior_trigger` (Verifier-Skip): unverändert richtig, er
    greift nur noch, wenn keine Modalität antwortete.
  - `moderation_verdict.rs` `ai_unavailable`: behoben, Verifier-Ausfall zählt nur bei einem
    Schadensbefund des Analyzers. Neu `verification_missing` für Analyzer-Urteil ohne Schaden.
  - `action_policy.rs` `decide_behavior`/`decide_behavior_without_ai`: behoben, siehe unten.
  - `moderation_system.rs` `mark_heuristic_decision`: eigener Grund
    "Prüf-KI nicht erreichbar, nur zur Sichtung" für `verification_missing`.
  - Tests: `answered_modality_wins_over_a_failed_one`,
    `failed_verifier_sanctions_only_when_the_analyzer_saw_high_damage`.
- Befund 7 (Vorschlagsflut bei Keyword-Treffern im Ausfall): per Nutzerentscheidung beantwortet,
  jeder Treffer bleibt ein Vorschlag. Test `outage_proposes_every_signal_including_a_keyword_hit`.
  Der Verifier loggt einen Ausfall als ERROR (`content_verifier.rs`).
- Startinventar-Test (`aiglue.rs`): erwartet für die zwei Gateway-Use-Cases keine
  Schlüsselwarnung mehr.

### Nach der Nutzerentscheidung behoben

- Befunde 1, 5, 9 (Modell/Anbieter/Kosten): Option A freigegeben.
- Befund 3 (geteilter Pool): eigener Provider `anthropic_moderation`, Test
  `shipped_moderation_slots_do_not_queue_behind_brain_on_the_api`.
- Befunde 6, 10: Settings `runtime.ai.moderation_*_model` und `llm.use_cases.moderation_*`
  im Katalog als "Festgelegt im KI-Gateway, Slot ..." beschrieben; Log-Label des Text-Analyzers
  ist `dl_ai_gateway/moderation_text` (`dl_ai::gateway_model_label`).
- Befund 8: Datenschutztext in `assets/regelwerk_texts.toml` angepasst.
  Zwilling: der Button "Datenschutz" antwortet mit der Compile-Konstante
  `REGELWERK_SECTION_DATENSCHUTZ` (`dl-bot/src/serversync/regelwerk_publish.rs`), nicht mit der
  TOML. Beide Texte sind gleich angepasst; der Fireworks-AVV-Link bleibt, weil weitere
  KI-Funktionen des Bots weiter über Fireworks laufen. Ein AVV-Dokument für Anthropic liegt
  nicht vor (offener Punkt für den Betreiber).

## Modellwahl Moderation (entschieden: Option A)

Fakt: der 412 vom 2026-12-10 war kontoweit ("Anbieter-Konto gesperrt oder Limit erreicht",
Journal `deadlock-bot-rust` 01:47:47). Fireworks liefert damit auch hinter dem Gateway keine
KI, bis die Abrechnung geklärt ist.

- Option A: Haiku 5.5 über anthropic_api (so gebaut). Braucht Freigabe für Anbieter und
  Kosten. Folgearbeit: eigener Provider-Eintrag mit eigener Concurrency statt des Brain-Pools,
  Datenschutztext in `assets/regelwerk_texts.toml` anpassen, Settings `MOD_*_MODEL` und
  Log-Label auf den Slot umstellen.
- Option B: Fireworks-Provider im Gateway mit deepseek-v4p1-flash (freigegebenes Modell). Braucht
  Bildweiterleitung im Gateway-Fireworks-Backend (`tool_chat/chat_backend.rs` lehnt Bilder ab)
  und das Fireworks-Konto muss wieder laufen. Bis dahin entscheidet nur die Heuristik.
- Option C: Moderation bleibt direkt auf Fireworks (Gateway-Teil zurückbauen), nur Heuristik,
  Edit-Pfad und DM gehen live. KI bleibt bis zur Kontoklärung aus.
