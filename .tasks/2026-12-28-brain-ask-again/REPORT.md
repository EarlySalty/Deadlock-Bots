# Report: ask the Brain again when an answer was lost (WP10g)

Replaces the fixed "outcome unknown" text described in `../2026-12-27-brain-actions/REPORT.md`.

## Behaviour

- `with_one_repeat` in `rust/crates/dl-brain/src/brain_api.rs` wraps both request paths, `/v1/answer`
  and `/v1/task`. If a request with a Discord message identity was sent and its outcome is unknown,
  the bot waits 1 second and sends the same prebuilt request once more.
- Unknown means: connection lost, 5xx or another unexpected status, unreadable body, or a reply the
  Brain held back. Refusals, a failed connect and a failed task are final and not repeated.
- The repeat runs inside the same time budget, permit and images.
- A second loss gives the existing general notice (`Unavailable`); an exhausted budget gives `Timeout`.
- Removed: `BRAIN_OUTCOME_UNKNOWN_TEXT`, `BrainNotice::OutcomeUnknown`, `BrainOutcome::OutcomeUnknown`
  and the added last sentence of `ANSWER_UNCERTAIN_TEXT`. No new text was added.

## Callers

| Caller | Path | Repeated |
|---|---|---|
| Mention, reply to the bot, thread | `/v1/answer` | yes |
| Implicit follow-up | `/v1/answer` | yes; stays silent if both attempts fail |
| Direct message, Brain route | `/v1/answer` | yes |
| `!brain`, public and private | `/v1/answer` | yes |
| `/brain` | `/v1/answer` | yes, the interaction ID is the message ID |
| Concierge | `/v1/task` | yes, when the turn has a member message |
| FAQ | `/v1/task` | yes, when the turn has a member message |
| Invite status question in a read-locked channel | either | no, sent without identity |
| Passive help, invite lounge, voice change hint, ticket, proactive guide, build status lookup | either | no, sent without identity |
| Typed build publication command | publish path | no, see open points |

## Does the Brain accept the repeat?

Checked by reading the source at `3e5987466`, not by running bot and Brain together.

- Conversation claim: insert with `ON CONFLICT DO NOTHING`; the same actor is accepted again
  (`session_db.rs`). Nothing on the request path makes `request_id` unique.
- Builds: the origin key `discord-build:{place}:{channel}:{message}` returns the stored outcome
  (`ledger.rs`, `publish.rs`).
- Announcements: `earlier_change` returns the stored change and waits while it is pending
  (`announcements.rs`).
- The Brain has no daily question limit. Its daily build limit applies only to new reservations.
- The bot counts a question once in the handler, before the Brain call. The repeat is below that.

## Proof

Final code state, all remote through `cargo-slot`, database tests against a throwaway database:

| Check | Result |
|---|---|
| `cargo-slot test -p dl-brain` | 60 passed, 0 failed |
| `test-db-run ... cargo-slot test -p dl-community --features testing` | 726 passed, 0 failed, 40 ignored |
| `test-db-run ... cargo-slot test -p dl-bot` | 641 passed, 0 failed, 12 ignored |
| `cargo fmt --check` for the three crates, `git diff --check` | clean |
| `cargo-slot clippy`, three crates, all targets | exit 0 without `-D warnings` |

Clippy with `-D warnings` is red, as before this branch: `clippy::double_must_use` fires on
`async_trait` code across the workspace. In the touched files that is the only lint reported.
This branch adds no ignored test.

Tests for the acceptance points:

| Point | Test |
|---|---|
| Lost, then answered: one reply | `every_route_posts_exactly_one_reply_when_the_repeat_is_answered` (seven routes), `a_lost_answer_is_asked_again_once_with_the_identical_request` (headers and body compared) |
| Both lost: general notice | `every_route_gives_the_general_notice_when_no_answer_arrives`, `two_lost_answers_end_as_an_ordinary_failure_without_a_third_request` |
| Never sent: as before | `a_request_that_never_left_keeps_the_ordinary_outcome` |
| One daily count | `a_repeated_request_counts_as_one_daily_question` |
| Budget | `the_repeat_stays_inside_the_remaining_budget` |

FAQ and concierge tests use a scripted Brain and prove the notices only. Their repeat is proven in the
client tests on `/v1/task`, the call both use.

## Open points

1. **A hanging request is not repeated.** One request may use the whole budget (120 s in
   `config/bot.toml`), so nothing is left and the member gets the Timeout notice. A repeat would need a
   shorter limit per attempt, which would cut off slow but good answers. Not changed.
2. **The general notices invite the member to ask again.** That is a new message, so the Brain cannot
   recognise it as the same request, and a write whose answer was lost could happen twice. The brief
   orders these texts.
3. **The typed build publication command keeps its fixed texts** (`BRAIN_PUBLISH_UNCONFIRMED` and
   relatives). It has its own receipt polling, and existing tests require exactly one write. Given the
   user's wish against fixed texts, this needs a decision.
4. The 1 second pause and the silence of failed implicit follow-ups are my own choices.
5. Not checked against the live bot or Brain; there was no deploy.

WIRKUNGSPRUEFUNG[WP-1]: 3 Befunde | Zwillingssuche: grep-belegt | Fremddienst-Pfade: 3/3 geprüft | Außenwirkung: 0 Sendestellen, 0 im Inventar, 0 fail-closed, 0/0 Jobs mit Launch-Anker

The three findings are open points 1 to 3. No send site was added; existing ones lost a text. The three
paths are `/v1/answer`, `/v1/task` and the publish path. The first loss and the final failure are both logged.
