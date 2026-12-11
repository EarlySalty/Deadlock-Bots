# Supporter area and welcome DM

Implementation is in feat/supporter-area-welcome-dm-20261211.

Acceptance:

- VIP category includes VIP, Booster and Supporter and both children copy category overwrites.
- Moderation category remains private to moderators; only turnier-chat gains the six specified roles.
- Streamer category and exchange include all four roles. Updates are read-only and both VCs allow the five specified roles with public visibility and denied public connect.
- Exact approved German three-card copy, existing hero and gold accent, global Twitch link button, zro_dl runtime configuration.
- Both first role transition and successful supporter sync grant call the shared atomic welcome claim, with privacy and global DM suppression, closed-DM terminal status and user erasure.
- Gate ALLOW, merge and push main, migration and privacy-permitted initial seed, deploy, support-apply dry-run and confirm, live three-card/four-button verification and clean journal.

Parent-approved seed: exactly 29 currently permitted records, comprising 27 sent and 2 dm_closed. The source JSON contains 28 sent, 2 dm_closed, 12 opted_out and 1 excluded_talivar. Talivar and explicit owner-override recipient 863866791603994654 remain globally suppressed. Do not write either user or bypass the gate to add an exclusion row. `/tmp/supporter_seed_admin.py` checks the protected suppression tags and seeds only unsuppressed records.

Verification before gate round 1: Rust 1.97.1 strict clippy passed, 67 supporter tests passed, the Discord/permission suites passed, and the DB erasure test passed with its testing feature enabled. Initial default-toolchain strict clippy hit dependency warnings on Rust 1.99 and was stopped. Rust review fixed category-child syncing and two-connection pool exhaustion.

Remaining: verify the round-1 structure-move fix, rerun the gate, merge/push, migrate/seed, deploy/live proof, cleanup, parent report and settle.

Verification update: 67 supporter tests passed. Mechanical gate blocked one inline Duration timeout literal before critic review. The welcome deadline now uses dl-core DISCORD_CALL_TIMEOUT_MS, the existing Discord budget. Twin sweep: all changed production timeout calls use named durations; the only explicit Duration test deadline is a test outer guard.

Gate round 1: fixed the stale streamer-updates move target and changed the permission contract to run the full derivation with a competing Medien category. Explicit specification evidence for the global Twitch button and exact approved panel copy is in GATE-R1-FIX.md.

Round-1 fix verification: package check, strict clippy, formatting and all 45 dl-server-as-code library tests pass under Rust 1.97.1. No commits were made by the fresh fixer.
