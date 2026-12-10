# Gate round 1 fix (BLOCK, 2026-12-10)

Causes: false 1 (user decision), spec 1, instance 1 (LOW), regression 1 (LOW).

## Finding 1: public paths use the asker's set

User decision, behaviour unchanged. Recorded in `DECISION-asker-scope.md` with quotes,
one resolver (`rust/bin/dl-bot/src/asker_scope.rs`) and contract tests.

## Finding 2: unbounded, repeated REST lookup per request

Class: every lookup of the asker's readable set on a Brain request path.
Search patterns over `git diff origin/main...HEAD`: `readable_channel_ids(` and
`askers_readable_channels(`.

Resolver (one place, `askers_readable_channels`):
- cache hit: no REST
- guild not cached: empty, no REST (the old `get_guild` + `get_channels` fallback is gone)
- member chunks complete and member missing: empty (not a member), no REST
- otherwise one `get_member` bounded by 500 ms, result or fail-closed empty set
  remembered per (guild, user) for 60 s / 10 s

Members (call sites):

| Site | Status |
|---|---|
| `modglue.rs` `handle_brain_question` (public mention, `!brain`) | fixed: lookup after reservation and usage check |
| `modglue.rs` `answer_discord_event` (DM, private guild, guide) | fixed: lookup only on `Accepted`, after the 👀 reaction |
| `modglue.rs` `outcome_for_question` (`/brain`) | fixed: reserves first, then looks up |
| `modglue.rs` `FaqPort::readable_channel_ids` (`faq.rs` `lookup_bound`, `lookup_ticket`) | fixed via the bounded resolver; no cooldown, budget or permit precedes it in FAQ |
| `modglue.rs` `ConciergePort::readable_channel_ids` (`concierge.rs` `answer_bound_decision`, stateful and stateless) | fixed via the bounded resolver; the Concierge user cooldown (`user_cooldown_hit`) already runs before `answer_bound_decision` |
| `modglue.rs` `ReadableChannels for MemberReadableChannels` (`passive_help.rs`) | fixed: lookup before the admission permit and after a read-only budget/dedupe pre-check |
| `BrainDirectReplyPort for DiscordAdapter` | fixed via the bounded resolver |

Exempt with reason: the stateful FAQ and Concierge paths call the Brain while a pooled
transaction is open; that predates this branch and the Brain call dominates. The added
lookup is bounded to 500 ms and only reaches REST while member chunks are incomplete.

Tests: `asker_scope::tests::*` (cache hit no REST, hidden-from-everyone channel included,
stalled REST fails closed once and is reused, uncached guild no REST),
`passive_help::tests::scope_lookup_runs_without_the_admission_permit`,
`passive_help::tests::exhausted_budget_skips_the_scope_lookup`,
`modglue::tests::public_paths_deliberately_use_the_askers_set` (public mention and DM,
three sends with a daily limit of one: one lookup).

## LOW 3: Cargo.lock churn

Rebuilt from `origin/main` with only the Brain rev replaced; `cargo metadata --locked
--offline` accepts it. Diff against main: the three Brain source lines.

## LOW 4: ignored `_allow_discord_reads`

Override removed from `BrainApiAnswerer`; `answer_for_discord` calls `answer_query`
without reads directly. The trait default now serves `answer_for_discord_with_read_access`;
no production caller passes `false` on a `BrainApiAnswerer`.

## Ticket path with an empty set

At Brain rev 4d7a725 an empty set is not serialized (`skip_serializing_if`, read with
`serde(default)`), and an empty `readable_channel_ids` in a `DiscordAnswer` task gives
`scoped_reads() == None`, and the kernel sets `allow_discord_reads = readable.is_some()`,
so reads are off. Pinned on the bot side by
`brain_api::tests::ticket_answers_carry_the_askers_readable_channels`.
