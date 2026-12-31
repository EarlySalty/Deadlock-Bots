# Coaching card pings and the way back from a DM block

Brief: Deadlock-Brain `.tasks/2026-12-24-brain-full-rebuild/briefings/OLD4C-BOTS.md`.

Acceptance: no message that carries user text in `content` or a text display may ping everyone or a role; the coaching card lists only its intended ids. A person blocked by a retired survey row can lift the block with their own "Doch wieder Nachrichten erhalten" click, and nothing else lifts it.

## Pings
- Mechanism: a send without `allowed_mentions` lets Discord parse every mention in `content`. The leave survey answer log (modal free text) and the `!lfgtest` output (member lane names) had no field. The coaching card builder asked for `parse: ["users"]`, but `CoachingReqGlue` overwrites the field on every card path, so it did not ping live.
- Why possible: raw send helpers pass the body through; a missing field means "parse all".
- Why unnoticed: log channel output, nobody typed a mass mention, no test on the field.
- Same pattern: command replies through `ChannelSender` (`!myactivity` and twins echo member names).

## DM block
- Mechanism: rows in the retired namespaces count as a live source in `core.dm_optout_active_source`, so `dm_suppression_consent_generation` returns NULL (no button) and `dm_suppression_confirm` returns false.
- Why possible: the features were removed on 2026-11-27, their rows stayed as a global block.
- Why unnoticed: blocked people get no message, the missing button raises no error.
- Same pattern: the other sources stay as they are. Retention and concierge have live writers; for tournament, `user_profiles` and nudge no writer or re-enable path was found in this repo. See report.
