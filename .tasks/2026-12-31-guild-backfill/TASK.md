# Backfill of the per-server tables (package P2c, step S2)

## Goal

`rust/bin/dl-central-migrate/src/bin/guild_backfill.rs` copies the home rows of 20 old person tables into the new per-server tables, fills `guild_id` on the nine row-id tables from the parent row, and sets `review_channel_id` on old home cases. Copy and proof of equality run in one transaction.

## Boundaries

`rust/bin/dl-central-migrate/**` and `rust/Cargo.lock`. No migration, no writers or readers of the new tables, no run on the live database. The old tables are only read, so today's programs keep working unchanged.

## Acceptance

- Every pair equal in both directions over all copied columns, otherwise rollback and non-zero exit. Old to new covers every row; new to old covers all home rows and every row of another server that this tool wrote.
- A second run changes 0 rows; a run after changes and deletions in the old tables reaches equality again.
- Dry run and aborted runs leave nothing behind. The way back removes exactly what the tool wrote, or changes nothing and exits non-zero.

## Blocker found: the live run stops today

`core.user_tags.set_at` allows an empty value, `core.guild_user_tags.set_at` does not. Live there are 2 such rows (31 December 2026). The tool names the column and the count and ends without a change, in the dry run as well. Filling in a time would be a made-up value.

The migration comes from the parallel package P1d (decided by the orchestrator) and is not part of this branch. What this tool needs from it:

```sql
ALTER TABLE core.guild_user_tags ALTER COLUMN set_at DROP NOT NULL;
ALTER TABLE core.guild_user_mod_tags ALTER COLUMN set_at DROP NOT NULL;
```

The second table has the same difference but no affected row (0 rows today). The tool reads the rule from the catalog and works after that migration without a code change; a test covers this. The tests set the column rule they need themselves, so they stay valid before and after that migration.

## When to run it

