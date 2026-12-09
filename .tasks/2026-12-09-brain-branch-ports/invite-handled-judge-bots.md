# Invite lounge: chat judge for invites done by hand (Bots side)

Brain side: Deadlock-Brain main 07666415 (`discord_invite_handled`, reply `judged`), detail file there under the same task folder.

## Problem on origin/main (fa089637)

`dispatch_due` -> `manual_state` only reads Steam/DB evidence (`store.manual_invite`). A member who invites by hand without the bot's Steam account and says so in #deadlock-invite ("hab dich eingeladen") leaves no DB row, so the bot still posts the check-in notice and pings the requester. Test `antwort_eines_helfers_ersetzt_die_nachfrage_nicht` shows the check-in after a helper's reply.

## Change

- dl-brain: `DiscordConversation::InviteHandled { check }`, `ConversationReply::Judged { outcome }`, mapping of `BotReply::Judged`, image refusal, `bounded_handled` (latest 40 lines, 500 chars per line, 4000 chars request). Rev bumped to Brain main 07666415.
- dl-community `manual_state`: when the guard passes (not direct, not invite_now, not dispatched here) and the DB says `None`, read the channel after the request (`recent_history(channel, created_at, request id)`), drop system and hidden authors (`visible`), and ask the Brain. Only `judged invited` closes the request quietly (`ManualInvite::SaidInChat`, last_result "Laut Chat schon von Hand eingeladen; keine Meldung", log `source=chat`).
- Speaker mapping: requester `member`; bot `bot`; reply to or user mention of the requester `other_to_member`; reply to anyone else or mention of another user `other_to_someone`; otherwise `other`. Role and channel mentions do not count.

## Edges (writer -> reader)

| Input | Behaviour |
|---|---|
| request message missing from history or empty after mention cleanup | no Brain call, today's flow |
| no line from a person after the request (only bot, only hidden authors) | no Brain call |
| more than 40 lines | latest 40 sent |
| history or privacy lookup fails | warn log, today's flow |
| `not_invited`, `unclear`, `silent`, `rejected`, Brain error, older Brain 400 | today's flow (check-in or invite) |
| direct request, `invite_now`, dispatch already started | no Brain call |
| member text | sent to the Brain only, never stored; only the outcome is logged |

## Checks

- `cargo-slot clippy -p dl-brain -p dl-community --all-targets`: no warning in touched files (dl-broker `must_use` errors and warnings in concierge/faq/team_applications exist on origin/main).
- `cargo-slot test -p dl-brain -p dl-community --lib`: dl-brain 41 passed; dl-community 367 passed, 6 failed, the same 6 fail on origin/main fa089637 (privacy contract and runtime gate tests, untouched).
- New tests: `im_chat_bestaetigte_einladung_schliesst_ohne_nachfrage` (red before: check-in sent), `ohne_sichere_bestaetigung_im_chat_bleibt_die_nachfrage`, `ohne_sichtbare_antwort_eines_menschen_fragt_der_bot_das_brain_nicht`, `direkte_bitte_und_unlesbarer_verlauf_fragen_das_brain_nicht`. Existing `antwort_eines_helfers_ersetzt_die_nachfrage_nicht` stays green (unscripted judge = silent).

## Live

Needs Brain release with 07666415 and a dl-bot release with this branch; the integrator deploys. Until the Brain is live the bot gets 400 and keeps today's flow.

## Gate round 1

BLOCK, one medium: the direct half of `direkte_bitte_und_unlesbarer_verlauf_fragen_das_brain_nicht` stopped before any Brain call because the history lacked the request message, so it held even without the guard; `invite_now` had no test. Cause `untested`.

Fix: the test now runs one control and both guarded states (`direct`, `invite_now`) on the same history (request message plus a helper's reply) with a scripted `invited` verdict. The control asks the Brain and closes by chat; the guarded states do neither. Mutation check: dropping `request.direct` or `state.status.invite_now` from the guard turns the test red.

Sweep, class "a negative test of a skip rule must use input that reaches the Brain without that rule": `ohne_sichere_bestaetigung_im_chat_bleibt_die_nachfrage` asserts one Brain call (reaches it); `ohne_sichtbare_antwort_eines_menschen_fragt_der_bot_das_brain_nicht` uses a human reply that would be sent if the author were visible; the unreadable-history half uses the same history as the positive test. `dispatch already started` stays covered by the existing dispatch tests, which stop before the check-in path. LOW findings on reply labels for pre-request messages left as is (conservative direction).
