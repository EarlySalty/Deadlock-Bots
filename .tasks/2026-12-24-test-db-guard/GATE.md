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
