# Deploy of dl-bot and dl-web

## Layout

- Releases: `/opt/deadlock/bots/releases/<sha>`, symlink `/opt/deadlock/bots/current`, lock `/opt/deadlock/bots/.deploy.lock`.
- `dl-bot`: SYSTEM unit `deadlock-bot-rust.service`. `dl-web`: USER unit `deadlock-web-rust.service`. `dl-ai-gateway`: USER unit.

## Steps

1. Build from a clean checkout of `origin/main`:
   `CARGO_SLOT_DEPLOY=1 cargo-slot build --release --locked -p dl-bot -p dl-web -p dl-ai-gateway -p dl-central-migrate`
2. Stage a copy of the current release with the new binaries: `install-release.sh stage <sha> <previous_sha>` with sudo. Set `source` in the script to your checkout and adjust `release_scope`.
3. Migrate with the staged `dl-central-migrate` before activating:

```bash
sudo -n /bin/sh -c 'exec /opt/deadlock/bots/current/dl-infisical-env --token-pipe --child-no-new-privileges --config /etc/deadlock-turniere/infisical-launcher.json --uid 1000 --gid 1000 -- <dl-central-migrate> --config /home/nathanael/.config/deadlock-bots/bot.toml < /home/nathanael/.config/infisical-tokens/infisical-token-bots'
```

4. `install-release.sh activate <sha> <previous_sha>`
5. `/usr/local/bin/bot-restart dl-bot web ai-gateway`

## Drift in README

README "Deploy" uses `systemctl --user` for the bot unit, which is a system unit. Its installer `rust/bin/dl-bot/examples/install_discord_release.rs` keeps the old `dl-web` and runs no migration.

## This rollout, 2026-12-30 00:25 CET

- Live SHA: `78ebfdbb794e12f63df2603f78d615b13af7e85b`. Rollback target: `f64b56c94ca343bce0c776a34338a0aa879a4f4b`.
- Also carries `bff20df6` (dl-bridges, dl-changelog) from main.
- Migration `20261229180000_dev_access_link_uncertain` applied, success true.
- Gate: ALLOW. First verdict on `257197e0b` (HIGH 0, MEDIUM 0, 4 LOW), carried over to `78ebfdbb` as the same diff.
- Clippy workspace, all targets, `-D warnings`: exit 0. Release build: exit 0.
- DB test run on `78ebfdbb`: no test-db slot within 30 minutes after ALLOW, merged without it. It finished later with exit 0: 1971 passed, 0 failed, 21 ignored (dl-discord, dl-voice, dl-activity, dl-community, dl-bridges, dl-changelog, dl-broker, dl-dashboard, dl-bot).
- Proof: all three processes run the release binaries (hashes match), gateway READY with `guilds=1`, voice worker ready, broker on 127.0.0.1:8770 answers, command sync `failed=0`.
- `member-access` for the dashboard owner, with the home guild id and without a guild id: found, administrator, 15 roles.
- No "foreign guild" warning. Log warnings and errors since the restart also occur before it.
- Foreign-guild behaviour is proven by tests only. The bot was never installed on a second server.

## Open from the review (LOW)

- `rust/bin/dl-bot/src/mcp.rs:661`: unreachable guild lookup and hint.
- `rust/crates/dl-discord/src/dispatcher.rs:550`: test never calls `publish_message` or `publish_message_edit`.
- `rust/bin/dl-bot/src/master.rs:271`: guild count covers all guilds, user count only allowed ones.
- Twin outside the branch: `rust/bin/dl-mcp/src/main.rs:419`.
