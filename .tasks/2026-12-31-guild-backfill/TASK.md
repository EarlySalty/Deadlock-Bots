# Backfill of the per-server tables (package P2c, step S2)

## Goal

`rust/bin/dl-central-migrate/src/bin/guild_backfill.rs` copies the home rows of 20 old person tables into the new per-server tables, fills `guild_id` on the nine row-id tables from the parent row, and sets `review_channel_id` on old home cases. Copy and proof of equality run in one transaction.

## Boundaries

`rust/bin/dl-central-migrate/**` and `rust/Cargo.lock`. No migration, no writers or readers of the new tables, no run on the live database. The old tables are only read, so today's programs keep working unchanged.

## Acceptance

- Every pair equal in both directions over all copied columns, otherwise rollback and non-zero exit.
- A second run changes 0 rows; a run after changes and deletions in the old tables reaches equality again.
- Dry run and aborted runs leave nothing behind. The way back removes the copies and nothing of another server.

## Blocker found: the live run stops today

`core.user_tags.set_at` allows an empty value, `core.guild_user_tags.set_at` does not. Live there are 2 such rows (31 December 2026). The tool names the column and the count and ends without a change, in the dry run as well. Filling in a time would be a made-up value.

Needed in `dl-central-db`, outside this package:

```sql
ALTER TABLE core.guild_user_tags ALTER COLUMN set_at DROP NOT NULL;
ALTER TABLE core.guild_user_mod_tags ALTER COLUMN set_at DROP NOT NULL;
```

The second table has the same difference but no affected row (0 rows today). The tool reads the rule from the catalog and works after that migration without a code change; a test covers this.

## When to run it

Not now. Do the real run directly before the step that switches the writers (S4), with the bot stopped, and only dry runs before.

- Old rows disappear in normal operation: `dl-voice/src/status.rs` replaces the voice watch in every cycle, `dl-central-db/src/brain_usage.rs` drops old days, `tempvoice/store.rs` and `tags.rs` delete bans, presets and tags. Nothing but a person's erasure removes the copies, so they would be kept longer than the originals, including who sits in which voice channel.
- S4 repeats the copy with the bot stopped anyway, and nobody reads the new tables before that.

If it is run earlier, every further `--apply` removes what has disappeared in the old tables.

## Differences between old and new

| Difference | Handling |
|---|---|
| `user_tags.set_at`, `user_mod_tags.set_at` empty in the old table | stops the run, see above |
| `user_mod_tags.set_by` required in the old, optional in the new table | copied unchanged |
| `rename_global_state.id` has no counterpart | not copied, named in every output; more than one old row stops the run |
| `deadlock_voice_watch.guild_id` optional in the old, required in the new table | own value copied; empty or zero stops the run |
| own `guild_id` empty, zero or negative in router feedback, tickets, poll | stops the run |
| undeclared, missing or differently typed column, unknown trigger on a target | stops the run |

- **Time columns.** `timestamptz` with the same precision on both sides, copied inside the server and named in every insert, so no `now()` default applies. No trigger touches them. `updated_at` keeps the old value.
- **Foreign keys and checks.** The 20 new tables have no foreign key. Their checks equal those of the old tables, plus `guild_id > 0`, which the run tests beforehand. Any other violation rolls the run back and names only code, table and rule, never the row.

All obstacles are collected before the first write and reported together. Column names, types and required values come from the catalog at run time.

## Decisions

- **Snapshot.** One `REPEATABLE READ` transaction for checks, copy, fill and proof. Writers of the old tables are not blocked. If a row of the filled tables changes in between, the transaction is repeated with a fresh snapshot, three attempts at most.
- **Erasure.** A second connection holds the lock that `delete_user_data` and `forget_user` take first (`lock_raw_event_retention_erasure`), taken before the snapshot. An erasure before the run is finished first; one during the run waits and then deletes the copies too. The tests here prove the order of the locks with a hand-written deletion; that `delete_user_data` covers the new tables is proven in package P1b, whose code is live.
- **Lock order.** All three holders of that lock (`privacy.rs`, `concierge.rs`, `journey.rs`) take it as the first statement, so no cycle with the row locks here. `lock_timeout` 5 s, `statement_timeout` 120 s.
- **Router feedback.** The privacy gate on `voice.guild_router_feedback` silently skips people without DMs (3 of 18 live rows). The row is the proof that the person was asked once, so it must be copied. Only for this one statement `session_replication_role` is `replica`. The run stops if an old row belongs to a person blocked in `core.user_privacy` (0 live), and it stops if the table has any other trigger, so nothing else is skipped.
- **Opt-out tables.** `guild_retention_tracking`, `guild_concierge_profiles`, `guild_nudge_state` follow in S4 and are named in the output.
- **Own server.** Router feedback, both beta tables and the voice watch keep the row's server; the voice watch has the column and its writer always sets it. All other tables: home.
- **Foreign rows.** Never deleted by a run. Foreign rows without an old source are counted.
- **Review channel.** Set on all home cases with `review_post` empty, from the same resolver and default as the bot. Cases with `review_post` set belong to the new writer. A second run with another configured channel changes nothing.
- **Voice watch (own choice).** The task names the tables that keep the row's server without this one. Live every row is home, so both readings give the same result.
- **Parents (own choice).** For channel rows only `voice.tempvoice_lanes` counts as parent. `voice.voice_channel_anchors` would match 124 more rename requests but is not the row that caused them, so they stay empty.
- **New dependency.** The crate now depends on `dl-moderation`, so the default review channel exists in one place only.
- **Way back (own choice).** Until S4 nobody else writes home rows into the new tables, so all of them go, also copies whose source is gone or changed. Foreign rows go only if equal to an old row. A fill value is reset where it equals the parent's server; if the parent is gone it stays and is counted. A review channel is reset where it equals the configured one.
- **Limit.** From S9 on neither `--apply` nor `--undo` may run: the old tables are stale then.

