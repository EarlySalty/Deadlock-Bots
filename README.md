# Deutsche Deadlock Community Bots

Rust workspace for the Discord bot, the web services and the supporting daemons of the Deutsche Deadlock Community. The workspace lives in `rust/`. The former Python bot (`main_bot.py`, cogs, SQLite) is gone from production; remaining Python files in `scripts/` are helpers and legacy references only.

## What runs where

Units are user units of the host user (`systemctl --user`, unit files under `~/.config/systemd/user/`). This repo has no system-level units of its own. Verify with `systemctl --user status <unit>` before relying on this table.

| Unit | Binary | Role |
|---|---|---|
| `deadlock-bot-rust.service` | `dl-bot` | Discord bot, started through the `dl-infisical-env` launcher from `/opt/deadlock/bots/current` |
| `deadlock-web-rust.service` | `dl-web` | Web services (dashboard, public stats, tierlist, changelog, master broker) |
| `dl-ai-gateway.service` | `dl-ai-gateway` | Central AI provider gateway for the bots |
| `dl-ai-provider-check.timer` | `dl-ai-gateway --check-providers` | Fails, and so alerts through `unit-failure-notify@`, when a provider had no success in 24 hours; install and enable it in `~/.config/systemd/user` by hand |
| `dl-community-points-sync.timer` | `dl-community-points-sync` | Community points sync |
| `dl-insights-sync.timer` | `dl-insights-sync` | Discord insights sync |
| `dl-repostats.timer` | `dl-repostats` | Repository statistics |
| `dl-verbinder.timer`, `dl-verbinder-summary.timer`, `dl-verbinder-auswertung.timer` | `dl-verbinder` | Verbinder reporting |

Local listeners on `127.0.0.1` are set under `[services]` in `~/.config/deadlock-bots/bot.toml` (keys `dashboard_port`, `public_stats_port`, `master_broker_port`, `tierlist_public_port`, `changelog_port`) and the MCP connector port under `[runtime.start]` (`mcp_port`) in the same file. Caddy on the public host proxies the public routes to these ports; the routes are defined in `~/repos/Caddy/hosts/v50671/Caddyfile`, not in this repo.

Configuration lives in `~/.config/deadlock-bots/*.toml`. `dl-bot` and `dl-web` are started with `bot.toml` (`service/systemd/deadlock-bot-rust.service.d/20-release.conf:5`, `service/systemd/deadlock-web-rust.service.d/20-release.conf:5`), `dl-ai-gateway` with `dl-ai-gateway.toml` (`service/systemd/dl-ai-gateway.service:10`). The `agent-dash` CLI reads `web.toml` unless `--config` is given (`rust/bin/dl-web/src/bin/agent-dash.rs:49`). Example files are in `config/`. Secrets come from Infisical through the launcher; there are no `.env` files.

## Build

```bash
cd rust
cargo build --release --bin dl-bot --bin dl-web --bin dl-ai-gateway --bin agent-dash
```

Follow `/home/nathanael/Documents/claude-config/machines/v50671/RUST-BUILDS.md` for the shared sccache, slot and artifact rules. Do not start competing release builds.

## Deploy

`scripts/deploy.sh` is the only way to deploy. Run it from a clean checkout at `origin/main`:

```bash
scripts/deploy.sh                      # dl-bot, dl-web, dl-ai-gateway
scripts/deploy.sh dl-web               # only the named binaries
```

It builds through `deploy-release`, so a newer deploy that covers the same binaries replaces a waiting or building one, also from another checkout. It copies the live release to a new folder under `/opt/deadlock/bots/releases`, puts in the rebuilt binaries (plus `assets` with `dl-bot`, `service/static` and `assets/visual-brain.json` with `dl-web`, the gateway config with `dl-ai-gateway`), switches `/opt/deadlock/bots/current`, restarts the affected units and checks their health. An unhealthy release is switched back. `BUILD-PROVENANCE.toml` records the commit of every release.

Exit code 81 means replaced: a newer deploy contains this commit, nothing was installed or restarted here.

The script never runs migrations. If `rust/crates/dl-central-db/migrations` changed since the live release, it stops; apply them with `dl-central-migrate` first and rerun with `--migrations-applied`.

## Check that it is live

```bash
readlink -f /opt/deadlock/bots/current
systemctl --user is-active deadlock-bot-rust.service deadlock-web-rust.service dl-ai-gateway.service
ss -ltn | grep -E ':(8766|8768|8770|8771|8899)\b'
curl -s -o /dev/null -w '%{http_code}\n' http://127.0.0.1:8768/
```

The live release folder is named after the deployed `origin/main` SHA, with a number appended when that SHA was released before.

## Features and operations (October 2026)

