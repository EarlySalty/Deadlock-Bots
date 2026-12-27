# Discord Send Entry-Point & Caller Inventory

## Split Design (`fix/discord-direct-call-timeouts`)

Per the Gate-Manager split after Round 4 of `fix/discord-rest-call-timeout`:

- **This branch (Part A: Direct callers):** Bounds every direct (non-broker) Discord REST call in `dl-discord`, `modglue.rs`, and `master.rs` at `DISCORD_CALL_TIMEOUT_MS` (45 s) or `DISCORD_UPLOAD_TIMEOUT_MS` (300 s for file uploads), adds TCP/TLS `connect_timeout` (`DISCORD_REQUEST_TIMEOUT_MS`, 15 s) to `build_bounded_http`, separates timeouts from HTTP 404 in `open_dm`/`create_text_channel`/`resolve_user`, ensures direct callers log errors (`master.rs`, `dl-voice/src/status.rs`, `dl-changelog/src/lib.rs`), and leaves `DiscordPort` broker writes (`send_raw`, `send_gated_dm`, `create_channel`, `create_role`, `create_invite`) unchanged from `origin/main` (preserving `39af873c`).
- **Separate follow-up task (Part B: Broker-supervised writes):** Tracked in `claude-config/orchestrierung/OFFENE-URSACHEN.md`. Covers the timeout policy for `DiscordPort` write methods (`send_channel_message`, `send_channel_reply`, `send_dm`, `send_rich_message`, `create_channel`, `create_role`, `create_invite`, including direct caller `twitch_invites_personal.rs` -> `create_invite`), pending the user's decision on broker retry semantics.

## 1. Send & Edit Entry Points in `dl-discord/src/adapter.rs`

| Entry point | Mechanism | Used for |
|---|---|---|
| `send_raw_public_typed` / `send_raw_public` | `self.rest(...)` (`call_timeout`, 45 s) | All direct channel sends (`ChannelSender::send_to_channel`, `ChangelogDiscord::send`, `dispatch.rs`, `modglue.rs`, `dl-voice`, `dl-bridges`, `dl-community`, `scrimglue.rs`, `clip_studio`, `turnierglue.rs`, `aiglue.rs`, `pugglue`) |
| `send_gated_dm_bounded` / `send_raw_dm_public` | `open_dm` + bounded `gated_dm_slots.acquire()` + `send_raw_public_typed` (`call_timeout`, 45 s) | Direct gated DM sends (`clip_studio/discord.rs:159`) |
| `send_attachment_public` | `self.rest_upload(...)` (`upload_timeout`, 300 s) | Large attachment uploads (`dl-voice` scrim recording fallback, `dl-changelog` highlight clips) |
| `edit_raw_public` | `self.rest(...)` (`call_timeout`, 45 s) | Direct message edits |
| `edit_rich_message` | `self.with_http(...)` (`call_timeout`, 45 s) | Broker idempotent message edits (`39af873c`) |
| `send_raw`, `send_gated_dm`, `create_channel`, `create_role`, `create_invite` | Unchanged from `origin/main` (`39af873c`) | Broker writes; follow-up Task B tracked in `OFFENE-URSACHEN.md` |

## 2. Verified Direct Caller Error Handling

- `rust/bin/dl-bot/src/master.rs`: `send_master_reply` logs `tracing::warn!` on `Err` for all 5 `sender.send_to_channel(...)` calls; control loop continues and `MasterCommand::Restart` still emits `MasterAction::Restart` (unit-tested by `control_loop_continues_and_restarts_when_channel_send_fails`).
- `rust/crates/dl-voice/src/status.rs`: logs `tracing::warn!` on `Err` from `send_to_channel` and continues.
- `rust/crates/dl-changelog/src/lib.rs`: `publish_changelog`, `handle_alert`, `handle_changelog`, `handle_rich`, and `handle_highlights` all log `tracing::warn!` and return HTTP 500 (or 404 on `ChannelNotFound`).
- `rust/bin/dl-bot/src/modglue.rs`: all 59 Discord REST calls go through `DiscordAdapter::rest` / `rest_upload` (except `fetch_all_guild_members` which bounds every page at `discord_call_timeout()`), Concierge startup calls end at `call_timeout` (`concierge_startup_discord_calls_end_at_call_limit`), and `CoachingGlue::coach_members_fetch_fallback` returns empty on later-page timeout (`coach_members_fetch_fallback_returns_empty_on_later_page_timeout`).
