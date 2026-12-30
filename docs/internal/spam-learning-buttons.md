# Twitch-Spam-Lernbuttons

## Zweck
Verdächtige Twitch-Spam-Alerts im Discord bekommen Buttons, mit denen Mods das
Urteil überstimmen. AI `Spam` → `Als harmlos korrigieren`. Jedes andere Urteil →
`Als Spam korrigieren`, und zusätzlich `Als harmlos korrigieren`, wenn schon ein
gelerntes Muster die Nachricht trifft. Auf einer Karte mit `review_id` lässt sich
beliebig oft hin und her korrigieren, der neueste Klick zählt.

Das Modell entscheidet und lernt automatisch. Der Discord-Bot entscheidet nichts
selbst, sondern leitet den menschlichen Gegen-Override an die interne Twitch-API
weiter. Spam-Korrekturen schreiben in die bestehende Spam-Lernliste; Harmlos-
Korrekturen übernehmen die vollständige Originalnachricht in die Safe-Liste und
nehmen den Spam-Klick der Karte zurück.

## Cross-Repo-Vertrag
Der Twitch-Bot hängt an direkte Alert-Posts ein Feld `spam_learning`:

```json
{
  "spam_learning": {
    "v": 2,
    "verdict": "spam",
    "ai_reason": "Viewer-Bot-Werbung",
    "learned": [{"table": "spam", "id": 123, "pattern": "eballo.com"}],
    "review_id": 456,
    "learn_pattern": null,
    "safe_feedback_pattern": "@miracleground9 aha, so sammelt man also viewer kappa"
  }
}
```

`review_id` ist optional und benennt die Prüfentscheidung, die auf der Karte
steht. Fehlt das Feld oder ist es `null`, entsteht der Button ohne diese Angabe.
Ein anderer Wert, der keine positive Ganzzahl ist, verwirft die ganze
`spam_learning`-Payload, dann gibt es keinen Button
(`rust/crates/dl-changelog/src/lib.rs:176`, `:197-202`).

Bei AI `safe` führt ein Klick aus:

```text
POST http://127.0.0.1:8776/internal/twitch/v1/spam-learning
Header: X-Internal-Token: <token>
Body: {"verdict":"spam", ...}
```

Bei AI `spam` nutzt der Button mit der gelernten Spam-Row-ID:

```text
POST …/spam-learning/correct
Body: {"table":"spam","id":123,"review_id":456}
```

`review_id` steht im Body, wenn die Karte eine trägt. Als erledigt zählt eine
Antwort mit `recorded: true` oder `deleted: true`. `recorded: true` mit
`deleted: false` heißt: Die Nachricht ist als harmlos gespeichert, das Muster
wurde nicht entfernt und kann aktiv bleiben. Das sagt der Bot dem Mod so.
`deleted: false` ohne `recorded: true` meldet der Bot als bereits entfernt. Ein
404 gilt ohne `review_id` als bereits entfernt, mit `review_id` als abgelehnt.

`POST …/spam-learning` antwortet mit `learned`, `lifted` und `pattern_id`. Aus
der Antwort entsteht der Gegenknopf nach einem Spam-Klick mit `review_id`:

| Antwort | Gegenknopf `Als harmlos korrigieren` |
|---|---|
| `learned: true`, `pattern_id` positiv | `correct:spam:<pattern_id>:<review_id>` |
| `learned: false`, `lifted: true` | `safe-review:<review_id>` |
| ohne `pattern_id` | keiner |

Nach einem Harmlos-Klick mit `review_id` heißt der Gegenknopf
`Als Spam korrigieren` (`learn-review:<review_id>`). Ohne `review_id` gibt es
keinen Gegenknopf.

Die API speichert die geprüfte Nachricht als manuelles Safe-Pattern, legt eine
`clean`-Zeile in `twitch_spam_review_decisions` an und entfernt das Spam-Muster,
wenn es niemand sonst gelernt hat. Falls keine Spam-Row-ID existiert, läuft die
Korrektur über `POST …/spam-learning/safe`, mit `review_id` oder als Fallback mit
dem vollständigen Text, wenn er in die Discord-custom_id passt. Ein gekürzter Text
wird niemals als Safe gelernt.

Safe-Patterns werden im Rust-Filter vor Score, Moderationsaktion und LLM geladen.
Der Match ist ein exakter kanonisierter Volltext (NFKC/Homoglyphen, Whitespace,
Trim, Kleinschreibung); Teilstrings oder längere Nachrichten matchen nicht. Der
bestehende Hot-Reload aktualisiert die Liste spätestens nach 120 Sekunden.

Token-Auflösung: `TWITCH_INTERNAL_API_TOKEN` → `MASTER_BROKER_TOKEN` →
`MAIN_BOT_INTERNAL_TOKEN`. Tokens werden nie geloggt.

## Live-Pfad
Der Rust-Changelog-Empfänger liest `spam_learning` und erzeugt daraus die Buttons
(`spam_learning_components` in `rust/crates/dl-changelog/src/lib.rs`). Row-ID,
`review_id` oder Muster stehen in der `custom_id`. Der `SpamLearningHandler` in
`rust/crates/dl-bridges/src/twitch.rs` nimmt den Klick an und sendet das Urteil an
die Twitch-API.

Im Speicher merkt er sich je Karte die zuletzt erledigte Richtung. Pro Karte läuft
nur ein Klick gleichzeitig. Ein zweiter Klick in dieselbe Richtung sendet nichts,
ein Klick in die andere Richtung geht durch. Ist der Ausgang eines Klicks unklar,
vergisst der Bot die alte Richtung, damit beide wieder klickbar sind.

Die Python-Implementierung ist Legacy-Paritaet fuer alte Changelog-Pfade; live
entscheidend ist der Rust-Bot.

## Bedienung
- `Als Spam korrigieren`: die Nachricht wird als Spam gelernt.
- `Als harmlos korrigieren`: Safe-Pattern lernen, Clean-Audit schreiben und das
  falsche Spam-Muster zurücknehmen. Ein bereits ausgeführter Ban bleibt bestehen.
- Nur Nutzer mit Moderations-/Adminrechten dürfen klicken.
- Bei Erfolg zeigt die Karte den gespeicherten Stand und, mit `review_id`, den
  Gegenknopf.

## Tests
- `cargo test -p dl-changelog spam_learning --lib` prüft Payload-Parsing und Button-Aufbau.
- `cargo test -p dl-bridges spam_learning --lib` prüft Button-IDs, Rechte und API-Weitergabe.
- `tests/test_changelog_spam_learning.py` hält den Legacy-Python-Pfad kompatibel.