Decided by the orchestrator: not now. The real run is done directly before the step that switches the writers (S4), with the bot stopped. Only dry runs come before it.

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
- **Router feedback.** The privacy gate on `voice.guild_router_feedback` silently skips people without DMs (3 of 18 live rows). The row is the proof that the person was asked once, so it must be copied. Only for this one statement `session_replication_role` is `replica`. The run stops if an old row belongs to a person blocked in `core.user_privacy` (0 live), and it stops if the table has any other trigger, so nothing else is skipped. The other pairs do not stop for such persons; every line prints `gesperrte_personen` and the summary warns with the total (own choice: a stop would make the whole step wait for one person's row).
- **Opt-out tables.** `guild_retention_tracking`, `guild_concierge_profiles`, `guild_nudge_state` follow in S4 and are named in the output.
- **Origin (own choice).** The tool recognises its own work by a record instead of by comparing values. `bot.kv_store`, namespace `guild_backfill`, written in the same transaction:
  - key `runs`: the transaction ids of all runs that changed something. A row in the 20 new tables belongs to the tool if its `xmin` is one of them. No person id is stored, so an erasure has nothing to clean here.
  - one key per filled table: row id and the value set. Row ids are needed because today's programs keep updating other columns of these rows, which changes `xmin`. `survey_responses` has no id of its own, only wave and person; there the wave is stored and `xmin` decides.
  - A second run without changes writes no record. The way back deletes the record.
  - `xmin` survives `VACUUM (FREEZE)` and `VACUUM FULL` (tested). After a table rewrite or a restore from a dump the rows no longer count as the tool's; `--undo` then stops because of home rows of unknown origin and deletes nothing (tested with a rewrite).
- **Own server.** Router feedback, both beta tables and the voice watch keep the row's server; the voice watch has the column and its writer always sets it. All other tables: home.
- **Foreign rows.** A row of another server is changed or deleted only if the tool wrote it; then it follows its source. A row somebody else wrote is never touched. If it has the same key as an old row but other values, the run cannot reach equality and rolls back. Foreign rows of others without an old source are counted.
- **Home rows of other writers (own choice).** If a run would have to change or delete a home row it did not write, it stops and names table and count. `--replace-home` (with `--dry-run` or `--apply`) allows it. The first copy at S4 needs no flag; a repeated S4 after a revert does.
- **Review channel.** Set on all home cases with `review_post` empty, from the same resolver and default as the bot. Cases with `review_post` set belong to the new writer. A second run with another configured channel changes nothing. Those cards were posted in the channel of their time, so a later change of the configuration must not rewrite them.
- **Voice watch (own choice).** The task names the tables that keep the row's server without this one. Live every row is home, so both readings give the same result.
- **Parents (confirmed by the orchestrator).** For channel rows only `voice.tempvoice_lanes` counts as parent, because the brief says parent row. Other tables could prove the server without being the parent, see "Left empty". Values already filled by the tool follow a parent that changes its server. A value set by someone else is left as it is and counted as `anders_gesetzt`; it does not stop the run.
- **New dependency.** The crate now depends on `dl-moderation`, so the default review channel exists in one place only.
- **Way back.** Deletes the rows and resets the values named in the record, independent of today's source rows, parents and configured channel. It stops without a change if a home row in the new tables comes from another program. If a recorded value cannot be removed safely (case already taken over by the new writer, survey answer changed since), everything is rolled back and the exit code is non-zero.
- **Limit.** `--undo` ends with S4: from then on the bot writes the new tables, from S5 it reads them. The tool enforces this through the home rows of other origin. Between S4 going live and the first write of the bot nothing is lost, because the old tables are still complete and read. From S9 on `--apply` must not run either, because the old tables are stale; it stops as soon as one home row of the bot differs. `--replace-home` is forbidden from S9 on.

## Edge values

| Value | Meaning | Reader |
|---|---|---|
| `guild_id` empty on the nine tables | no parent row known; today always home | purge of another server never matches it |
| parent `guild_id` empty or zero | not taken over, child stays empty | as above |
| `review_channel_id` empty | foreign case or case of the new writer | none yet |
| configured review channel 0 | run refused | `run` |

## Left empty after a run

Live counts, 31 December 2026. For each of the nine tables, every table with the same id and a server was looked at.

| Table | Rows | Empty after the run | Provable through another table |
|---|---|---|---|
| `activity.voice_feedback_responses` | 38 | 2 | none, request missing or without server |
| `activity.voice_mate_ratings` | 172 | 172 | 161 through `activity.voice_session_log`, the other 11 have no channel |
| `voice.rename_requests` | 18,715 | 18,714 | 17,391 through `activity.voice_session_log`; 124 through `voice.voice_channel_anchors` |
| `voice.tempvoice_lane_tag_filter` | 1 | 1 | none |
| `bot.faq_chat_messages` | 44 | 0 | not needed |
| `bot.survey_waves`, `bot.claimed_threads`, `bot.notification_log` | 0 | 0 | no parent table |
| `bot.survey_responses` | 0 | 0 | parent `bot.survey_waves` is empty |

No channel in the session log belongs to more than one server. The log is evidence, not the parent row. Decided by the orchestrator: rows without a parent row keep an empty `guild_id`, the log is not used as a second source. All of them are home rows today, and the purge of another server never matches an empty value.

## Deploy notes

`scripts/deploy.sh` builds `dl-bot dl-web dl-ai-gateway` by default and refuses every binary that is not already in the live release. `guild_backfill` is not in it, so the script cannot bring it there the first time. The script also switches the release and restarts the bot in one go, without a stop in which `--apply` could run. The integrator has to build and place the binary separately before S4. Order: migration for `set_at`, dry run, stop the bot, `--apply`, start the new release.

```
sudo -n /bin/sh -c 'exec /opt/deadlock/bots/current/dl-infisical-env --token-pipe --child-no-new-privileges --config /etc/deadlock-turniere/infisical-launcher.json --uid 1000 --gid 1000 -- <release>/guild_backfill --dry-run --config /home/nathanael/.config/deadlock-bots/bot.toml < /home/nathanael/.config/infisical-tokens/infisical-token-bots'
```

The database role needs the right to set `session_replication_role`; the live role is a superuser. Even the dry run takes row locks and the erasure lock for its duration. While bots write, `--check` between a run and S4 shows the drift since that run and ends with a non-zero exit; that is expected.

## Checks

Run on 31 December 2026 with the current `origin/main` merged in.

- `cargo fmt --check -p dl-central-migrate`: clean.
- `cargo-slot clippy -p dl-central-migrate --all-targets -- -D warnings`: exit 0.
- `test-db-run ... cargo-slot test -p dl-central-migrate -- --include-ignored`: 6 + 5 + 26 passed, 0 failed.
- The tests for the review findings and the reviewer's own probes were run against 699d40a70 as well: `SWEEP.md` class 9.
- Five deliberate defects in the code, each caught by at least one test: `SWEEP.md` class 5 (run at 0565e6a05, the code has not changed since).
- `cargo-slot test -p dl-central-db --features testing`, tests `guild_scope_queries`, `migrationsversionen_eindeutig`, `migration_grants_guarded`: 8 passed, 1 FAILED. `abfragen_auf_servertabellen_nennen_den_server` reports one query in `bin/dl-bot/src/scrimglue.rs`. The same test fails with the same single line on a clean checkout of `origin/main` 1def4485f; no statement of this package is reported. The scan sees only literals with a table name, here the two statements in `cases_step`. The statements for the 20 pairs and 9 fills get their table names from `tables.rs` and are covered only by the tests here.
- `cargo-slot test -p dl-discord --test dm_gate_contract -- --include-ignored`: 3 passed (scans sources).
- `cargo-slot test -p dl-guild-settings -- --include-ignored`: exit 0 (scans sources for ids).
- `cargo-slot test -p dl-core -- --include-ignored`: exit 0. `http_client_limits`, red in an earlier run, is green since the fix on `main`.
- Duration on 51,000 co-player rows, 18,800 rename requests and 2,200 cases in the throwaway database: dry run 3.7 s, first run 3.2 s, second run 2.2 s with 0 changed rows, check 0.8 s, way back 0.7 s.

Both orders of a concurrent erasure, a writer colliding with the run and an expired lock wait are tested with separate connections. The binary was started through the private file descriptor against a throwaway database. It was not run against the live database.

## Open points

1. The `set_at` migration from package P1d has to be live before the first live dry run can pass.
2. S4 adds the three opt-out tables. The binary has to be placed for the real run, see "Deploy notes".
3. Live, one row in `activity.text_stats` and one in `bot.onboarding_pending_verify` belong to a person who opted out in `core.user_privacy`. The text row was updated after the opt-out entry, the other one before it. The run copies them as they are. They should be removed and their cause found before the real run. The dry run shows them under `gesperrte_personen` and in the final warning.
4. `--replace-home` must not be used from S9 on. This is written down here and in the README; the tool does not enforce it.
5. The red `guild_scope_queries` test on `main`, outside this package.

Settled by the orchestrator: time of the real run ("When to run it"), rows without a parent row ("Left empty after a run"), origin of the `set_at` migration ("Blocker found").

## Review of 699d40a70

All 14 findings were confirmed against the code, none refuted. Two parts are kept on purpose, with the reason in `SWEEP.md`: home rows are synchronised to the old tables even if another program wrote them (only with `--replace-home`), and the session log is not used as a parent. Classes, members and result: `SWEEP.md`.
