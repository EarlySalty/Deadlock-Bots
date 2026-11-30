# AC 33 rollback rehearsal (2026-11-30)

Setup: detached worktree on origin/main 862b5c98, plus the three branch migrations copied uncommitted
(20261130120000_coaching_rework, 20261130130000_coaching_request_cycle, 20261130140000_coaching_close_cleanup).
Throwaway DB via `test-db-run deadlock_test`. No live Discord, no production DB.

## Results

| Check | Result |
|---|---|
| origin/main coaching suite on new schema (`cargo-slot test -p dl-community --features testing coaching -- --include-ignored`) | 49 passed, 0 failed |
| Same plus rehearsal test `rollback_alter_bot_auf_neuem_schema_postet_offene_karten_erst_nach_reset` | 50 passed, 0 failed |
| `cargo-slot check -p dl-bot` on origin/main | exit 0 |
| New schema really applied | the test seeds `card_channel_id`, `card_message_id`, `is_legacy`, `legacy_migrated_at`, `deadline_start_at`, `cycle`, `thread_id`, `claimed_at`; that INSERT only works with the new migrations |

Schema compatibility: all new columns are nullable or `NOT NULL DEFAULT`, new tables are not written by the old
code. The old `query!` macros use the committed `.sqlx` offline cache, so new columns do not affect compiling.
The only `SELECT *` on coaching tables is in privacy.rs and goes through `to_jsonb`, so extra columns are harmless.
The old privacy deletion does not know `coaching.coach_onboarding` or `coaching.suggestion_log` (the latter
cascades with its request). The new bot exports and deletes both by `coach_discord_id` (privacy.rs `USER_TABLES`,
registry rows in migration `20261130150000_coaching_privacy_registry.sql`), so the gap only exists while rolled back.

## What the old bot does (origin/main, rust/crates/dl-community/src/coaching_requests.rs)

The old bot has no startup or scan path that posts cards. `spawn` (3225-3279) runs only the survey poll and the
voice listener. `analyze_pending` (1790) is not spawned. Cards only get posted through the website notification
loop: `coaching.rs:338-397 process_notifications` (every 60 s), then `post_request_created_notification`
(1652), then `post_request_to_channel` (1410), which always posts to `REQUEST_CHANNEL_ID` 1461682293105229979 (40).
The website (origin/main `builds/backend-rust/src/routes/platform.rs:1037-1047`) delivers `request_created` only
for rows with `website_request_id IS NOT NULL AND notify_discord_at IS NULL AND status IN
('pending','analyzed','open','new')`. The ack (1113-1131) sets `notify_discord_at`. The upsert only skips the post
when `message_id IS NOT NULL` (1600).

- (a) New-flow request (analyzed, `message_id` NULL, card in 1576601921542688828, already acked): nothing
  happens. The new sink acks only after `start_new_request` succeeded (branch coaching_requests.rs:1836-1851), and
  the website branch still writes `notify_discord_at`. A row whose new card post failed stays unacked, and the old
  bot posts it by itself. `refresh_open_request_message` (1325), `open_request_to_all` (1708) and
  `update_request_message_terminal` (1764) return early on `message_id` NULL. No crash, no post, but also no card
  in 💬coaching-chat. Proven by the first half of the test (no send).
- (b) Migrated legacy row (`message_id` set, message deleted): edits target 1461682293105229979 and the deleted
  `message_id`. The glue only logs a warning on non-2xx (`bin/dl-bot/src/modglue.rs:4795-4804`, read from code; the
  mock cannot reach it). No repost, no crash, no loop beyond the existing 60 s survey tick. The test proves the
  edit goes to (1461682293105229979, 4001) and nothing is sent.
