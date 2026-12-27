# Report: bot side of the Brain actions (WP10)

## Read this first

- **"Byte-identical without an action" holds for the bot's output, not for Brain's input.**
  Tests prove that the same Brain reply without an action gives the same message as before.
  The request itself changes on first questions: `brain-client` offers an identity only
  together with the wrapper body, and Brain refuses a location context in there (403). The bot
  therefore leaves out the location context (channel name, thread and direct message flag) on
  these requests. Brain's prompt differs, so the model may word an answer differently.
- **Possible existing defect, unverified live:** by code, first questions in public channels
  and direct messages from members on the Brain route already send wrapper body plus location
  context today, which `admit` in `brain-api/src/lib.rs` refuses with 403. The journal starts
  on 2026-12-25 and shows no 403. With an identity these questions pass. The proactive guide
  answer has the same shape and was left alone, because fixing it would start unprompted posts.
- **Read-locked channels:** a wrapper request without readable channels gets no Discord context
  in Brain. Only the member's own invite status needs it there. Such a first question is sent
  as today, without identity. Brain answers invite questions before it considers actions, so
  no action is lost.
- The live release has its own test for a direct message identity with an empty readable set
  through the real client and HTTP layer (`brain-api/src/tests/action_offer.rs`,
  `direct_answers_take_the_message_from_the_header_only`). The shape is accepted.

## Contract

`brain-client` and `brain-contracts` stay at `de0b53eea`. Both crates are unchanged between
that revision and the current Brain main, so no newer pin is needed.

The bot sends `DiscordMessage { guild_id, channel_id, message_id, author_is_admin }`:
as header `x-discord-message` on `/v1/answer`, as `discord_message` on the conversation task.
Brain rejects a conversation whose message does not match its channel and guild with 400. The
bot drops such an identity before sending, so the member still gets an answer, without actions.

## Routes

| Route | Identity | Idempotency key | Admin source | Outcome unknown |
|---|---|---|---|---|
| Guild mention, reply to the bot, thread | yes | message id | main guild cache | the new text |
| Implicit follow-up in an open conversation | yes | message id | main guild cache | the new text; silent when nothing was sent |
| Direct message, Brain route | yes | message id | main guild cache | the new text |
| `!brain`, public and private channel | yes | message id | main guild cache | the new text, in both kinds of channel |
| Slash command `/brain` | yes | interaction id | main guild cache | the new text |
| Concierge: DM, private fallback channel, support channel, Paten mention | yes | message id | main guild cache | the new text |
| FAQ chat, with session and without | yes | message id | main guild cache | the new text |
| Typed publish command (existing flow) | no | has its own publish origin | none | its own existing texts, unchanged |
| Build status poll | no | no member message | none | cannot happen, no action possible |
| Proactive guide answer | no | member did not address the bot | none | cannot happen, no action possible |
| Ticket auto help | no | staff shadow log only | none | cannot happen, no action possible |
| Passive help, voice change hint, invite lounge | no | ambient read | none | cannot happen, no action possible |
| Concierge tour question | no | no production caller | none | cannot happen, no action possible |

Admin check: the existing coaching check (owner or a role with ADMINISTRATOR, read from the
cache) is now one shared function. The new wrapper accepts only the main guild or a direct
message and always looks the member up in the main guild. Uncached guild, uncached member,
other guild and moderator roles give false.

## Lost answers (gate round 1)

Brain claims a write once per message id, so a repeated question with a new message is a new
write. A text may therefore neither claim an abort nor simply invite a repeat once a request
with an identity has left the bot without a complete answer coming back.

New text, **still to be approved by the user**:

> Ich habe gerade keine Antwort bekommen. Frag bitte gleich noch einmal. Falls du ein Build oder eine Ankündigung wolltest, schau bitte erst nach, ob es schon geklappt hat.

Changed text, **also still to be approved by the user**. The Concierge sends it when an answer
was delivered but saving it failed. Only the last sentence is new, taken over from the text above:

> Die Antwort von eben steht vielleicht noch oben im Verlauf, verlass dich aber nicht drauf. Auf unserer Seite ist beim Speichern etwas schiefgelaufen, der Gesprächsstand ist also nicht sicher abgelegt. Frag später einfach nochmal nach oder mach ein Ticket in <#1459628609705738539> auf. Falls du ein Build oder eine Ankündigung wolltest, schau bitte erst nach, ob es schon geklappt hat.