## Edge values

| Value | Meaning | Reader |
|---|---|---|
| `guild_id` empty on the nine tables | no parent row known; today always home | purge of another server never matches it |
| parent `guild_id` empty or zero | not taken over, child stays empty | as above |
| `review_channel_id` empty | foreign case or case of the new writer | none yet |
| configured review channel 0 | run refused | `run` |

Left empty after a run, from live counts: 2 of 38 `voice_feedback_responses`, 18,714 of 18,715 `rename_requests`, 172 of 172 `voice_mate_ratings`, 1 of 1 `tempvoice_lane_tag_filter`. Their voice channels no longer exist in `voice.tempvoice_lanes`. `survey_waves`, `claimed_threads` and `notification_log` have no parent table; all three are empty live.

## Deploy notes

The binary is not part of today's release list (`dl-bot dl-web dl-ai-gateway dl-central-migrate`); the release that carries S4 has to include `guild_backfill`. Order: migration for `set_at`, dry run, stop the bot, `--apply`, start the new release.

```
sudo -n /bin/sh -c 'exec /opt/deadlock/bots/current/dl-infisical-env --token-pipe --child-no-new-privileges --config /etc/deadlock-turniere/infisical-launcher.json --uid 1000 --gid 1000 -- <release>/guild_backfill --dry-run --config /home/nathanael/.config/deadlock-bots/bot.toml < /home/nathanael/.config/infisical-tokens/infisical-token-bots'
```

The database role needs the right to set `session_replication_role`; the live role is a superuser. Even the dry run takes row locks and the erasure lock for its duration. While bots write, `--check` between a run and S4 shows the drift since that run and ends with a non-zero exit; that is expected.

## Checks

- `cargo fmt --check -p dl-central-migrate`: clean.
- `cargo-slot clippy -p dl-central-migrate --all-targets -- -D warnings`: exit 0.
- `test-db-run ... cargo-slot test -p dl-central-migrate -- --include-ignored`: 6 + 5 + 16 passed, 0 failed.
- `cargo-slot test -p dl-central-db --features testing --test guild_scope_queries`: 3 passed (scans the SQL of this crate).
- `cargo-slot test -p dl-discord --test dm_gate_contract`: 3 passed (scans sources).
- `cargo-slot test -p dl-guild-settings -- --include-ignored`: exit 0, 36 passed (scans sources for ids).
- `cargo-slot test -p dl-core -- --include-ignored`: FAILED. `http_client_limits` reports an HTTP client without a connect limit in `bin/dl-bot/src/brain_emoji_sync.rs`. That file is unchanged from `origin/main` and outside this package. Cargo stopped there, so the test binaries after it did not run.
- Duration on 51,000 co-player rows, 18,800 rename requests and 2,200 cases in the throwaway database: dry run and first run 1.6 s, second run 1.2 s with 0 changed rows, check 0.3 s, way back 0.2 s.

Both orders of a concurrent erasure, a writer colliding with the run and an expired lock wait are tested with separate connections. The binary was started through the private file descriptor against a throwaway database. It was not run against the live database.

## Open points

1. `set_at` migration above, before the first live dry run can pass.
2. S4 adds the three opt-out tables and the binary to the release list.
3. Live, one row in `activity.text_stats` and one in `bot.onboarding_pending_verify` belong to a person who opted out in `core.user_privacy`. The text row was updated after the opt-out entry, the other one before it. The run copies them as they are. They should be removed and their cause found before the real run.
4. The red `http_client_limits` test on `main`.
