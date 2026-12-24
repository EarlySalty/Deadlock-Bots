# Gate rounds

## Round 1: BLOCK (2 blocking)

Sweep A, callers of the tightened guard outside test-db-run.
Pattern: `test_pool|test_dsn|TURNIER_TEST_DB_CONFIRM` in non-test code of this repo.

- dl-bot clip_studio/preview.rs: fixed, own private cluster no longer goes through the harness.
- dl-knowledge hybrid/bench.rs (checks the confirmation itself): served by the restored script.
- dl-knowledge dense/bench.rs: served by the restored script.
- dl-knowledge test_database.rs, test-support/peer_database.rs: test only, run through test-db-run.

Sweep B, contracts of the replaced database script.
Members: CENTRAL_TEST_DSN, DEADLOCK_CENTRAL_DSN, TURNIER_TEST_DB_CONFIRM, SQLX_OFFLINE, migrated deadlock_test.
All restored from origin/main; only a guard for hosts with a system Postgres was added.

## Round 2: BLOCK (1 blocking, gate tool)

The critic confirmed both round 1 findings as fixed. The only blocker was the hook's
product check, aborted after 960 s (`gate_hook: Sichtpruefung nach 960s abgebrochen`).

Cause: the walk starts a preview build of `dl-bot` in this worktree, which was cold.
With the build warm, `fuer-kritiker.mjs --range origin/main...HEAD` run directly took
92 s: 42 combinations, 0 violations. No code change.
