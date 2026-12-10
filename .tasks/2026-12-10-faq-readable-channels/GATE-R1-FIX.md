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

# Round 2 fix

Finding: `asker_scope.rs:8` hard-coded `FETCH_TIMEOUT` (Duration literal in a timeout line).
Cause: `instance` (round-1 fix added the bound as a literal; the repo rule moves every
timeout into the runtime config).

Class: every Duration literal this branch adds in production code (timeouts, TTLs, windows).
Sweep `git diff origin/main -- rust | grep -E '^\+.*Duration::from_(millis|secs)\([0-9]'`:

| Member | Status |
|---|---|
| `asker_scope.rs` `FETCH_TIMEOUT` 500 ms | config `runtime.ai.discord_scope_fetch_timeout_ms`, default 500, range 100..=5000 |
| `asker_scope.rs` `FETCHED_TTL` 60 s | config `runtime.ai.discord_scope_cache_ttl_ms`, default 60000, range 1000..=600000 |
| `asker_scope.rs` `FAILED_TTL` 10 s | config `runtime.ai.discord_scope_failure_ttl_ms`, default 10000, range 1000..=600000 |
| `passive_help.rs` `suppressed` 60 min / 10 min windows and budget 30 | duplicated pre-existing literals of `handle`; both sites now share `ATTEMPT_WINDOW`, `ATTEMPTS_PER_WINDOW`, `REPEAT_WINDOW` (rate windows, not timeouts, same const style as `CONTEXT_AGE`/`DEDUP_AGE` on main) |
| `asker_scope.rs` test bound 5 s, `brain_api.rs` tests 3 s, `passive_help.rs` tests 55 s | exempt, `#[cfg(test)]` |

Wiring: `AskerScopeLimits::from_options(&operating.runtime.ai)` built once in `main.rs`,
carried as a field on `BrainHandler`, `FaqGlue`, `ConciergeGlue`, `MemberReadableChannels`;
`BrainDirectReplyPort::readable_channel_ids` takes the limits from `BrainHandler`.
Keys are `internal` fields of `AiOptions` (no env alias), validated in
`RuntimeOptions::validate`, listed in `settings_catalog.tsv` as protected (same as
`coaching_precheck_timeout_ms`).

Edge values: absent gives the default; 0, below/above range, negative, string are rejected
at load (`discord_scope_werte_haben_ober_und_untergrenzen`).

Proof:
- rustfmt --check clean on all touched files; clippy `-p dl-core -p dl-community -p dl-bot
  --all-targets` has no finding in touched files (pre-existing `result_large_err` in
  dl-discord/dl-community and `rang_guide_publish.rs` remain).
- `test-db-run deadlock_test -- cargo-slot test -p dl-core -p dl-bot`: all green
  (dl-bot 532 passed); `-p dl-community passive_help`: 9 passed.
- Deployed release `bot.toml` (`/opt/deadlock/bots/current/config/bot.toml`) parses and
  validates with the new code, all three keys absent, defaults apply (throwaway probe test,
  removed). The service config `/etc/deadlock-svc/master/bot.toml` is not readable for
  this user; it parses the same way because the keys are `Option` under `serde(default)`.
