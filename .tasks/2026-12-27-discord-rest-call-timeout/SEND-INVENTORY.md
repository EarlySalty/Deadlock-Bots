# Discord Send Entry-Point & Caller Inventory

## Split Design (`fix/discord-direct-call-timeouts`)

Per the Gate-Manager split after Round 4 of `fix/discord-rest-call-timeout`:

- **This branch (Part A: Bounded direct calls):** Bounds direct, non-retrying Discord REST calls in `dl-discord`, `modglue.rs`, and `master.rs` at `DISCORD_CALL_TIMEOUT_MS` (45 s) or `DISCORD_UPLOAD_TIMEOUT_MS` (300 s for file uploads), adds TCP/TLS `connect_timeout` (`DISCORD_REQUEST_TIMEOUT_MS`, 15 s) to `build_bounded_http`, separates timeouts from HTTP 404 in `open_dm`/`create_text_channel`/`resolve_user` and panel edits (`faq`, `feedback_hub`, `team_applications`, `coaching_requests`), returns `Result` from `InvitePort::guild_invite_codes` and `NudgePort::member_role_ids` (`try_member_role_ids_or_fetch`), reports failed `send_channel_panel` calls honestly instead of sending success confirmations, skips interaction fallback retries after a call timeout, ensures direct callers log errors (`master.rs`, `dl-voice/src/status.rs`, `dl-changelog/src/lib.rs`), and leaves `DiscordPort` broker writes (`send_raw`, `send_gated_dm`, `create_channel`, `create_role`, `create_invite`) and auto-retrying / restart-retried non-idempotent POST writes (`send_raw_public`, `send_raw_public_typed`, `send_raw_dm_public`, `deliver_dm` final send, `CoachingReqGlue::create_thread`, `InviteGlue::create_permanent_invite`, `FaqGlue::post_rich`, `FeedbackGlue::post_rich`, `ConciergeGlue::send_channel_v2`) unchanged from `origin/main`.
- **Separate follow-up task (Part B: Broker-supervised & retrying writes):** Tracked in `claude-config/orchestrierung/OFFENE-URSACHEN.md`. Covers the timeout policy for `DiscordPort` write methods and retrying sends/creations pending the user's decision on retry semantics.

## 1. Send & Edit Entry Points in `dl-discord/src/adapter.rs`

| Entry point | Mechanism | Used for |
|---|---|---|
| `send_raw_bounded` / `send_raw_bounded_typed` | `self.rest(...)` (`call_timeout`, 45 s) | Non-retrying direct channel sends (`ChannelSender::send_to_channel`, `ChangelogDiscord::send`, `dispatch.rs::send_channel_panel`, `ConciergeGlue::send_channel_text`/`reply_to_message`, Brain `reply`) |
| `deliver_requested_reply_dm` | `open_dm_channel` + `self.rest(...)` (`call_timeout`, 45 s) | Brain privacy notice and Concierge requested reply DM |
| `send_attachment_public` | `self.rest_upload(...)` (`upload_timeout`, 300 s) | Large attachment uploads (`dl-voice` scrim recording fallback, `dl-changelog` highlight clips) |
| `edit_raw_public` | `self.rest(...)` (`call_timeout`, 45 s) | Direct message edits |
| `edit_rich_message` | `self.with_http(...)` (`call_timeout`, 45 s) | Broker idempotent message edits (`39af873c`) |
| `send_raw`, `send_gated_dm`, `send_raw_public`, `send_raw_public_typed`, `send_raw_dm_public`, `deliver_dm` final send, `create_channel`, `create_role`, `create_invite`, `CoachingReqGlue::create_thread`, `InviteGlue::create_permanent_invite`, `ConciergeGlue::send_channel_v2` | Unchanged from `origin/main` (`39af873c`) | Broker writes & auto-retrying/restart-retried callers (`coaching.rs`, `coaching_requests/deadline_runner.rs`, `team_applications.rs`, `clip_studio/jobs.rs`, startup panels/invites including Paten-Leitfaden/Panel); follow-up Task B tracked in `OFFENE-URSACHEN.md` |

## 2. Integrator Twin Sweep (Round 4 Fixes)

- **Class A (Retried non-idempotent POST writes):** Checked all callers of `ConciergeGlue::{send_channel_v2, send_channel_text, reply_to_message}` in `concierge.rs`. `send_channel_v2` had 3 unwrapped startup panel calls (`ensure_pate_leitfaden` lines 5881/5908, `ensure_pate_panel` line 6016) -> **FIXED** (restored `send_raw_public`). Every caller of `send_channel_text` (line 6629) and `reply_to_message` (lines 6689, 7492) wraps in `CONCIERGE_DISCORD_IO_TIMEOUT` (3 s) and never auto-retries -> **EXEMPT**.
- **Class B (Ignored failure after bounded panel send / fallback on timeout):** Checked both `respond` (line 564) and `send_initial` (line 692) in `dispatch.rs` -> **FIXED** (send failure text when `send_channel_panel` returns `None`, and skip `reply.fallback` in `respond`, `send_followups`, and `send_initial` when error is `DISCORD_CALL_TIMEOUT_MESSAGE`).
- **Class C (REST error mapped to empty role list):** Audited all 4 production `.member_role_ids(` call sites in `dl-voice` (`nudge.rs:223`, `nudge.rs:591`, `tempvoice/interface.rs:2292`, `stats.rs:472`). Only `nudge.rs` performs a negative exemption check (`EXEMPT_ROLE_IDS`) -> **FIXED** (`try_member_role_ids_or_fetch` + `NudgePort::member_role_ids -> Result<Vec<u64>, String>`, fail-closed on `Err`). `tempvoice/interface.rs` (`!contains(&VERIFIED_ROLE_ID)`) and `stats.rs` (rank display) fail closed on empty -> **EXEMPT**.
