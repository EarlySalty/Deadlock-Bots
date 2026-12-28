# Coaching: future-only rollout (2026-12-03)

**Superseded in part on 2026-12-22:** a new gain of the coach role at or after the launch anchor sends the welcome DM once, also in future-only mode. Existing role holders, reminders, takeaways and legacy launch steps stay silent as described below. See `.tasks/2026-12-22-coach-onboarding-future-only/TASK.md`.

## Goal and acceptance

Activate the repaired coaching bot for requests and sessions created at or after an explicit launch anchor. No automatic messages to pre-launch requests or sessions, no collected or welcome DMs, no migration of old sessions, no takeaway reminders at launch. A single coach-chat announcement is a draft for the owner, not a send operation.

Acceptance: with real legacy rows and a synthetic new request in an isolated test database, activation creates only the two launch markers, emits no Discord effects, rejects all legacy launch steps, and blocks survey delivery for old sessions (including an old request accepted after launch). A new request creates exactly one card in the new request channel, suggests eligible coaches and uses the new lifecycle. Production dry run before deployment: zero pre-launch rows eligible for automatic messages.

## Incident and cause layers

- Mechanism: c7877fc4 emitted 50 reminder messages for old sessions; production was rolled back to b511acf4. The later incident branch gates most periodic work but admits an old tracked session once shared voice is seen after the anchor; manual legacy claim/cancel/completion and the separate appointment DM path also need an age boundary.
- Why possible: the previous recipient allowlist only models recipients, not the age of a request/session. Legacy launch steps intentionally include notifications. Appointments have no session foreign key.
- Why missed: prior tests explicitly expected a pre-launch voice session to send a survey when it was seen in voice after the anchor. Original rollout acceptance required migrating legacy requests, whereas the owner now wants a forward-only rollout.
- Twins: request intake, suggestion and assignment DMs, survey and completion DMs, manually clicked old claim/cancel, onboarding and takeaway reminders, old website appointment notifications, launch migration and mass DM steps.

## Decisions and boundaries

- Preserve old data and old cards. The cutoff is the explicit future_only launch marker, not a moving age threshold. Both the request and its associated session must be new for session DMs.
- Do not use the legacy launch steps. The new activation writes launch and future_only markers atomically and does not connect to Discord.
- Appointment DMs are deliberately disabled in future-only mode: appointments have no session ID. Do not promise appointment DMs until that association is added and tested.
- No separate reminder or welcome DMs in the initial rollout. New request matching, assignments, and new session completion messages remain the intended behavior. Keep recipient test allowlists effective. Missing or empty recipient configuration always blocks delivery. Only the explicit setting `coaching_recipient_allowlist = "future_only"` and a valid launch anchor enable the future-only recipient policy. Legacy sessions can finish silently after shared voice; they never receive automated DMs.
- No unrelated data migration, production config change, service stop/restart, or message send has been performed by this task.

## Pre-deployment checklist

1. Finish deterministic checks on the final source and independent review per CODE-REVIEW.md; reconcile with origin/main and use the normal PR process. Confirm all current incident fixes and latest web/docs versions.
2. Run read-only due counts against production using the prospective cutoff. Verify existing launch markers are empty, and that there is no queued legacy notification delivery. Verify channel permissions and exact release SHA.
3. Stop the old bot through the supported deployment mechanism; run the new binary's coaching-launch --execute --step future_only with the approved credentials and normal deployment wrapper. This command is a DB-only marker operation. Do not invoke any legacy step. Configure the explicit future-only recipient policy, start the new bot and verify the startup recipient policy. Coordinate backend/frontend/docs versions.
4. Verify old session counts are unchanged, no old DMs, and a new legitimate request mirrors to the new channel. Confirm rollback plan: an old binary does not implement these safeguards; do not casually restart it after activation.
5. The coach announcement remains unsent until the owner publishes it. No bulk DM.

## Current status

Local worktree fix/coaching-future-only-20261203, based on incident 9a87d9cb. Production remained unchanged. Initial remote integration test j-1796310208-305 failed in the fixture because rank/subrank are NOT NULL. Corrected fixture and final safeguards: job j-1796311787-367 exit 0, both future_only integration tests passed on an isolated database. First full community suite: 712 passed; compile check passed. Clippy with test features passed with existing warnings; strict Clippy failed on pre-existing unrelated warnings. First independent gate returned BLOCK (job j-1796312010-433). Its findings were grouped into missing cause documentation, unsafe implicit transport enablement, stale documentation, misleading legacy claim reply and stranded legacy voice completion. The original cause block was reworded as required by the gate. Explicit mode now requires configuration plus valid marker, missing/empty configuration remains closed, old voice lifecycle is independent of notification eligibility, and legacy claims explicitly say no automatic DM was sent. Repeat deterministic checks and independent gate before deployment.