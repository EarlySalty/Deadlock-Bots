# Discord Send Entry-Point & Caller Inventory

## Split Design (`fix/discord-direct-call-timeouts`)

Per the Gate-Manager split after Round 4 of `fix/discord-rest-call-timeout`:

- **This branch (Part A: Bounded direct calls):** Bounds direct, non-retrying Discord REST calls in `dl-discord`, `modglue.rs`, and `master.rs` at `DISCORD_CALL_TIMEOUT_MS` (45 s) or `DISCORD_UPLOAD_TIMEOUT_MS` (300 s for file uploads), adds TCP/TLS `connect_timeout` (`DISCORD_REQUEST_TIMEOUT_MS`, 15 s) to `build_bounded_http`, separates timeouts from HTTP 404 in `open_dm`/`create_text_channel`/`resolve_user` and panel edits (`faq`, `feedback_hub`, `team_applications`, `coaching_requests`), returns `Result` from `InvitePort::guild_invite_codes`, ensures direct callers log errors (`master.rs`, `dl-voice/src/status.rs`, `dl-changelog/src/lib.rs`), and leaves `DiscordPort` broker writes (`send_raw`, `send_gated_dm`, `create_channel`, `create_role`, `create_invite`) and auto-retrying / restart-retried non-idempotent POST writes (`send_raw_public`, `send_raw_public_typed`, `send_raw_dm_public`, `deliver_dm` final send, `CoachingReqGlue::create_thread`, `InviteGlue::create_permanent_invite`, `FaqGlue::post_rich`, `FeedbackGlue::post_rich`) unchanged from `origin/main`.
- **Separate follow-up task (Part B: Broker-supervised & retrying writes):** Tracked in `claude-config/orchestrierung/OFFENE-URSACHEN.md`. Covers the timeout policy for `DiscordPort` write methods and retrying sends/creations pending the user's decision on retry semantics.

## 1. Send & Edit Entry Points in `dl-discord/src/adapter.rs`

| Entry point | Mechanism | Used for |
|---|---|---|
| `send_raw_bounded` / `send_raw_bounded_typed` | `self.rest(...)` (`call_timeout`, 45 s) | Non-retrying direct channel sends (`ChannelSender::send_to_channel`, `ChangelogDiscord::send`, `dispatch.rs::send_channel_panel`, `ConciergeGlue::send_channel_v2`/`send_channel_text`/`reply_to_message`, Brain `reply`) |
| `deliver_requested_reply_dm` | `open_dm_channel` + `self.rest(...)` (`call_timeout`, 45 s) | Brain privacy notice and Concierge requested reply DM |
| `send_attachment_public` | `self.rest_upload(...)` (`upload_timeout`, 300 s) | Large attachment uploads (`dl-voice` scrim recording fallback, `dl-changelog` highlight clips) |
| `edit_raw_public` | `self.rest(...)` (`call_timeout`, 45 s) | Direct message edits |
| `edit_rich_message` | `self.with_http(...)` (`call_timeout`, 45 s) | Broker idempotent message edits (`39af873c`) |
| `send_raw`, `send_gated_dm`, `send_raw_public`, `send_raw_public_typed`, `send_raw_dm_public`, `deliver_dm` final send, `create_channel`, `create_role`, `create_invite`, `CoachingReqGlue::create_thread`, `InviteGlue::create_permanent_invite` | Unchanged from `origin/main` (`39af873c`) | Broker writes & auto-retrying/restart-retried callers (`coaching.rs`, `coaching_requests/deadline_runner.rs`, `team_applications.rs`, `clip_studio/jobs.rs`, startup panels/invites); follow-up Task B tracked in `OFFENE-URSACHEN.md` |

## 2. Integrator Twin Sweep (Round 2 -> Round 3, Finding #3)

- **Class:** Non-idempotent Discord POST creation or send wrapped in 45 s `.rest(...)` / `send_raw_bounded` whose caller retries across ticks or restarts without idempotency / uncertain-state protection.
- **Search pattern:** `git diff origin/main -- rust/ | grep -E '^\+.*(\.rest\(|send_raw_bounded)'` filtered to non-idempotent POST operations (`send_message`, `create_thread`, `create_invite`, `create_channel`, `create_followup_message`).
- **Members checked (15 total):**
  1. `modglue.rs::CoachingReqGlue::create_thread` (`http.create_thread`) — **FIXED**: restored `self.adapter.http.create_thread(...)` (retried by `coaching_requests/deadline_runner.rs::reconcile_claimed_threads` & `post_reminder_14`).
  2. `modglue.rs::InviteGlue::create_permanent_invite` (`http.create_invite`) — **FIXED**: restored `self.adapter.http.create_invite(...)` (retried on next bot start if KV save is skipped).
  3. `modglue.rs::FaqGlue::post_rich` (`send_raw_bounded`) — **FIXED**: restored `send_raw_public` (consistent with `CoachingReqGlue::post_panel` and `TeamApplicationGlue::post_panel`; retried on next start if KV save is skipped).
  4. `modglue.rs::FeedbackGlue::post_rich` (`send_raw_bounded`) — **FIXED**: restored `send_raw_public` (same panel startup semantics).
  5. `modglue.rs::ConciergeGlue::create_private_channel` (`http.create_channel`) — **EXEMPT**: callers (`concierge.rs:4550`, `concierge.rs:7296`) wrap in 3 s `CONCIERGE_DISCORD_IO_TIMEOUT` and persist `Uncertain` on error/timeout (no auto-retry).
  6. `modglue.rs::FaqGlue::create_faq_channel` (`http.create_channel`) — **EXEMPT**: caller (`faq.rs:1922`) wraps in `FAQ_DISCORD_IO_TIMEOUT` and calls `finish_faq_session_uncertain` (no auto-retry).
  7. `modglue.rs::ConciergeGlue::{send_channel_v2, send_channel_text, reply_to_message}` (`send_raw_bounded`) — **EXEMPT**: callers wrap in 3 s `CONCIERGE_DISCORD_IO_TIMEOUT` (fires before 45 s) and never auto-retry on `Uncertain`.
  8. `modglue.rs::BrainDirectReplyPort::reply` (`send_raw_bounded`) — **EXEMPT**: one-shot direct user reply, no auto-retry.
  9. `modglue.rs::ModGlue::{post_moderation_case, send_warning}` (`http.send_message`) — **EXEMPT**: one-shot moderation event handler, no auto-retry.
  10. `dl-discord/src/adapter.rs::ChannelSender::send_to_channel` (`send_raw_bounded`) — **EXEMPT**: one-shot command/status reply, no auto-retry.
  11. `dl-discord/src/adapter.rs::ChangelogDiscord::send` (`send_raw_bounded_typed`) — **EXEMPT**: one-shot HTTP webhook endpoint handler, no auto-retry.
  12. `dl-discord/src/dispatch.rs::send_channel_panel` (`send_raw_bounded`) — **EXEMPT**: one-shot interaction response, no auto-retry.
  13. `dl-discord/src/dispatch.rs::create_followup` (`http.create_followup_message`) — **EXEMPT**: one-shot interaction reply, no auto-retry.
  14. `dl-discord/src/dm_gate.rs::deliver_requested_reply_dm` (`http.send_message`) — **EXEMPT**: user-requested Brain/Concierge reply DM, no auto-retry (`open_dm_channel`'s `create_private_channel` is idempotent per Discord API).
  15. `dl-discord/src/streamer_voice.rs::create_voice_invite` (`http.create_invite`) — **EXEMPT**: already bounded by `adapter.within_call_limit(...)` in `adapter.rs:1117,1152` on `origin/main` (unchanged behavior).
