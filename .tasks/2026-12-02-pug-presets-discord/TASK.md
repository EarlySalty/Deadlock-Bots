# PUG presets and Discord sync

Deadlock-Bots handles Discord interactions and mirrors the tournament state provided by the Turniere internal API. The central migration adds the preset, request, captain-pick, and message-anchor storage. Tournament decisions, eligibility checks, and picks belong to Turniere.

Acceptance: a member can request a PUG from a preset and start time, and an organizer can approve or decline it. The bot shows the same signup count, check-in phase, captain turn, and teams as Turniere. Restarting the bot preserves the Discord message IDs. The migration preserves legacy tournament behavior and seeds four starter presets.

The central migration must be applied before the updated Turniere release starts. Verify the migration on disposable PostgreSQL and the bot with a local Discord transport fixture. Live messages and the production rollout are outside this task.
