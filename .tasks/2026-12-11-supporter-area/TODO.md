# Supporter area and welcome DM

Implementation is in feat/supporter-area-welcome-dm-20261211.

Acceptance:

- VIP category includes VIP, Booster and Supporter and both children copy category overwrites.
- Moderation category remains private to moderators; only turnier-chat gains the six specified roles.
- Streamer category and exchange include all four roles. Updates are read-only and both VCs allow the five specified roles with public visibility and denied public connect.
- Exact approved German three-card copy, existing hero and gold accent, global Twitch link button, zro_dl runtime configuration.
- Both first role transition and successful supporter sync grant call the shared atomic welcome claim, with privacy and global DM suppression, closed-DM terminal status and user erasure.
- Gate ALLOW, merge and push main, migration and privacy-permitted initial seed, deploy, support-apply dry-run and confirm, live three-card/four-button verification and clean journal.

Parent decision: seed only privacy-permitted records from the existing initial DM report. Do not write the 13 opted-out users. Expected permitted input statuses: 27 sent, 2 dm_closed, 1 excluded.

Checks in progress: Rust 1.97.1 clippy, DB supporter tests. Initial default-toolchain strict clippy hit dependency warnings on Rust 1.99 and was stopped. Rust review fixed category-child syncing and two-connection pool exhaustion.

Remaining: finish tests, gate, merge/push, migrate/seed, deploy/live proof, cleanup, parent report and settle.

Verification update: 67 supporter tests passed. Mechanical gate blocked one inline Duration timeout literal before critic review. The welcome deadline now uses dl-core DISCORD_CALL_TIMEOUT_MS, the existing Discord budget. Twin sweep: all changed production timeout calls use named durations; the only explicit Duration test deadline is a test outer guard.
