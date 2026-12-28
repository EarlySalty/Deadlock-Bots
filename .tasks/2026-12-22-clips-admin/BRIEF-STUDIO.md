# Package B: studio pages

Repo Deadlock-Bots, branch `clips/admin-review`, this checkout. You own `rust/bin/dl-bot/src/clip_studio/**` and `rust/crates/dl-clip-studio/**`. Nobody else writes there. Do not touch `service/static` or `dl-dashboard`.

Goal: every clip page is clean and quick to use. Findings: TASK.md. Direction: mockup.html (structure only, keep the existing brass look). Load the `ui-ux-design` skill.

- `/studio`: work queue first. The oldest waiting clip with player, "Freigeben" as the main button, "Ablehnen" secondary with a required reason, then the next waiting clips; then the open project with its next step and total length; then failed background tasks (owner and cutter, moved up from settings, keep the "Nächster Schritt" texts); then the archive with search and filters, compact rows or small cards, no second large player per clip. Decision buttons visible without scrolling at 1440x900 and 390x844 with one waiting clip. Zero clips: say so and offer the submit link to copy.
- Store the rejection reason (check first whether the audit or a note field already carries it; a new migration only if needed) and show it to the member in "Meine Clips".
- Project page: clip order first, title and description second, preview image and length per clip, total length, a short step list (Clips ordnen, Schnittpaket laden, extern schneiden, fertiges Video hochladen, abschließen) that shows the current step.
- Publish page: useful in every state (uploading, private, scheduled, public, failed), with dates and the voting link.
- `/einreichen`: one form with a choice between link and file, one set of checkboxes, legal text after the fields but before the button and always readable. Do not change the legal wording or its version.
- `/meine-clips`: no duplicated "Zustimmung"; "Alles löschen" quiet and hidden when there is nothing to delete.
- `/abstimmung`, landing page: while publishing is not connected, do not promise video and voting as if they were running.
- Phone: one compact header, no floating button over content, touch targets at least 44 px.
- Check all four roles and all clip, project and publication states with `ccs-preview`. Fill preview.rs with sample data for them if missing.

Checks: CODE-REVIEW.md section 12 for the touched crates (never a live database). Look at the images of every page at 390 and 1440 px in the T3 preview browser. Close your tab, stop your servers. Commit and push small verified states. No merge, no deploy.
Final report at most 15 lines: SHA, checks, what you looked at, open points.
