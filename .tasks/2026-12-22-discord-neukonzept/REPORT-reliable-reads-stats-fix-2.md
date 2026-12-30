# Fix round 2: reliable-reads-stats (PR #496)

## Result

Both gate findings and three twins of the same class are fixed. No new visible text, DM, panel, config or migration. `RANK_GATE_ENABLED` stays false. `router.rs` untouched. Base unchanged.

1. Lane creation: rank and preset are read up to 3 times inside one 3 s budget per creation. If still unreadable, the lane is created without rank label and preset, with a `warn` naming user id and the omitted value. Group lanes no longer read the preset. Mode switch, rename and panel still return the error. A failed `upsert_lane` still removes the channel.
2. Tag deny: the 60 s tick lifts denies of members who are not in the channel, through `set_tag_block(.., false)`. Owner bans keep precedence. Entries of vanished channels are dropped. Lanes without a loaded owner are left alone until loaded.
3. Twins: a failed owner transfer, a failed category change and owner bans that failed all 3 attempts are kept in `repairs` and repeated on the same tick.

Class sweep: `SWEEP-reliable-reads-stats.md`, section "gate round 2".

## Proof

- `cargo-slot test -p dl-voice` on the final code: 518 passed, 0 failed, 2 ignored.
- `cargo-slot test -p dl-bot` on the final code: 643 passed, 0 failed, 11 ignored.
- clippy `-p dl-voice -p dl-bot -p dl-central-db --all-targets --no-deps -- -D warnings`: passed (only existing manifest warnings).
- rustfmt check, `git diff --check`, gitleaks: clean.
- New tests: lane creation with rank and preset tables unreadable; the tick lifts a deny after a failed ban read while an owner-banned member stays denied; owner transfer, category change and owner bans finished by a later tick.

## Own decisions and limits

1. Numbers chosen here: 3 attempts, 200 ms pause, 3 s budget.
2. `repairs` and tag deny entries live in memory and are lost on restart.
3. A permanently failing repair warns every minute until the lane is deleted.
4. 168 net production lines (238 added, 70 removed); the brief aimed under 150. The three twins account for the difference.
5. No budget-timeout test: the tests cover fast read errors, not a hanging pool.

## Compared with the user's words

This package covers only the dependability part of voice. It does not cover the server concept, UI redesign, logo and style, brain knowledge of the server, account linking, promo links, FAQ bot, coaching panel, website design or the ranked gate switch-off. No new DMs and no new panel. The image of 2026-12-22 11:23 UTC (ref c7500d33-4fe9-4be3-b2ff-7b1c9caec9da) was not forwarded and not seen.

## Gate learning

Round 2: regression 2. Ledger lines are written.

## Open

No gate run, integration into main or deploy (excluded by the brief). Nothing is live.
