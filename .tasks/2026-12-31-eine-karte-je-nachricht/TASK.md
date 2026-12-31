# One chat message, one card in #bot-logs (Deadlock-Bots part)

Background: Deadlock-Twitch-Bot `.tasks/2026-12-31-eine-karte-je-nachricht/BRIEFING.md`.

## Goal
The second judge extends the first card instead of posting a second one. One "Rückgängig" stays on the card.

## Boundaries
Only dl-changelog, dl-discord and dl-bridges. No change to the scam revoke handler, detection or models.

## Acceptance
- `POST /changelog` with `channel_id` returns `message_id`.
- `POST /changelog/append` edits the existing card and answers 2xx only after a confirmed edit.
- `learn-review` and `safe-review` ids with `:<verdict_id>` keep "Rückgängig" through learn and undo clicks; ids without suffix behave as before.

## Deploy order
This repo first; old cards and the old Twitch bot keep working.
