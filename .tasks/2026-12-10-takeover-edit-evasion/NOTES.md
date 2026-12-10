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
  `moderation_image`. `max_request_bytes` liegt bei 64 MiB (siehe "Bildgröße"); eine
  Vision-Anfrage trägt höchstens 2 Bilder à 10 MB base64.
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
  Creates zuerst). Gleiche Edit-Versionen (message_id plus Inhalt plus Anhang-Identität, also
  die Anhang-URL ohne signierten Query-Teil) werden nur einmal moderiert, damit Pin- oder
  Embed-Updates keinen zweiten Case erzeugen.
- Zeitbasis: Neuanlagen zählen ab Empfang. Ein Edit behält die alte Zeit, außer er bringt
  frisch hochgeladene Bilder (Upload-Zeit aus der Snowflake der Anhang-ID höchstens 60 s alt);
  dann zählt er ab Empfang. Ein Angreifer, der Minuten zwischen "." und Edit wartet, fällt
  deshalb trotzdem in das 30-s-Fenster der Edit-Welle. Genaue Regel unter "Gate-Runde 5".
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
  jeder Treffer bleibt ein Vorschlag. Test `missing_ai_verdict_proposes_every_signal_including_a_keyword_hit`.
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
  TOML. Beide Texte sind gleich angepasst (Runde 3: Test
  `datenschutz_button_zeigt_denselben_text_wie_die_regelwerk_datei`). Ein AVV-Dokument für
  Anthropic liegt nicht vor (offener Punkt für den Betreiber).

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

## Gate-Runde 3 (BLOCK, Kritiker)

Ursachen: instance 3, untested 1, regression 1.

- Klasse "Aufrufparameter, die der Gateway-Weg verwirft" (Befunde 8, 13, 9, 10, 11, 14, 1-4).
  Suchmuster: jedes Feld von `ChatParams` und `GenerateMultimodalRequest`, das
  `gateway_chat.rs` nicht in den Wire-Body schreibt, und jede Katalogzeile
  `llm.use_cases.moderation_*`. Mitglieder:
  - temperature: Brain sendet eigene Temperaturen ans Gateway, die bisher verworfen werden.
    Den Aufrufer-Wert durchzureichen hätte das Brain-Verhalten geändert. Deshalb legt der
    Gateway-Slot die Temperatur fest (`temperature` in `SlotConfig`, `Target`, `CallTarget`,
    Bereich 0 bis 1 bei der Validierung). `anthropic_api` und der Fireworks-Chat-Backend
    senden sie; `claude_plan` (CLI) kann keine Temperatur setzen. Moderations-Slots: 0.0.
    Tests `shipped_moderation_slots_do_not_queue_behind_brain_on_the_api`,
    `slot_temperature_outside_the_api_range_is_rejected`,
    `wire_request_adds_output_config_only_when_schema_is_set`.
  - reasoning_effort: Gateway nutzt ihn nicht, Katalogzeilen geschützt mit Hinweis.
  - model: `Overrides` verwirft Modell-Pins jetzt auch für den Gateway-Weg (LOW 16/29).
  - max_output_tokens: wirkt, gedeckelt durch den Slot; Katalogtext sagt das.
  - request_timeout_seconds: Gesamtzeit des Gateway-Aufrufs inklusive Ausweichweg, gilt auch
    für die Bildprüfung; Katalogtext sagt das. Default 45 s liegt über der Deadline 40 s.
  - Katalogtext "tägliche Auswahl gilt für alle Text- und Bildaufrufe" (30 Zeilen) nennt jetzt
    die Ausnahme KI-Gateway (LOW 20).
- Klasse "kein KI-Urteil wird zu Ignore" (Befunde 15, 5, 6). Suchmuster: jedes
  `content else { return PolicyDecision::Ignore` und jede Verdict-Auswahl nach `source`.
  `decide_behavior` ohne Inhaltsurteil geht jetzt in `decide_behavior_without_ai`; die
  Verdict-Auswahl in `moderation_system.rs` nimmt für Behavior-Entscheidungen ohne
  Inhaltsurteil das Heuristik-Urteil, sonst endete der Vorschlag als "decision_unresolved".
  Test `missing_ai_verdict_proposes_every_signal_including_a_keyword_hit`; der alte Test, der
  `decide_combined(None, takeover) == Ignore` festschrieb, prüft jetzt Gleichheit mit dem
  Ausfallpfad. Zwillinge in `dl-moderation/src/lib.rs` (813, 826, 1047) liegen außerhalb des
  Branches und stehen im Hook-Backlog.