The same constant is also sent when a control reply (such as the opt-out confirmation) could
not be delivered, and when a direct question fails on the database before Brain is asked. The
new sentence is not needed there, but does no harm.

- `dl-brain` decides. `BrainError::OutcomeUnknown` and `BrainOutcome::OutcomeUnknown` are the
  one variant; the publish flow uses the same one with its own texts.
- `request_sent.rs` holds a marker that is set directly before the client call, only with an
  identity. `answered_by` reads it when a deadline ends the wait. All routes and the internal
  timeout use this one function, so it does not matter which deadline fires first.
- Waiting for a free slot and loading images happen before the marker. A deadline there stays
  an ordinary notice.

| What happened to a request with identity | Text |
|---|---|
| Deadline after sending, connection lost, any 5xx or other unexpected status, unreadable or foreign response | new text |
| Brain held its finished reply back (`output_rejected`) | new text |
| 400, 401, 403, 413, 429, connection refused, request invalid before sending | as before |
| Complete reply that names a failure (provider, budget, task failed) | as before |
| Any of these without identity | as before |

Every text that claims an abort, invites a repeat or can follow such a request:

| Text | State | Reason |
|---|---|---|
| `BRAIN_OUTCOME_UNKNOWN_TEXT` (dl-brain) | fixed | asks to look first |
| `ANSWER_UNCERTAIN_TEXT` (Concierge) | fixed | follows a delivered answer whose commit failed; asks to look first |
| `BRAIN_UNAVAILABLE_TEXT`, `BRAIN_TIMEOUT_TEXT` and their Concierge versions | exempt | only when nothing was sent, Brain refused, a complete reply names the failure, or there was no identity |
| `BRAIN_NO_ANSWER_TEXT` and its Concierge version | exempt | complete reply without a receipt; asks for a more precise question |
| `BRAIN_DAILY_LIMIT_TEXT` and its Concierge version, `BRAIN_OPTED_OUT_TEXT` | exempt | decided before sending |
| `FAQ_MESSAGE_ERROR_TEXT` | exempt | both uses are database errors before Brain is asked; errors after the answer no longer reach it |
| `FAQ_MESSAGE_UNCERTAIN_TEXT` | exempt | can follow an answer, but claims no abort and invites no repeat; it sends the member to a ticket |
| `FAQ_SESSION_*`, `FAQ_CLOSE_ERROR_TEXT`, `FAQ_TIMEOUT_PENDING_TEXT` | exempt | opening and closing the chat, no question to Brain |
| `OPTOUT_PERSIST_ERROR_TEXT`, `FORGET_PERSIST_ERROR_TEXT`, `STECKBRIEF_*`, `PATE_*` | exempt | control words and buttons, no request with identity |
| `BRAIN_PUBLISH_UNCONFIRMED` (modglue) | value fixed, text unchanged | without a receipt store a lost publish came back as `BackendError`; it is now `OutcomeUnknown`. The member got this text before and after: the status is unclear, do not publish the same build again. The general text for an unknown outcome is not used here, because it invites a repeat and is German only. The live bot always sets a receipt store, so this path is a fallback |
| `BRAIN_PUBLISH_NOT_SENT` (modglue) | exempt | only when the publish request was never sent |
| The other publish texts (modglue) | exempt | refused, or ended before sending |
| Failed delivery on the direct routes (modglue) | exempt | sends no text, only the reaction |

Other round 1 fixes:

- **An answer in memory is not replaced by an error.** FAQ: if storing the turn fails or the
  chat was closed meanwhile, the answer is sent without being stored. Concierge and the direct
  routes were checked: they already send first, or send without storing.
- **Graphic links survive.** They stay above the receipt when the model text is empty or was
  only a link, and a long embed heading shortens the text, not the link.
- **The stored origin is the sent origin.** The turn is recorded with the value that went to
  Brain, not with a second look at a dialog that may have expired by then.
- **Receipt order (finding 13), no change.** Brain builds `[build, announcement]` in that order,
  joined by one blank line, and quotes the announcement line by line. No other order exists.

## Text of other people

Rule: if a request carries text or images of anybody but the author, `author_is_admin` is
false. The other fields stay, so builds work as before. The decision is made in one place,
`MessagePlace::asked_by` in `dl-brain/src/identity.rs`. Every route builds its identity there
and has to name a `TextOrigin`. The bot's own answers do not count as foreign text.

