# Coaching incident fix 2026-12-02

## Incident
The c7877fc4 deploy sent 50 takeaway-reminder DMs and posts for legacy sessions. Rolled back to b511acf4, all messages deleted. Bot stays on b511acf4. No deploy, restart or Discord action from this task.

Mechanism: `takeaway_reminders_due` (rust/.../coach_followups.rs) had no launch-anchor gate; `RecipientPolicy::dm_allowed` uses `is_none_or`, so a missing `coaching_recipient_allowlist` meant everyone; live bot.toml has no coaching keys; `send_dm_with_fallback` (flow.rs) posts `coach_chat_fallback` with a ping into COACH_CHAT_CHANNEL_ID on `Closed | OptedOut`. Migration 20261202130000 set other completion markers on completed sessions but not `takeaway_reminder_sent_at`.

## Orders
1. Takeaway reminder stays (spec INTERVIEW.md:105, SPEC.md:73, acceptance 17) but only for sessions created after the launch anchor, behind a config switch `coaching_takeaway_reminder_enabled` that defaults to off when missing. Removing it = one config line or a small revert.
2. Fail-closed recipient allowlist: a missing or empty key means no coaching DM or post to anyone; the startup log names the active policy. Deploy plan gets `coaching_recipient_allowlist = [662995601738170389]` in bot.toml (do not edit the live file).
3. OptedOut is permanent: no channel fallback, no ping. Every `send_dm_with_fallback` caller checked.
4. A new backfill migration only if still needed. Never edit applied migrations.
5. Every periodic loop with outward effect selects only rows created after the launch anchor.
6. MESSAGES.md: every message the bot can send in the coaching area (DM, channel post, thread post, edit) with exact German wording, trigger, recipient and gate. The takeaway reminder is marked as the item the owner rejected live. Nothing outside the list is sendable. Format set by the owner on 2026-12-02: one compact table with the columns Nachricht, Auslöser, Empfänger and no prose; the per-row gate (launch step, launch anchor, config switch) is written into Auslöser, the recipient allowlist applies to every row, and the full gate mapping lives in PROOF.md under "Gates im Code".
7. Read-only dry run of every periodic loop's due query against prod, counts in PROOF.md.

## Acceptance
Gate ALLOW on fix/coaching-incident-20261202 against origin/main; MESSAGES.md and PROOF.md complete with commands and counts; every due count for pre-launch rows is 0.

## Orchestrator change
Order 6 format: MESSAGES.md is one compact table with exactly the columns `Nachricht | Auslöser | Empfänger`, no gate column and no prose; long texts may be shortened with …; the takeaway reminder is marked „aus, nur nach Freigabe“. Gates and file:line evidence live in PROOF.md.

## Follow-up 2026-12-03
The owner changed the launch contract to future-only. Missing/empty recipient configuration still blocks everything. The exact explicit value `coaching_recipient_allowlist = "future_only"` with a valid DB anchor permits recipients of new events; it is not inferred from absence. Legacy launch steps, onboarding, takeaways reminders and appointment DMs remain disabled in that mode. Legacy active sessions may complete silently after shared voice, and a legacy claim explicitly tells the coach no automatic DM was sent. See the new task for test and rollout evidence. Correction 2026-12-22: onboarding is no longer fully disabled; a new coach role gain at or after the anchor sends the welcome DM once, see `.tasks/2026-12-22-coach-onboarding-future-only/TASK.md`.
