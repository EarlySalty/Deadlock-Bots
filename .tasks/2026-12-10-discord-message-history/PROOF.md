# Live proof, 2026-12-11

## Release
- origin/main `ef7c26a1e93060c561883c2f31a54f5e286ee7a5` after gate ALLOW in round 4 (gate logs in the session scratchpad).
- Migration `20261211100000_message_archive` applied with dl-central-migrate before the swap (`_sqlx_migrations.success = t`).
- `/opt/deadlock/bots/current` points to `releases/ef7c26a1e93060c561883c2f31a54f5e286ee7a5`. The install script is `/opt/deadlock/bots/.install-msgarchive-20261211.sh`, and the previous release is `765af22cc`.
- The running dl-bot process exe is `releases/ef7c26a1e.../dl-bot` with sha256 `891ce7f392a31ec50abf5bcdfe3c8ece267197f19f97f97891b51da1e21d8f99`, the same hash as the build artifact.
- Logs: `Nachrichtenarchiv aktiv key_id="v1"` at 00:31:02Z, `Nachrichtenarchiv: Nachholen gestartet ... run=1` at 00:32:32Z.

## Monthly counts for 2026 (message_metadata_events, guild 1289721245281292288)

| Month | Before (2026-12-10) | After (2026-12-11 00:35Z, backfill running) |
|---|---|---|
| 2026-06 | 0 | 1407 |
| 2026-07 | 7825 | 8002 |
| 2026-08 | 7740 | 7792 |
| 2026-09 | 5684 | 5688 |
| 2026-10 | 6287 | 6287 |
| 2026-11 | 6055 | 6160 |
| 2026-12 | 774 | 779 |

- Duplicate message_ids in the guild: 0.
- The backfill only adds rows that were missing. Months covered by live capture grow only by messages that live capture missed.

## Encrypted archive
- After 4 minutes: 9173 archived messages (source backfill, the oldest from 2026-06-17), 9173 versions, 1 key id (`v1`).
- Backfill progress (`activity.message_archive_backfill`): 162 channels and threads registered, 9200 messages seen, 0 channels with errors. The backfill is still running.

## Decrypt round trip
- A one-off reader, built from the dl-activity `load_version` API and not committed, opened 500 random versions with the Infisical key: 500 decrypted, 0 failed, 23492 characters, 31 attachment entries. No content was printed.

## Compaction
- `compact_messages_tx` and its delete are removed from `journey.rs` (commit fa25eb0b2).
- `activity.message_daily_aggregates` has 0 rows, and the retention log after the restart reports no message deletions.
- Metadata row counts only grew between the two measurements.
