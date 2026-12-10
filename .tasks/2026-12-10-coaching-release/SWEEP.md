# Gate round 1: class sweep

## Class: button change does not reach messages already posted
Pattern: every component builder changed in `git diff origin/main...HEAD` (2 members).
- `active_session_components` (legacy running card): fixed, redrawn once per bot start.
- `thread_panel_components` (new-flow thread panel): exempt, posted panels already carry a working release button; only order and colour differ.

## Class: changed outward effect missing from the message inventory
Pattern: every send, edit, role change and DM string touched by the diff against `.tasks/2026-12-02-coaching-incident/MESSAGES.md`.
- Release reply, card reopen, role removal, startup redraw, cancel DM, cancel channel text, cancel reply, removed ban: all updated.

## Low findings
- Release removes the active role: kept, the legacy claim grants it again; the new flow differs because it grants the role at posting.
- New-flow rows without anchor: no live row (all running requests have no deadline start).
- Bans created before deploy: re-check `coaching.bans` after deploy.