| Source | Reaches the question or dialog | Handling |
|---|---|---|
| Replied-to message (text, follow-up lines of the same writer, images) | yes, for a guild reply that mentions the bot | writer id is compared with the author; other or unknown writer: `OthersToo` |
| Dialog on the mention route after such a quote | yes, the quote is part of the stored question | the turn keeps the mark, and every later turn of that dialog inherits it |
| Reply to the bot's message | no, the bot's text is not fetched | `AuthorOnly` |
| Reply without mention, reply in a direct message, reply with `!brain` | no, the other message is not fetched | `AuthorOnly` |
| Forwarded message, snapshot, embed | no, only `content` and image attachments are read | a quoted forward of a member still counts as foreign |
| Text attachments, thread starter, channel history | no, no direct route reads them | none |
| Slash command | no, only its own options | `AuthorOnly` |
| Concierge dialog | no, user rows are the member's own messages; assistant rows are bot answers and two fixed markers | `AuthorOnly` |
| FAQ dialog | no, only the session owner can write; other people in the channel are ignored | `AuthorOnly` |
| Passive help, ticket help, voice hint, invite lounge | yes, by design | these requests carry no identity at all |

Edge values of the new fields:

| Field | Value | Result |
|---|---|---|
| `ReferencedMessage.author_id` | 0 or a webhook or another bot | foreign, not admin |
| | equal to the author | admin stays |
| author id of the event | 0 | foreign, not admin |
| referenced message | missing, deleted or fetch failed | only the own text is sent, admin stays |
| | empty text and no image, by somebody else | treated as foreign |
| quoted text dropped because the own question is too long | | still treated as foreign |
| dialog | none or expired (10 minutes) | question alone decides |
| | marked turn dropped by the length limit | mark stays through the later turns |
| | reply to an older bot answer | only the turns up to that answer count; a quote always starts a new dialog, so this is no way around the mark |

Read of the diff against the defect classes: F5 one decision for all routes; F8 no retry added;
F14 tests show the guard both blocking and letting through; F18 Brain reads the field unchanged,
the coaching check uses the raw Discord right as before; H15 see the failed fetch under "Own
decisions"; H16 the length limit cuts turns but keeps the mark; H17 one new and one changed user text since round 1, see
"Lost answers".

## Receipt

Brain marks a reply that carries a receipt with one fixed citation. Only then the bot splits
the receipt off, filters and shortens the model text above it, and puts the receipt back
unchanged. Without that citation the code path is the previous one.

## Time limits

- Brain: `engine.core.timeouts.request_ms`, default 63 s, cap 120 s. Waiting for Steam happens
  inside this budget.
- Bot: `brain_api_timeout_ms`, 120 s in the repository `bot.toml` (also the allowed maximum),
  65 s default in code.
- 120 s is above 63 s, so nothing was changed. Condition for operators: keep the Brain value
  below the bot value. The live `bot.toml` was not readable for this task and is unverified.

## Own decisions

- What an administrator sees in the refused case: a normal Brain answer to the question, with
  no announcement saved and no receipt. Brain does not offer the action, so the wording comes
  from the model; the bot adds no text and gives no reason. After a quote the mark stays for
  the rest of that dialog (10 minutes without an answer end it). It works again at once
  with `/brain`, or with a mention that replies to an own message, because both start without
  the old dialog. A clear sentence for this case would be a new user text and is not built.
- A quoted message of another person counts as foreign even if nothing readable was in it.
- If the replied-to message cannot be loaded, the admin mark stays. Nothing foreign is sent
  then, only the administrator's own words.
- Images of a quoted message are never kept for later questions (`AttachedImages::transient`).
- The slash command uses the interaction id. Brain uses the id only as key and origin.
- Implicit follow-ups count as own messages to the bot.
- A request that hangs while connecting counts as sent, because the bot cannot prove otherwise.
- After an unknown outcome the dialog goes on as after any other failure notice: the notice is
  stored as the bot's turn, now also for an implicit follow-up because it gets a visible reply.
- A complete but empty answer without a receipt stays the normal "no answer" notice.
- A FAQ answer is still delivered when the member closed the chat while Brain was working.
- Without the marker citation nothing is treated as a receipt, even if the text looks like one.

## Open points

