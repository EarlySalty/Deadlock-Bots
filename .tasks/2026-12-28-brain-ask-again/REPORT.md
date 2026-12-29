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
- Conversation history is not doubled: the bot sends it with the request, and the only conversation row
  the Brain writes on the request path is the owner claim above. `ops.answer_trace` gets one row per
  attempt, so usage figures there count a repeated question twice.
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
| `cargo-slot check -p dl-verbinder -p dl-brain-community --all-targets` (other users of `dl-brain`) | exit 0 |
| `gitleaks git --redact`, branch commits | no leaks |

**Clippy with `-D warnings` is red**: `clippy::double_must_use` fires on `async_trait` code across the
workspace, first in crates this branch does not touch. That this is the baseline comes from the previous
report; `origin/main` was not measured again. In the touched files that is the only lint reported.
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

1. **Closed on 2026-12-29: a new message after a lost answer no longer writes twice.** See "Gate round 1"
   below. The general notices may therefore invite another try.
2. **A Brain timeout is repeated too.** The Brain answers 504 when its own limit runs out: 63 s, the
   default at `3e5987466`, with no override in the live config. The bot cannot tell whether something was
   written, so it repeats with about 56 s left. A second run as slow as the first does not finish, and the
   member gets Timeout after 120 s instead of Unavailable after 63 s
   (`rust/crates/dl-brain/src/brain_api.rs:360`).
3. **The typed build publication command is not repeated and keeps its fixed texts**
   (`BRAIN_PUBLISH_UNCONFIRMED` and relatives, `rust/bin/dl-bot/src/modglue.rs:2435`). It has its own
   receipt polling, and existing tests require exactly one write. Leaving it out was my choice; given the
   user's wish against fixed texts it needs a decision.
4. The 1 second pause and the silence of failed implicit follow-ups are my own choices.
5. Bot and Brain were not run together before the deploy; the Brain part is live, the bot part is not.

WIRKUNGSPRUEFUNG[WP-1]: 3 Befunde | Zwillingssuche: grep-belegt | Fremddienst-Pfade: 3/3 geprüft | Außenwirkung: 4 Sendestellen, 0 im Inventar, 0 fail-closed, 0/0 Jobs mit Launch-Anker

- The three findings are open points 1 to 3. The paths are `/v1/answer`, `/v1/task` and the publish path.
- Four existing send sites now show other wording: the notice on the direct routes, in the FAQ and in the
  concierge, and `ANSWER_UNCERTAIN_TEXT` (`concierge.rs:5677`). None is new.
- No message inventory covers them; the only `MESSAGES.md` in the repository belongs to a coaching task.
  The wording itself was already in use, and the brief orders it.
- The switches and allowlists in front of these sites were not changed and not checked here.

## Gate round 1 (2026-12-28) and what answers it

Round 1 blocked with one cause in three places (direct routes, concierge, FAQ): the notice invites a new
message although the first request may already have written, and a new message was a new origin.

The guard belongs where the write happens, not in a notice text. The user decided on 2026-12-28 that such
information comes from the Brain and not from fixed sentences. The Brain release `0f8fe6ab6`
(Deadlock-Brain `origin/main`, live since 2026-12-29 03:52:51) recognises the wish itself:

- `SAME_CHANGE` in `brain-core-v2/src/actions/change_ledger.rs` finds an equal announcement change of the same
  person within 30 minutes, also with status `pending` or `unknown`. `same_build` in `ledger.rs` does the same
  for builds, for every status except `failed` and `rejected`.
- The claim is made under a lock per person before anything is written, so a first request that still runs
  counts too. The second message gets `already_done` with the stored outcome and writes nothing.
- The writes of the last 30 minutes are given to the model as facts, so it can also recognise a wish in other
  words. An explicit second order is possible with `again: true`.
- Tests there: `an_identical_build_of_a_second_message_tells_the_stored_outcome`,
  `a_pending_first_build_is_told_as_open_and_not_ordered_again`,
  `an_identical_announcement_of_a_second_message_is_not_saved_twice`,
  `a_claim_left_open_is_unknown_and_never_written_again`.

The Brain asks for a new message within minutes at most: the bot gives up after 120 s, the window is 30 minutes.
Remaining limit: if the member words an announcement differently, only the model sees that both are the same
wish; there is no exact comparison for that.

All write actions are switched off in the live bot config. They are switched on only after this branch is live.

Low findings, left as they are: a failed implicit follow-up stays silent (rule of the route), and a Brain 504 is
repeated (open point 2).
