# Discord Send Entry-Point & Caller Inventory

## Split Design (`fix/discord-direct-call-timeouts`)

Per the Gate-Manager split after Round 4 of `fix/discord-rest-call-timeout`:

- **This branch (Part A: Bounded direct calls):** Bounds direct, non-retrying Discord REST calls in `dl-discord`, `modglue.rs`, and `master.rs` at `DISCORD_CALL_TIMEOUT_MS` (45 s) or `DISCORD_UPLOAD_TIMEOUT_MS` (300 s for file uploads), adds TCP/TLS `connect_timeout` (`DISCORD_REQUEST_TIMEOUT_MS`, 15 s) to `build_bounded_http`, separates timeouts from HTTP 404 in `open_dm`/`create_text_channel`/`resolve_user` and panel edits (`faq`, `feedback_hub`, `team_applications`, `coaching_requests`), returns `Result` from `InvitePort::guild_invite_codes`, ensures direct callers log errors (`master.rs`, `dl-voice/src/status.rs`, `dl-changelog/src/lib.rs`), and leaves `DiscordPort` broker writes (`send_raw`, `send_gated_dm`, `create_channel`, `create_role`, `create_invite`) and auto-retrying direct sends (`send_raw_public`, `send_raw_public_typed`, `send_raw_dm_public`, `deliver_dm`'s final `send_message`) unchanged from `origin/main` (preserving `39af873c` and avoiding duplicate retries in `coaching.rs`, `team_applications.rs`, and `clip_studio/jobs.rs`).
- **Separate follow-up task (Part B: Broker-supervised & retrying writes):** Tracked in `claude-config/orchestrierung/OFFENE-URSACHEN.md`. Covers the timeout policy for `DiscordPort` write methods and retrying sends pending the user's decision on retry semantics.

## 1. Send & Edit Entry Points in `dl-discord/src/adapter.rs`

| Entry point | Mechanism | Used for |
|---|---|---|
| `send_raw_bounded` / `send_raw_bounded_typed` | `self.rest(...)` (`call_timeout`, 45 s) | Non-retrying direct channel sends (`ChannelSender::send_to_channel`, `ChangelogDiscord::send`, `dispatch.rs::send_channel_panel`, `ConciergeGlue::send_channel_v2`/`send_channel_text`/`reply_to_message`, Brain `reply`, `FaqGlue::post_rich`, `FeedbackGlue::post_rich`) |
| `deliver_requested_reply_dm` | `open_dm_channel` + `self.rest(...)` (`call_timeout`, 45 s) | Brain privacy notice reply DM |
| `send_attachment_public` | `self.rest_upload(...)` (`upload_timeout`, 300 s) | Large attachment uploads (`dl-voice` scrim recording fallback, `dl-changelog` highlight clips) |
| `edit_raw_public` | `self.rest(...)` (`call_timeout`, 45 s) | Direct message edits |
| `edit_rich_message` | `self.with_http(...)` (`call_timeout`, 45 s) | Broker idempotent message edits (`39af873c`) |
| `send_raw`, `send_gated_dm`, `send_raw_public`, `send_raw_public_typed`, `send_raw_dm_public`, `deliver_dm` final send, `create_channel`, `create_role`, `create_invite` | Unchanged from `origin/main` (`39af873c`) | Broker writes & auto-retrying callers (`coaching.rs`, `team_applications.rs`, `clip_studio/jobs.rs`); follow-up Task B tracked in `OFFENE-URSACHEN.md` |