- Brain can still read text of other members by itself: channel messages through its tools and
  older questions through `earlier_messages`, which may include a quote. The bot cannot mark
  that text. Brain's profile prompt says that quoted messages and tool results never ask for an
  action, but that is an instruction to the model, not a technical barrier.
- An administrator who copies a member's text by hand sends it as an own message. The bot
  cannot tell the difference.
- Two texts wait for the user's approval: the new one for a lost answer and the changed one for
  an answer that was delivered but not saved (both under "Lost answers").
- `!brain` and `/brain` do not add emoji to a receipt, by design.
- Nothing goes out from this change alone: Brain offers actions only with
  `engine.core.discord_actions`, which is not set live.
- No proof against the live Brain or real Discord. All proof is from tests.

## Checks

- Round 1, on `35fabda00`: tests of `dl-brain`, `dl-community` (feature `testing`) and
  `dl-bot`, the last two with a throwaway database: 58, 726 and 625 passed, 0 failed, 52
  ignored (40 of them need their own database variable).
- After the changed Concierge text, on `e64f629ba`: `dl-brain` 58 and `dl-community` 727 passed,
  0 failed, 40 ignored.
- After the publish fix, on `3cd1d131b`: `dl-bot` 626 passed, 0 failed, 12 ignored.
- The class tests were seen failing. Each defect was put back into the working tree, the suite
  was run on the build machine, and the fix was restored. These failed, and nothing else did
  (the publish row ran without a database, so 12 database tests refused to start there):

| Class | Tests that failed without the fix |
|---|---|
| Unknown outcome | `a_lost_answer_is_unknown_only_for_a_request_with_identity`, `an_outer_deadline_knows_whether_the_request_left_with_identity`, `every_route_reports_a_lost_answer_as_unknown` (stops at the first route), `a_lost_faq_answer_never_invites_a_blind_repeat`, `a_lost_concierge_answer_never_invites_a_blind_repeat` |
| Answer lost by a later step | `faq_antwort_bleibt_bei_speicherfehler_erhalten` (before, this test demanded the error text) |
| Graphic links lost | `graphic_links_stay_above_a_receipt_with_and_without_an_answer`, `a_long_question_heading_never_cuts_the_graphic_link` |
| Reply Brain held back | `a_reply_brain_held_back_is_unknown_and_a_refused_task_is_not` |
| FAQ chat closed while Brain answers | `faq_answer_survives_a_chat_closed_while_brain_answers`; the defect dropped every unstored answer, so `faq_antwort_bleibt_bei_speicherfehler_erhalten` and the opt-out and erasure tests (`optout_waehrend_…`, `erasure_waehrend_faq_retrieval_wartet_nicht_und_speichert_den_turn_nicht`) failed with it |
| Publish without a receipt store | `a_lost_publish_without_a_receipt_store_is_unknown_and_never_invites_a_repeat`, once with the old value and once with the message route not handling the new one; the second also broke `every_build_publish_end_follows_the_command_language` and `discord_build_publish_uses_only_the_current_addressed_event_and_never_falls_back` |
| Stored origin | `a_turn_keeps_the_origin_that_was_sent_when_its_history_expires` |

- `cargo fmt --check` for the three crates, `git diff --check` and gitleaks: clean.
- `cargo clippy --all-targets` with `testing`, without `-D warnings`: exit 0. The only warning
  in files of this branch is about code generated by the `async_trait` macro (`double_must_use`),
  which this clippy version reports on such traits in the whole workspace (476 times). All other
  warnings are in files the branch does not touch (`scout_privacy.rs`, `team_applications.rs`,
  `dl-discord/src/gateway.rs`, `dl-voice`). `-D warnings` is therefore still red and was not
  rerun in round 1.
- `rustfmt` also reformatted three older places in `concierge.rs`; without them the format
  check of that crate is red.

WIRKUNGSPRUEFUNG[WP-1]: 1 Befund (proaktive Guide-Antwort, siehe oben) | Zwillingssuche: grep-belegt | Fremddienst-Pfade: 3/3 geprüft (Antwort, Konversation, Veröffentlichung) | Außenwirkung: 0 neue Sendestellen, aber implizite Anschlussfragen melden jetzt einen unbekannten Ausgang statt zu schweigen, 0 im Inventar, Admin-Prüfung fail-closed, 0/0 Jobs mit Launch-Anker