- Befund 12 (regression): Edits stempelten Nachrichten neu. `record_recent` behält beim Edit
  den alten Zeitpunkt, außer der Edit fügt Bilder hinzu. Unbekannte Nachrichten, die als Edit
  ankommen und älter als 60 s sind, bekommen ihren Discord-Erstellzeitpunkt. Neue Nachrichten
  (MESSAGE_CREATE) zählen immer ab Empfang, damit eine verspätet zugestellte Welle nicht aus
  dem 30-s-Fenster fällt; `ModerationSystem::handle_edit` reicht dafür `is_edit` bis
  `BehaviorDetector::detect` durch. Test
  `edits_keep_the_posting_time_unless_they_add_images`. (Nachtrag vor Runde 5: siehe unten, Bild-Edits zählen immer als frisch.)
- Befund 7 (instance): der Datenschutz-Button verlinkte auf `/dokus/...pdf`, das live 404
  liefert. Link entfernt, Fireworks bleibt als Dienst genannt.
- LOW 28: doppelter Satz in der Takeover-DM entfernt.

### Zwillingssuche vor Gate-Runde 4 (über `git diff origin/main`, 6086 Zeilen)

- "kein KI-Urteil wird Ignore": Muster `^+.*Ignore` im Diff und alle `Ignore`-Rückgaben in
  `action_policy.rs` (Zeilen 90, 94, 98, 116, 129, 163, 187). 3 Diff-Treffer, alle in Tests
  mit vorhandenem, harmlosem KI-Urteil. Produktivpfade: 90 (Takeover-Kontext, Behavior
  entscheidet), 94/98 (kein Signal vorhanden), 116/129 (Inhaltspfad ohne Heuristik-Treffer;
  Keyword-Treffer laufen als Behavior-Signal), 163/187 (KI hat geprüft und verneint). Kein
  offenes Mitglied.
- "Gateway verwirft Aufrufparameter": Felder von `ChatParams` gegen `gateway_chat.rs`:
  model, temperature, reasoning_effort, max_tokens, timeout. Alle behandelt (siehe oben).
- "toter Link": Muster `dokus|https://` im Diff. Übrig: Anthropic-API-URL (Config),
  discord.com/terms und /guidelines (bestehend), Test-URLs. Kein Mitglied offen.
- "Zeitstempel der Nachricht = Empfangszeit": Muster `created_at.*now` im Diff. Nur
  `record_recent` mit `edit_timestamp`/`first_seen_timestamp`; Neuanlagen zählen ab Empfang,
  Edits nach Discord-Zeit. Kein Mitglied offen.

## Gate-Runde 4: ALLOW