- Global DM opt-out: the `core.dm_optout` table in the central Postgres DB holds opted-out users. Only DMs with the `DmIntent::Proactive` intent are checked against it; replies, moderation, security, cleanup and internal DMs bypass the gate. Lookups go through `core.dm_suppression_lookup`, which needs the keyed suppression policy: dl-bot loads `CCS_DM_SUPPRESSION_KEYS` from the private Infisical snapshot and registers its active and lookup key versions through `core.dm_suppression_register_keys` once before the DM gate is linked (`start_suppression_authority`), then re-registers every 60 seconds. A failed startup registration is logged as an error. Until that registration succeeds, and without a database pool, proactive DMs are refused (`GateUnavailable`). Code: `rust/crates/dl-discord/src/dm_gate.rs`, `rust/crates/dl-central-db/src/dm_optout.rs`.
- Paten program: the onboarding offer and the Paten panel. Channel IDs are set in `runtime.community` (`concierge_pate_panel_channel_id`, `concierge_pate_help_channel_id`).
- Rank panel (`deadlock-rang`): published by `rust/bin/dl-bot/src/serversync/rang_guide_publish.rs` through `POST /serversync/rang-guide-apply` (requires `confirm`). Restore after an overwrite: clear the stored `rang_guide_payload_hash` serversync value, then call the apply endpoint again.
- Scrim lobby automation runs on the Steam-Bot side in its own repository; this repo does not contain it.
- Agent dashboard access: `dl-web` serves `/agent-login` and redirects redeemed links using `TARGETS` in `rust/crates/dl-dashboard/src/agent_access/mod.rs`. The reverse proxy must set and overwrite `X-DDC-Client-IP` with the client's remote address on every proxied request so client-supplied values cannot bypass the allowlist.

  | Target | URL path | Owning service | Source | Live check |
  |---|---|---|---|---|
  | `twitch` | `https://deutsche-deadlock-community.de/twitch/dashboard` | `twitch` (`tb-dashboard-api`) | `Deadlock-Twitch-Bot`: `DEFAULT_POST_LOGIN_PATH` in `rust/crates/tb-dashboard-api/src/auth/oauth_login.rs`, `CANONICAL_DASHBOARD` in `rust/crates/tb-dashboard-api/src/handlers/admin_spa.rs`, route `/twitch/dashboard` in `rust/crates/tb-dashboard-api/src/lib.rs` | `curl -sS -o /dev/null -w '%{http_code} %{redirect_url}\n' https://deutsche-deadlock-community.de/twitch/dashboard` (`303` to `/twitch/auth/login?next=%2Ftwitch%2Fdashboard`; unknown `/twitch/...` returns `404`) |
  | `twitch-admin` | `https://admin.deutsche-deadlock-community.de/twitch/admin` | `twitch` (`tb-dashboard-api`) | `Deadlock-Twitch-Bot`: route `/twitch/admin` (`admin_spa::admin_index_handler`) in `rust/crates/tb-dashboard-api/src/lib.rs`, `ADMIN_FALLBACK_PATH` in `rust/crates/tb-dashboard-api/src/auth/discord_admin_login.rs` | `curl -sS -o /dev/null -w '%{http_code} %{redirect_url}\n' https://admin.deutsche-deadlock-community.de/twitch/admin` (`302` to `/twitch/auth/discord/login`) |
  | `discord-admin` | `https://admin.deutsche-deadlock-community.de/admin` | `discord-admin` (`dl-web`) | `Deadlock-Bots`: route `/admin` (`index`) in `rust/crates/dl-dashboard/src/web.rs` | `curl -sS -o /dev/null -w '%{http_code} %{redirect_url}\n' https://admin.deutsche-deadlock-community.de/admin` (`302` to `/auth/discord/login?next=%2Fadmin`) |
  | `tierlist` | `https://deutsche-deadlock-community.de/builds/` | `tierlist` (`dl-tierlist` API in `dl-web`, frontend in `Website`) | `Website`: `base: '/builds/'` in `dl-tierlist/vite.config.js`; `Deadlock-Bots`: `router` in `rust/crates/dl-tierlist/src/lib.rs` | `curl -sS -o /dev/null -w '%{http_code}\n' https://deutsche-deadlock-community.de/builds/` (`200`) |
  | `turniere` | `https://deutsche-deadlock-community.de/turnier` | `turniere` (`Deadlock-Turniere`) | `Deadlock-Turniere`: `base: '/turnier/'` in `frontend/vite.config.ts`, `BrowserRouter basename="/turnier"` in `frontend/src/main.tsx` | `curl -sS -o /dev/null -w '%{http_code}\n' https://deutsche-deadlock-community.de/turnier` (`200`) |
  | `website` | `https://deutsche-deadlock-community.de/coaching/` | `website` (`dl-coaching` in `Website`) | `Website`: `base: '/coaching/'` in `dl-coaching/vite.config.ts`, `dl-coaching/src/main.tsx` | `curl -sS -o /dev/null -w '%{http_code}\n' https://deutsche-deadlock-community.de/coaching/` (`200`) |

## Documentation

- `AGENTS.md`: token storage boundary, read first for any auth or access work.
- `docs/token-storage-db.md`: token and credential storage rules.
- `docs/` (not `docs/_archive/`): feature and operations notes. Files with a `historical` header describe past states only.
- `rust/docs/`: rewrite plan, central DB architecture and ADRs. Audits and plans are dated and marked historical where superseded.

<!-- DDC-LINK-START -->

## Deutsche Deadlock Community

Dieser Bot ist Teil der **[Deutschen Deadlock Community](https://deutsche-deadlock-community.de/)** — Master-Bot der Deutschen Deadlock Community.

- 🌐 Website: [deutsche-deadlock-community.de](https://deutsche-deadlock-community.de/)
- 💬 Discord: [discord.gg/PhkP3WgY7w](https://discord.gg/PhkP3WgY7w)
- 🎮 [Helden-Übersicht auf Deutsch](https://deutsche-deadlock-community.de/helden/) · [Anfänger-Guide](https://deutsche-deadlock-community.de/guides/anfaenger/)

<!-- DDC-LINK-END -->
