# Package B: gateway watchdog, mail alert, migration version

Branch `fix/gateway-unstick-watchdog`, contains package A (`91ff4338a`).

## Behaviour

- Health is the last acknowledged heartbeat of both Discord clients (main and voice worker). A client that never reaches READY counts as unhealthy from process start.
- 10 minutes unhealthy: one mail. 60 minutes unhealthy, counted per process: exit code 75 through the existing `MasterAction::Restart` path, with a hard exit 60 seconds later if the orderly stop hangs.
- Recovery after an alert: one mail with the duration.
- The open outage is one row in the existing `bot.kv_store` (namespace `gateway_watchdog`, key `outage`), so restarts neither repeat the alert nor lose the recovery mail. No new migration.
- A failed mail is retried every 60 seconds.
- All waits and limits come from `[gateway_watchdog]` in `bot.toml`. Defaults: heartbeat probe 5 s, outage store 10 s, SMTP step 20 s, whole mail 60 s, orderly stop 60 s.

## Proof

- Simulated time: 10 and 60 minutes, one alert and one recovery across three restarts (reported duration 183 minutes, so each process waits its own full hour and there is no exit loop), crash loop, mail retry, hanging store.
- Real serenity client against a loopback gateway: frozen gateway and gateway that never sends READY.
- Real mail: one test mail sent on 2026-12-14 at 23:38 with `gateway-watchdog-test-mail` to the default recipient. The server accepted it; arrival in the inbox is not confirmed.
- Restart through the unit wrapper: journal 2026-12-13 06:11:36 shows a non-zero bot exit, launcher status 1, and systemd starting the unit again at 06:12:06.

## Deploy

- `bot.toml`: no change needed, defaults are in code. Do not add `[gateway_watchdog]` before every binary reading this file runs the new release; older ones reject unknown fields.
- Secret: `INFISICAL_SMTP_PASSWORD` lies in the same Infisical project, environment and path the root launcher already reads, and the launcher hands all secrets over on FD3. No launcher change expected. This is inferred from the matching project; the live test mail proves it.
- Run the migrator: `20261214150000_moderation_scam_image_hashes` is pending in production.
- Live proof: run the unit's `ExecStart` command as root with `gateway-watchdog-test-mail` appended to the `dl-bot` arguments. It runs before the single-instance lock and does not touch the running bot.

## Duplicate migration version 20261212150000

The unapplied scam image hash migration moved to `20261214150000`, content unchanged. The applied router migration is untouched. No production write; production was read once and holds only `router automove feedback` under that version.

No test was added: `migrationsversionen_sind_eindeutig` in `dl-central-db` has covered this since 2026-07-16. It is red on `origin/main` f076b5335 and green here.

1. Mechanism: two files share one version, and sqlx fails with a duplicate key on `_sqlx_migrations_pkey`. Every fresh database and the next production migration break.
2. Why possible: the files were committed two minutes apart on separate branches (`4c935526d` 15:23, `78347aa9e` 15:25 on 2026-12-12). Git merges different file names without a conflict. The guardrail hook R9 compares only with files in the same directory at write time. The branch of PR #486 never took in the router commit that had reached main.
3. Why unnoticed: the verification list of PR #486 names `cargo test` for `dl-ai` and `dl-moderation` only, and `cargo check` for `dl-central-db`. The repository has no CI workflow. Nothing ran the existing test on the merged state.
4. Same pattern elsewhere: no duplicate versions on `origin/main` of Twitch-Bot, Steam-Bot and Brain. A second `dl-central-db` test is red on main for the same reason: `role_deadlock_is_named_only_inside_the_role_guard` reports `20261209120000_clip_studio_rebuild.sql` (expected 0, found 2). Not fixed here.

Open cause: nothing enforces the `dl-central-db` file tests on the merge result. Recommended owner is the merge gate in `claude-config`. Whether `gate-review` checks the merged tree was not examined.

## Sibling check, report only

- Twitch-Bot `tb-discord-hub/src/gateway/runner.rs`: connect has a timeout, but a connection without HELLO has no read timeout and `write.send` has none. No alert or exit was found on the health flag.
- Steam-Bot `steam-core/src/steam/supervisor.rs`: login timeout and restart exist. After `gc_reconnect_max_attempts` it stays degraded without a mail.

## Choices made by the worker

- `bot.kv_store` instead of a new table.
- If the database fails, memory wins: a duplicate mail is preferred over silence.
- If store and mailer both hang, the restart can slip by about 100 seconds.
- No recovery mail if the alert never went out.
- A new outage before the recovery mail is delivered counts as the same outage.
- The new settings are classified as `protected` in the settings catalog.

## Checks on the combined state (package A merged)

- Tests with the test database, without any local rename, for dl-bot, dl-core, dl-central-db, dl-moderation, dl-discord and dl-voice: 1374 passed, 52 ignored, 1 failed. The failure is the `clip_studio_rebuild` guard test named above, already red on main.
- Watchdog tests including ignored ones: all passed.
- Workspace build: passed without `dl-knowledge`, which needs OpenSSL headers missing on this host.
- Clippy `-D warnings` for dl-bot, dl-core, dl-discord and dl-voice: passed with `result_large_err` and `needless_range_loop` allowed. Without that it is red on existing code: `dl-discord/src/gateway.rs:995`, `dl-community/src/team_applications.rs:985` and `:1163`, `serversync/rang_guide_publish.rs:1255`.
- `cargo fmt --check`: red in 21 files, none changed by this branch.