Alle offenen Befunde (#11 bis #25) behoben. HOOK-BACKLOG außerhalb des Branches:
`rust/crates/dl-moderation/src/lib.rs:826` und `:256` (Zwillinge im alten AiModerator-Pfad,
für das Repo-Review vorgemerkt, nicht blockierend).

Tests (DB, `--features testing --include-ignored`, dl-moderation, dl-discord, dl-ai, dl-bot,
dl-ai-gateway, dl-core): 967 bestanden, 3 rot. Rot: `clip_studio::auth::tests::rejects_foreign_signature_and_algorithms`
(Basislinie) sowie die Umgebungstests `privater_discord_snapshot_im_kindprozess` und
`token_snapshot::tests::child_fifo_contract` (brauchen eine private Infisical-Momentaufnahme,
Dateien unberührt, gegen main nicht gemessen). Clippy: keine Warnung in geänderten Zeilen.

## Nachtrag nach Runde 4: Lücke bei Bild-Edits (eigene Entscheidung)

Eigene Prüfung nach dem ALLOW: Ein Edit, der Bilder an eine Nachricht hängt, die nicht mehr im
Verlauf liegt (älter als 1 h, mehr als 20 Nachrichten, Bot-Neustart), bekam den alten
Discord-Zeitpunkt und fiel aus dem 30-s-Takeover-Fenster. Ebenso ein Edit, der Bilder tauscht,
ohne ihre Zahl zu erhöhen. Bei KI-Ausfall hätte das Muster "Punkte posten, eine Stunde warten,
dann editieren" nichts ausgelöst.

Regel jetzt (`edit_timestamp`, `first_seen_timestamp` in `behavior_detector.rs`):
- bekannte Nachricht: Empfangszeit, sobald der Edit eine neue Bild-URL oder mehr Bilder bringt,
  sonst bleibt der alte Zeitpunkt;
- unbekannte Nachricht als Edit: mit Bildern Empfangszeit, ohne Bilder der Discord-Zeitpunkt,
  wenn er älter als 60 s ist;
- Neuanlage: Empfangszeit.
Test `edits_keep_the_posting_time_unless_they_add_images` deckt Tausch, unbekannte alte
Text-Edits und unbekannte alte Bild-Edits ab. Preis: wer mehrere alte Bildnachrichten in drei
Kanälen binnen 30 s editiert und dabei Bilder tauscht, landet als Takeover-Verdacht bei der KI.

## Gate-Runde 5 (BLOCK, Kritiker)

Befunde: 1 bis 4 (Hook: Ursache-Block deckt die Zwillinge 6 bis 9 nicht), 5 (Bildgröße),
6, 8, 9 (Edit-Identität per Dateiname), 7 (alte Bilder an unbekannter Nachricht zählen als
frisch), LOW 10 bis 14.

### Vier Ursachenschichten: Edit-Identität und Bild-Edits

1. Mechanismus (nachgestellt)
   - `edit_fingerprint` hashte Inhalt, Dateiname und Content-Type. Discord nennt jedes
     eingefügte Bild `image.png`; ein Edit, der die Bilder tauscht, ergab denselben
     Fingerabdruck und wurde in `spawn` vor `handle_edit` verworfen.
   - `first_seen_timestamp` stempelte jeden Bild-Edit einer unbekannten Nachricht mit "jetzt",
     auch wenn nur der Text geändert wurde und die Bilder Stunden alt waren.
   - Weg an HEAD: Beide Stellen und `edit_timestamp` nutzen jetzt eine Anhang-Identität
     (`attachment_key`: URL ohne Query, enthält die Anhang-ID) und die Upload-Zeit aus der
     Snowflake der Anhang-ID (`attachment_uploaded_at`). Tests:
     `edit_version_follows_attachment_identity_not_filename_or_signature`,
     `attachment_identity_ignores_the_signed_query`,
     `edits_keep_the_posting_time_unless_they_add_images`,
     `evidence_images_collapse_resigned_urls_of_one_attachment`.
2. Warum es möglich war
   - Die Identität eines Anhangs war nirgends definiert; jede Stelle nahm, was im Event lag
     (Dateiname, volle signierte URL). Die volle URL wechselt ihren Query-Teil bei jeder
     Neusignierung, der Dateiname ist nicht eindeutig.
3. Warum es niemand bemerkte
   - Die Replay-Tests rufen `handle_edit` direkt auf und umgehen den Filter in `spawn`. Die
     Test-URLs (`https://img/<id>.png`) haben keine Anhang-ID und keinen Query-Teil.
4. Zwillinge
   - `moderation_input_for_event` und `evidence_image_urls` deduplizierten per voller URL;
     dieselbe Datei mit neuer Signatur belegte zwei der vier Bildplätze. Behoben über
     `push_unique_image` mit derselben Identität.
   - Außerhalb des Branches: der Legacy-`AiModerator` in `dl-moderation/src/lib.rs` (tot,
     siehe HOOK-BACKLOG 826/256/1043). Sonst vergleicht kein Moderationspfad Anhänge.

Regel für Bild-Edits jetzt (eigene Entscheidung):
- bekannte Nachricht: alte Zeit, außer der Edit bringt einen Anhang mit neuer Identität, dessen
  Upload höchstens 60 s alt ist (oder dessen Upload-Zeit nicht lesbar ist), oder mehr Bilder;
- unbekannte Nachricht als Edit, älter als 60 s: Empfangszeit nur, wenn ein Anhang frisch
  hochgeladen ist; sonst, und wenn die Upload-Zeit nicht lesbar ist, der Discord-Zeitpunkt;
- Neuanlage: Empfangszeit.
Das schließt Befund 7 (Textkorrektur an alten Screenshot-Posts ist kein Takeover-Signal) und
hält das Vorfallmuster ("." posten, warten, Bilder hineineditieren) offen für die Erkennung,
weil neu hochgeladene Bilder eine frische Snowflake tragen.

### Bildgröße (Befund 5, eigene Entscheidung)

Die Prämisse des Befunds stimmt für die erste Partei nicht: Die Claude API erlaubt 10 MB
base64 je Bild (5 MB gilt für Bedrock und Google-verwaltetes Vertex), 8000 x 8000 px und
(platform.claude.com/docs/en/build-with-claude/vision, abgerufen 2026-12-10). Für die
Anfragegröße gilt konservativ die 32-MB-Grenze der Messages API; die frühere Angabe "128 MB"
war zu hoch gegriffen. Deshalb seit Runde 6 höchstens 2 Bilder je Anfrage (2 x 10 MB = 20 MB,
Test prüft <= 24 MB). Der Moderationsanbieter ist `api.anthropic.com`. Umgesetzt:
- Grenze je Bild jetzt 10 000 000 Byte base64 (`MAX_GATEWAY_IMAGE_BASE64_BYTES`), roh 7 500 000
  Byte; Test `raw_image_cap_stays_inside_the_base64_limit_per_image`. Vorher 5 MiB roh, unter
  dem alten Fireworks-Wert von 8 MiB; die Grenze sinkt damit nicht.
- `max_request_bytes` des Gateways von 32 MiB auf 64 MiB (eingehende Grenze des Gateways,
  bleibt; die Bildzahl je Anfrage ist seit Runde 6 die eigentliche Schranke).
- Ein nicht verwendbares Bild (zu groß, falscher Typ, Download-Fehler) macht das ganze
  Bildurteil unverfügbar statt still übersprungen zu werden. Vorher konnte ein großes
  Scam-Bild neben harmlosen Bildern wegfallen und das Urteil "harmlos" lauten. Unverfügbar
  heißt: Heuristik bleibt scharf, Fall geht an die Mods. Test
  `one_unusable_image_makes_the_whole_vision_verdict_unavailable`.
- Bilder über 8000 px lehnt die API mit 400 ab; das endet ebenso als unverfügbar (Heuristik
  scharf). Kein Herunterskalieren im Bot.

### Zwillingssuche vor Gate-Runde 6

- "Anhang-Identität": Muster `filename|image_urls.contains|contains(url)` in dl-moderation
  und dl-bot. Treffer: `edit_fingerprint`, `edit_timestamp` (behoben), die zwei
  Dedup-Funktionen (behoben), `MessageAttachment`-Kopien in Beweisdateien (nur Anzeige),
  `rang_guide_publish.rs` (eigene Banner, kein Nutzerinhalt). Kein offenes Mitglied.
- "Teilurteil bei fehlenden Bildern": damals nur `image_blocks` behoben. Das war falsch
  abgegrenzt, siehe Gate-Runde 6: Fireworks, OpenAI und MiniMax in `dl-ai/src/lib.rs` hatten
  dasselbe Muster.
- LOW 14 (Zeitbasis-Absatz) mitbehoben.

## Gate-Runde 6 (BLOCK aus Runde 5, Kritiker, 19 Befunde)

### Klasse A: Bildurteil über einen Teil der Bilder (Befunde 1 bis 3, 9, 13, 15, 16)

1. Mechanismus: Jeder Vision-Client filterte still (Präfix, Herkunft), kappte per `.take(4)`
   und übersprang fehlgeschlagene Downloads. Eine Nachricht mit Köderbildern vorn und Scam
   dahinter wurde nur über die Köder beurteilt ("harmlos"). Nachgestellt im Test
   `decoy_images_in_front_do_not_hide_the_scam_images_behind_them` (3 Köder, 2 Scam je Post);
   ohne Stapelung schlägt er fehl (Mutation geprüft: Stapelgröße = ganze Liste, Test rot).
2. Warum möglich: Der Vertrag "beurteilt genau die übergebenen Bilder" war nirgends
   festgelegt; die Kappung stammt aus dem Python-Original (`valid_images[:4]`).
3. Warum unbemerkt: Tests prüften die Kappung als gewolltes Verhalten
   (`multimodal_filtert_und_kappt`), der Moderations-Stub sah immer alle URLs.
4. Zwillinge und Behebung: `all_images_accepted` in `dl-ai/src/lib.rs` gilt für Fireworks
   (`vision_messages`), OpenAI und MiniMax `generate_multimodal` und das Gateway
   (`image_blocks`): ganze Liste oder `None`, Download-Fehler beendet per `?`. Neue
   Trait-Methode `max_images_per_request` (Gateway 2, sonst 4); Analyzer und Verifier teilen
   in Stapel (`vision_batches`), höchstens 40 Bilder je Nachricht (`MAX_JUDGED_IMAGES`),
   darüber unverfügbar. Analyzer nimmt das schwerste Stapelurteil und bricht bei unverfügbar
   oder hohem Schaden ab; Verifier bricht bei unverfügbar oder bestätigt ab. Außerhalb: der
   tote Legacy-`AiModerator` (`dl-moderation/src/lib.rs:829`, HOOK-BACKLOG).

### Klasse B: Erkennung mit Verarbeitungszeit statt Discord-Zeit (Befunde 10, 11, 12, 14, 17)

1. Mechanismus: Die Erkennung lief seriell hinter den KI-Aufrufen und stempelte Ereignisse mit
   der Verarbeitungszeit. Hängt die KI, liegen die Edits der Welle zeitlich auseinander
   (Fenster 30 s verfehlt) oder ein Rückstau wird auf einmal abgearbeitet und wirkt wie ein
   Burst. Nachgestellt in `edit_wave_processed_late_still_reaches_the_strong_takeover` und
   `backlog_drained_at_once_keeps_the_real_spacing_of_posts` (über `detect_at` mit
   Verarbeitungszeit getrennt von Discord-Zeit).
2. Warum möglich: `detect` nahm `Utc::now()` als einzige Uhr; die Discord-Zeitstempel im
   Event wurden nur für unbekannte Edits genutzt.
3. Warum unbemerkt: Tests riefen `detect` ohne Verzögerung auf, Verarbeitung und Post fielen
   zusammen.
4. Behebung und Zwillinge: Erkennung nutzt die Discord-Uhr (`message_time`, `event_clock`):
   Neuanlage = `message_created_at`, Edit = jüngster Upload seiner neuen Anhänge (Snowflake),
   nicht lesbar bei bekannter Nachricht = Empfangszeit. Aufräumfenster und Unterdrückung
   bleiben auf der Wanduhr. Zwilling: Broadcast-`Lagged` verwarf Ereignisse still, während die
   KI hing. Jetzt nimmt `drain_gateway` beide Broadcasts sofort in eine unbegrenzte Queue,
   `Lagged` wird als Fehler geloggt.

### Klasse C: Hook-Ursachenprüfung (Befunde 4, 7, 8, LOW 19)

Ursache-Blöcke oben und die Zwillingsliste vor Runde 6 nannten `image_blocks` als einzige
Stelle; korrigiert. Angabe "32 MiB" in "Umsetzung" und "128 MB" in "Bildgröße" korrigiert.

### Befund 18 (eigene Entscheidung, offen für den Nutzer)

Nicht beurteilbare Bilder (Format, Größe, mehr als 40) machen das KI-Urteil unverfügbar,
dann entscheidet die Heuristik; ein starker Takeover wird so durchgesetzt. Begründung: Ein
Angreifer darf einen starken Takeover nicht über die Bildwahl auf "harmlos" drücken. Das
entspricht der Nutzerregel ohne KI. Fläche verkleinert durch 40er-Grenze, 2 Bilder je Anfrage,
10 MB je Bild.

### LOW-Befunde

Nicht angefasst (Testname, Katalogtexte zu Reasoning, "1 Minuten", toter
`fireworks_vision_from_lookup`); außerhalb des Auftrags.

### Prüfung

- `cargo-slot test` (dl-moderation, dl-discord, dl-ai, dl-bot, dl-ai-gateway, dl-core,
  `--include-ignored`): 975 bestanden, 0 ignoriert, 3 rot = Basislinie (`clip_studio` in
  dl-bot, zwei Umgebungstests in dl-core).
- clippy ohne neue Warnungen (nur bestehende async_trait-`must_use`).

## Gate-Runde 7/8 (#27, #28, #29 vollständig behoben)

#27/#28/#29: Zwei Ursachenschichten zusammen — (a) `dl-discord/src/gateway.rs:26, :192-201`
(`is_image_attachment`) zählt jedes `image/*` und `.avif` als Bild, während der Gateway-Client
nur JPEG, PNG, GIF und WebP bis 7,5 MB roh annahm; (b) `VisionGenerator::generate_multimodal`
gab `Option<String>` zurück und warf nicht aufbereitbare Bilder (`AVIF`, `HEIC`, `SVG`, kaputte
Dateien, übergroße Animationen, >40 Bilder) in denselben Topf wie einen echten KI-Ausfall
(`parse_error` -> `ModerationVerdict::ai_unavailable()`). Ein Mitglied mit HEIC-/AVIF-Fotos oder
einem 4K-Screenshot über 7,5 MB in 3 Kanälen binnen 30 s bekam bei gesunder KI deshalb
"KI nicht erreichbar, Heuristik entschieden" samt 24-h-Timeout, Wellenlöschung und Scam-DM.

### Vier Ursachenschichten (an HEAD vollständig geschlossen)

1. Mechanismus (nachgestellt und geschlossen):
   - Vorher: `download_image` verwarf fremde Formate und große Dateien vor dem Gateway, gab `None`
     zurück und brach den ganzen Batch ab; `ContentAnalyzer` setzte `parse_error`,
     `ModerationVerdict::ai_unavailable()` sprang an und `ActionPolicy::decide_behavior` sanktionierte
     den starken Takeover deterministisch über das Format.
   - An HEAD behoben in zwei Schritten:
     (1) Aufbereitung (`dl-ai/src/vision_image.rs::prepare_for_vision`): Format-Erkennung am
     Dateiinhalt (Magic Bytes) statt am Header. JPEG, PNG, GIF und WebP bis 7,5 MB roh und
     8000 px gehen unverändert durch. Große Screenshots (>7,5 MB oder >8000 px) sowie BMP und
     TIFF werden in `spawn_blocking` (Limits 30 000 px / 1 GiB / Quelle 64 MiB) auf 2048 px
     verkleinert, auf Weiß gelegt und als JPEG (Qualität 90/75/55) unter die Grenze gebracht.
     Animationen werden nicht auf ein Einzelbild reduziert.
     (2) Trennung Eingabe vs. KI-Ausfall (`dl_ai::VisionResponse::{Complete, Partial,
     UnanalysableInput, ProviderUnavailable}`, durchgereicht über `VisionGenerator::generate_multimodal_detailed`
     und `dl_ai::usage::PurposeVision` in `dl-ai/src/usage.rs:458`): `GatewayVisionClient`
     bereitet jedes einzelne Bild im Batch auf; gültige Bilder werden weiterhin an die gesunde
     Vision-KI geschickt (`Partial`), sodass ein Angreifer keinen Scam-PNG neben ein HEIC-Bild
     verstecken kann. Nur wenn kein Bild aufbereitbar ist, entsteht `UnanalysableInput` ohne
     Gateway-Aufruf und ohne Provider-Ausfall-Log. Echte Gateway-Fehler (5xx, Timeout, 412,
     ungültiges JSON) bleiben `ProviderUnavailable`.
     In `dl-moderation`: `ContentAnalysis::is_unanalysable_input()` / `ModerationVerdict::input_unanalysable()`
     (`image_input_unanalysable`) ist strikt getrennt von `ai_unavailable()` (`parse_error`).
     Textanalyse und gültige Bild-Batches laufen weiter; Schadensbefunde aus Text oder gültigen
     Bildern gewinnen (`ContentVerifier` prüft bei unanalysierbaren Bildern mit Text über den
     Text-Verifier nach) und sanktionieren normal. Echte KI-Ausfälle der anderen Modalität
     gewinnen über `UnanalysableInput` und behalten den Ausfall-Fallback. Bleiben ohne
     Schadensbefund unanalysierbare Bilder übrig (HEIC, AVIF, SVG, kaputte Dateien, übergroße
     Animationen, >40 Bilder), entscheidet `ActionPolicy::decide_behavior` auf `Proposal`
     (`"Bilder nicht durch KI prüfbar, nur zur Sichtung"`): kein `"KI nicht erreichbar"`, kein
     24-h-Timeout, keine Wellenlöschung, keine Scam-DM — und zugleich kein stilles `Ignore`.
2. Warum möglich:
   - `dl-discord` erfasst alle Bildanhänge (`is_image_attachment`), die Vision-API akzeptiert
     jedoch nur eine Teilmenge, und das Interface `Option<String>` kollabierte "Format nicht
     dekodierbar" mit "KI nicht erreichbar".
3. Warum unbemerkt:
   - Tests nutzten nur kleine PNG-Daten-URIs und prüften keinen Fall mit HEIC/AVIF/BMP/TIFF/
     übergroßem PNG bei gesunder KI gegen echten KI-Ausfall. Jetzt abgedeckt durch:
     - `dl-ai/src/gateway_chat.rs`: `bmp_tiff_and_oversized_png_are_judged_while_heic_and_avif_are_unanalysable_not_outage`,
       `vision_without_usable_image_reports_unanalysable_input_without_calling_the_gateway`,
       `mixed_usable_and_unusable_images_judge_the_usable_ones_and_report_partial`,
       `gateway_outage_on_usable_image_reports_provider_unavailable`;
     - `dl-moderation/src/content_analyzer.rs`: `unanalysable_images_do_not_become_ai_unavailable_but_high_damage_text_and_outages_still_win`;
     - `dl-moderation/src/action_policy.rs`: `unanalysable_images_on_strong_takeover_propose_instead_of_sanctioning`;
     - `dl-moderation/src/moderation_system.rs`: `heic_and_avif_wave_with_healthy_ai_proposes_review_without_sanction_or_outage_reason`,
       `mixed_scam_png_and_heic_still_sanctions_while_genuine_outage_falls_back_to_heuristic`.
4. Zwillinge (vollständiger Sweep über Branch-Diff und Workspace):
   - `rust/crates/dl-discord/src/gateway.rs:26, :192-201` (`is_image_attachment`): mitabgedeckt.
     `IMAGE_ATTACHMENT_EXTENSIONS` deckt nun auch `.bmp`, `.tif`, `.tiff`, `.heic`, `.heif` als
     `application/octet-stream`-Fallback konsistent zu `image/*` ab; die Funktion markiert
     bewusst alle Discord-Bildanhänge für Takeover-Erkennung, Beweisspiegelung und Brain, während
     einzig `dl-ai/src/vision_image.rs` anhand der Datei-Bytes über Aufbereitung vs.
     `UnanalysableInput` entscheidet (keine zweite Format-Whitelist).
   - `rust/crates/dl-ai/src/usage.rs:458` (`PurposeVision`): delegiert `generate_multimodal_detailed`,
     damit `dl-bot` die Trennung `UnanalysableInput`/`Partial`/`ProviderUnavailable` nicht über
     den Usage-Wrapper verliert.
   - `rust/crates/dl-moderation/src/content_verifier.rs:50-165`: nutzt ebenfalls
     `generate_multimodal_detailed`, verarbeitet gültige Bilder im gemischten Batch, fällt bei
     unanalysierbaren Bildern mit Text auf den Text-Verifier zurück und loggt `UnanalysableInput`
     als Warnung statt Provider-Ausfall.
   - `rust/crates/dl-moderation/src/content_analyzer.rs`, `moderation_verdict.rs`, `action_policy.rs`,
     `moderation_system.rs`: alle `is_unavailable`/`ai_unavailable`-Leser geprüft; `input_unanalysable`
     überall konsistent getrennt behandelt.
   - HOOK-TWIN-Token-Treffer `image/jpeg` (kein dritter Moderationspfad):
     `dl-ai/src/lib.rs:366` ist `OpenAiClient::infer_image_media_type` (unbenutzt in der
     Moderation, die ausschließlich über `GatewayVisionClient` läuft); `dl-ai/src/lib.rs:1457,
     :1465, :1479` sind Test-Fixtures in `multimodal_content_format`;
     `dl-discord/src/gateway.rs:1030, :1041` sind Unit-Test-Fixtures für `is_image_attachment`.
   - Außerhalb des Branches: der tote Legacy-`AiModerator` (`dl-moderation/src/lib.rs:829`,
     bereits im HOOK-BACKLOG).
