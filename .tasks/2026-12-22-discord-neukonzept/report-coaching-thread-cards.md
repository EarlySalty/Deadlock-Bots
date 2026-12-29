# Coaching thread cards and logo removal

## Result

Every bot post into a coaching thread is a Components V2 card without `content`/`embeds`. The round logo thumbnail is gone from all coaching cards; the banner is unchanged.

| Post | Where | Accent | Buttons |
|---|---|---|---|
| Opening card | `claim.rs` `ensure_thread_for_claimed` | active | release, completed, cancel (same custom_ids) |
| Legacy move notice | `launch.rs` | active | none |
| 14 day reminder | `deadline_runner.rs` | active | same three |
| Completion dashboard | `completion.rs` | done | none |
| Cancel notice | `coaching_requests.rs` `coach_cancel_` | cancelled | none (card only when clicked in the session thread, else plain text as before) |
| 48h expiry notice | `coaching_requests.rs` expiry loop | cancelled | none |

The last two were plain `send_channel_text` posts not named in the brief.

## Search used

`grep -rnE "post_message|post_thread|send_message|create_thread|\.say\(|edit_message"` in `coaching*`, then `send_channel_text`, `discord_thread_id`, `thread_id` with send/post across `bin` and `crates/*/src`, plus all `impl CoachingPort`.

## Proof

- `cargo-slot test -p dl-community --features testing -- --include-ignored`: 770 passed (+1 in a second target), 0 failed, 0 ignored. Includes the rollback test `failed_panel_post_after_claim_is_retried_in_the_same_thread`.
- `cargo-slot clippy -p dl-community -p dl-bot --lib --bins` with the briefed allows: exit 0.
- `cargo-slot check -p dl-bot --all-targets`: exit 0 (dl-bot tests compiled, not run).
- rustfmt check on touched files: exit 0.

## Technical notes

- `CoachingPort::post_message` now takes files; `CoachingReqGlue` uses the multipart `CardUploader` when files are present.
- The request data for the opening card is read with a fallible loader before the thread marker is set, so a DB error fails the post instead of rendering empty fields.
- Edits send `attachments` with the banner only, so Discord drops the old logo attachment on PATCH.
- Button handlers on thread messages only send ephemeral replies. Nothing edits or reads the old plain thread messages.

## Own choices

- Opening card shows games/hours too, because it reuses the request card profile block.
- Heading "Euer Coaching" on every thread card.
- Accent per state: dashboard green, cancel and expiry red.
- "Hier läuft euer Coaching." dropped, the heading replaces it.

## Open

- Legacy claim message ("... ist jetzt dein Coach!") stays plain text: it goes into the channel of the legacy request card, not into a thread.
- Already posted request cards lose the logo only at their next edit.
- Not checked visually in Discord (no posting allowed, not deployed). That PATCH drops the old logo is not live-verified.
- Thread posts carry no nonce, as before: a post that times out but was delivered can be posted twice on retry. Request cards have `enforce_nonce`, thread posts never had it.
- Opening card and public request card read the same fields. If the website sends only `time_keys` and no `availability`, both show "Nicht angegeben" for the slot.