- (c) Claimed row (`matched`, `thread_id`, active session): no card, no post. The survey poll
  (`load_survey_sessions` 2215, `process_survey_session` 2276) is purely voice based, with no age or deadline
  rule. It records shared voice and, once `voice_started_at` is set, completes the session on voice end without the
  new 10-minute grace. That is the old behaviour, not a fault. Reconcile (1995) only closes requests whose
  sessions are `completed`/`cancelled` with no active one. New release and silent close write session status
  `aborted` (claim.rs:127/505, completion.rs:170), which the old reconcile ignores. Old claim (2712) and release
  (3004) refuse `matched`. In the thread, `coaching_complete_` works and `coach_cancel_` keeps the same meaning as
  on the branch (7-day ban, branch coaching_requests.rs:3306). `coach_handoff_*` falls through to
  "Unbekannte Aktion." (3176). The test proves row 103 stays `matched` with its session after poll and reconcile.
- `expire_reservations` and `expire_roles` are not wired into the old bot at all. `ensure_panel` at boot edits
  the same panel (`PANEL_KV_KEY`, channel 1494373349944459355 and body are unchanged on the branch), so there is
  no second panel.
- The old `dl-bot` does not run migrations at boot (only `bin/dl-central-migrate` does). An old
  `dl-central-migrate` binary would refuse the unknown applied versions, so it must not be run after the rollback.
- Stale new-channel cards: their `coach_claim_{id}` buttons are still handled by the old bot (prefix `coach_`).
  A click claims the request and posts the "ist jetzt dein Coach" text into 1576601921542688828
  (`send_channel_text(interaction.channel_id)`, 2838). The test proves this. So the new cards must be deleted by
  hand, because the old bot cannot remove them.
- Rows without `website_request_id` (old Discord intake) are never delivered by the website, so no automated
  repost exists for them in the old code. The test proves row 104 stays as it was. The number of such open rows
  in production is unknown here (no prod DB access). They need a manual post.
- `ai_summary`: the repost path writes `''` (1652 passes `String::new()`). Website requests already have `''`,
  so nothing is lost there. A Discord-intake summary would be lost, but those rows are not reposted.

## Rollback procedure (operator, after old bot and old website are deployed)

1. List the new cards and delete them in 🎓coaching-anfragen (Discord UI or one bot-token DELETE per message):
   `SELECT bot_request_id, card_channel_id, card_message_id FROM coaching.requests WHERE card_message_id IS NOT NULL;`
2. Reset the open website requests so the website delivers them again:
   ```sql
   UPDATE coaching.requests
      SET message_id = NULL, channel_id = NULL, notify_discord_at = NULL,
          card_channel_id = NULL, card_message_id = NULL
    WHERE status IN ('pending', 'analyzed')
      AND website_request_id IS NOT NULL
      AND (card_message_id IS NOT NULL OR message_id IS NULL);
   ```
   Within one 60 s notification tick the old bot posts every one of these rows into 1461682293105229979, sets
   `message_id`/`channel_id`, and the website sets `notify_discord_at`. The UPDATE is safe to rerun: after the
   repost, `card_message_id` is NULL and `message_id` is set, so a rerun matches 0 rows (proven in the test).
3. Check: `SELECT bot_request_id FROM coaching.requests WHERE status='analyzed' AND (message_id IS NULL OR
   channel_id IS DISTINCT FROM 1461682293105229979);` must be empty, except for rows without
   `website_request_id`. Post those by hand. A remaining row with a website id usually has an owner with an active
   `coaching.bans` entry: the old upsert returns Err (1523), the item is not acked and is retried every 60 s
   without a card.
4. Reset the channel permissions by hand (SPEC section 8).

Side effect on roll forward: the cleared `card_*` columns make the new bot post fresh cards. The launch step
`delete_old_cards` is already marked done and will not remove the reposted old-channel cards.

## Code change needed on feat/coaching-umbau?

No change needed for safety. The old bot runs on the new schema without crashes, loops or posts to the wrong
channel. Restoring the cards needs the manual SQL step above, which matches SPEC section 8 ("von Hand nötig").
PROOF.md AC 33 can cite this file. The rehearsal test (`coaching_requests.rs:5900` SQL, `:6068` test) lives only in
the separate rehearsal worktree on top of origin/main and is not committed on feat/coaching-umbau.
