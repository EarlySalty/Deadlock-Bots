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

| Route | Identity | Idempotency key | Admin source |
|---|---|---|---|
| Guild mention, reply to the bot, thread | yes | message id | main guild cache |
| Implicit follow-up in an open conversation | yes | message id | main guild cache |
| Direct message, Brain route | yes | message id | main guild cache |
| `!brain`, public and private channel | yes | message id | main guild cache |
| Slash command `/brain` | yes | interaction id | main guild cache |
| Concierge: DM, private fallback channel, support channel, Paten mention | yes | message id | main guild cache |
| FAQ chat, with session and without | yes | message id | main guild cache |
| Typed publish command (existing flow) | no | has its own publish origin | none |
| Build status poll | no | no member message | none |
| Proactive guide answer | no | member did not address the bot | none |
| Ticket auto help | no | staff shadow log only | none |
| Passive help, voice change hint, invite lounge | no | ambient read | none |
| Concierge tour question | no | no production caller | none |

Admin check: the existing coaching check (owner or a role with ADMINISTRATOR, read from the
cache) is now one shared function. The new wrapper accepts only the main guild or a direct
message and always looks the member up in the main guild. Uncached guild, uncached member,
other guild and moderator roles give false.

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

- The slash command uses the interaction id. Brain uses the id only as key and origin.
- Implicit follow-ups count as own messages to the bot.
- Without the marker citation nothing is treated as a receipt, even if the text looks like one.

## Open points

- A reply to somebody else's message mixes the quoted text into the question. If an
  administrator does that, Brain sees the foreign text together with admin identity.
- If a FAQ session closes while Brain is still answering, the reply is dropped as before, and
  with it a receipt.
- `!brain` and `/brain` do not add emoji to a receipt, by design.
- Nothing goes out from this change alone: Brain offers actions only with
  `engine.core.discord_actions`, which is not set live.
- No proof against the live Brain or real Discord. All proof is from tests.

## Checks

- Tests of `dl-brain`, `dl-community`, `dl-bot` with a throwaway database: 52, 383 and 618
  passed, 0 failed, 12 ignored.
- `cargo fmt --check` for the three crates, `git diff --check` and gitleaks: clean.
- `clippy -D warnings`: red, only in files this branch does not touch, or about code it does
  not touch: `dl-discord/src/gateway.rs`, `team_applications.rs`, `scout_privacy.rs`,
  `rang_guide_publish.rs` and test helpers that are unused without the `testing` feature. With
  `--cap-lints warn` and `testing` on, every target compiles and no touched file has a finding.
- `rustfmt` also reformatted three older places in `concierge.rs`; without them the format
  check of that crate is red.

WIRKUNGSPRUEFUNG[WP-1]: 1 Befund (proaktive Guide-Antwort, siehe oben) | Zwillingssuche: grep-belegt | Fremddienst-Pfade: 3/3 geprüft (Antwort, Konversation, Veröffentlichung) | Außenwirkung: 0 neue Sendestellen, 0 im Inventar, Admin-Prüfung fail-closed, 0/0 Jobs mit Launch-Anker
