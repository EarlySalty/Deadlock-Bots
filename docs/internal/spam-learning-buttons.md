# Twitch-Spam-Lernbuttons

## Zweck
Verdächtige Twitch-Spam-Alerts im Discord bekommen je nach AI-Urteil genau einen
Gegen-Override: AI `harmlos` → `Als Spam korrigieren`; AI `Spam` →
`Als harmlos korrigieren`.

Das Modell entscheidet und lernt automatisch. Der Discord-Bot entscheidet nichts
selbst, sondern leitet den menschlichen Gegen-Override an die interne Twitch-API
weiter. Spam-Korrekturen schreiben in die bestehende Spam-Lernliste; Harmlos-
Korrekturen übernehmen die vollständige Originalnachricht in die Safe-Liste und
entfernen das falsche Spam-Muster.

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

`review_id` steht im Body, wenn die Karte eine trägt
(`rust/crates/dl-bridges/src/twitch.rs:526-529`). Als erledigt zählt eine Antwort
mit `recorded: true` oder `deleted: true`. `deleted: false` ohne
`recorded: true` meldet der Bot als bereits entfernt (`twitch.rs:760-768`).
Ein 404 gilt ohne `review_id` als bereits entfernt, mit `review_id` als
abgelehnt (`twitch.rs:540`, `:771-782`).

Die API liest `source_message` aus der Spam-Row, schreibt daraus atomar ein
manuelles Safe-Pattern mit `source_channel=discord-correction`, legt zusätzlich
eine `clean`-Zeile in `twitch_spam_review_decisions` an und entfernt die falsche
Spam-Row. Falls keine Spam-Row-ID existiert, wird der vollständige kanonische
Nachrichten-Fallback — nur wenn er in die Discord-custom_id passt — über
`POST …/spam-learning/safe` gespeichert. Bei Überlänge gibt es bewusst keinen
Fallback-Button; ein gekürzter Text wird niemals als Safe gelernt.

Safe-Patterns werden im Rust-Filter vor Score, Moderationsaktion und LLM geladen.
Der Match ist ein exakter kanonisierter Volltext (NFKC/Homoglyphen, Whitespace,
Trim, Kleinschreibung); Teilstrings oder längere Nachrichten matchen nicht. Der
bestehende Hot-Reload aktualisiert die Liste spätestens nach 120 Sekunden.

Token-Auflösung: `TWITCH_INTERNAL_API_TOKEN` → `MASTER_BROKER_TOKEN` →
`MAIN_BOT_INTERNAL_TOKEN`. Tokens werden nie geloggt.

## Live-Pfad
Der Rust-Changelog-Empfänger liest `spam_learning` und erzeugt daraus den Button.
Row-ID (samt `review_id`, falls vorhanden) oder Muster stehen in der `custom_id`
(`rust/crates/dl-changelog/src/lib.rs:204-209`, `:244-290`). Der Rust-Twitch-Bridge-Handler
nimmt den Button-Klick entgegen und sendet das Urteil an die Twitch-API. Im
Speicher merkt er sich je Karte, welcher Klick läuft oder erledigt ist
(`rust/crates/dl-bridges/src/twitch.rs:1025-1040`, `:1177-1212`).

Die Python-Implementierung ist Legacy-Paritaet fuer alte Changelog-Pfade; live
entscheidend ist der Rust-Bot.

## Bedienung
- `Als Spam korrigieren`: das Muster wird als Spam gelernt.
- `Als harmlos korrigieren`: Safe-Pattern lernen, Clean-Audit schreiben und falsches
  Spam-Muster entfernen.
- Nur Nutzer mit Moderations-/Adminrechten dürfen klicken.
- Bei Erfolg wird der geklickte Button deaktiviert und der gespeicherte Status angezeigt.

## Tests
- `cargo test -p dl-changelog spam_learning --lib` prüft Payload-Parsing und Button-Aufbau.
- `cargo test -p dl-bridges spam_learning --lib` prüft Button-IDs, Rechte und API-Weitergabe.
- `tests/test_changelog_spam_learning.py` hält den Legacy-Python-Pfad kompatibel.
