# Report: reliable-lanes, fixer for gate round 1

Branch `discord-neukonzept/reliable-lanes`, start b16d7d61. No gate, no merge, no deploy, no migration against a live database.

## Result

| Cause | Findings | Fix |
|---|---|---|
| A | 4, 5, 7, 8, 12, 13 | New migration `20261230150000_tempvoice_lurker_seats.sql`: `holds_seat` on the lurker row, one record per lane (`owner_limit`, `highest_limit` (replaced after round 2 by `confirmed_limit` and `pending_limit`), `set_limit`). The limit is always written as an absolute target (owner limit plus held seats, at most 99). The tick reconciles every record from Postgres, so a restart at any point finishes the release. `pending_seats` and the "current minus one" path are removed. |
| B | 1, 2, 10, 11 | Router panel follows the LFG twin: an unreadable stored id, an unsaved id and a non-404 edit error end in an error. Only a 404 leads to a new panel. Legacy ids and payload format reads report a warning instead of "nothing there". |
| C | 3 | "Mitspieler suchen" outside a lane and after a mode change has its own text without a retry hint; the retry text is only for a failed read. Entry and submit. |
| D | 9 | A lurker end that is parked says it finishes on its own. A second click adds nothing. |
| E | 6 | `###` instead of `####`. |

## Proof

Test counts, clippy and push state: see "Checks" below.

## Checks

Code commit `e689e86e`, pushed to `discord-neukonzept/reliable-lanes` (PR #497).

| Check | Result |
|---|---|
| DB tests `dl-voice` | 551 passed, 0 failed, 2 ignored |
| DB tests `dl-bot` | 668 passed, 0 failed, 11 ignored |
| DB tests `dl-central-db` | 77 passed, 0 failed, 34 ignored |
| DB tests `dl-central-db` with `--ignored` on a throwaway database | 34 passed, 0 failed |
| clippy `dl-voice`, `dl-bot`, `dl-central-db`, `--all-targets --no-deps -D warnings` | pass |
| rustfmt on touched files, `git diff --check`, gitleaks on the staged diff | pass |

Notes on the runs:

- The `dl-bot` run predates a one-line test setup change in `dl-voice` and the migration rename; neither touches `dl-bot` code.
- The full three-crate clippy run predates that test setup line; clippy for `dl-voice` was rerun after it.
- Self-review of `router.rs` and `lfg_panel.rs`: the only caller of the router's `apply_panel` outside tests is startup `ensure_panel`, which logs the error and does not abort. A temporary Discord error at startup leaves the existing panel unchanged until the next start, as in the LFG twin. `serversync` does not call it.
- One earlier test run was stopped at the two hour background limit while waiting for a test database slot; the numbers above come from completed runs.

## Changed test expectations

- `router_interface_panel_wird_idempotent_ueber_kv_gepflegt`: a failed edit ("missing") used to expect a second post. That was finding 11. Now a 500 is an error with one post, and only a 404 posts again.
- `applied_seat_release_without_a_reply_is_not_lowered_again` and `new_lurker_during_a_pending_release_gets_exactly_one_seat`: asserted the removed in-memory `pending_seats`; they now assert the durable lane record.
- `leftover_lurker`, `unfinished_lurker_leave_is_finished_by_a_later_tick`, `lurker_seat_is_lowered_once_across_retries` and `failed_lurker_removal_is_reported_and_repeatable` seed the durable seat in their setup, because a row without a seat no longer lowers anything. Their assertions are unchanged.

New tests: restart between parking and lowering, raise applied without a reply, owner sets 2 and 1 while a lurker is present, unlimited lane, two lurkers in both leave orders, outside change and deleted lane, parked lurker end with a second click, router unreadable id, router unsaved id, lane search outside a lane.

## My own decisions (not specified by the brief or the user)

1. Parking a row releases its seat: the parked row carries no seat flag, the lane record carries the open reconciliation.
2. Seat decisions use a fresh REST read of the channel limit, not the gateway cache. Only a 404 means the lane is gone.
3. A limit set on purpose is noted in Postgres before the Discord call (`set_limit`), so it also wins when the reply is lost. During a database outage the limit change is refused.
4. Saving a preset while a lurker is present stores the owner limit without the extra seat.
5. `lower_user_limit` is renamed to `write_user_limit`, because it now raises too.
6. New user texts: `LFG_ERR_PUBLISH_LANE_KEINE_LANE`, `LFG_ERR_PUBLISH_LANE_MODUS_GEAENDERT`, `LURKER_END_DEFERRED_REPLY`.
7. A stored panel id that does not parse stays "no stored panel", as in the LFG twin and on main.

## Open points

- **For the integrator, before merging:** `origin/main` requires a row in `core.guild_table_registry` for every table (`jede_tabelle_steht_in_der_registry`, an ignored test that needs `CENTRAL_TEST_DSN`). The new table `voice.tempvoice_lane_seats` has none, because the registry does not exist on this branch. After merging `main`, add a plain `INSERT INTO core.guild_table_registry (schema_name, table_name, scope, ...) VALUES (...)` to `20261230150000` itself (it is applied nowhere yet; `guild_tables()` parses this form). Precedent for a table without `guild_id`: `voice.tempvoice_lane_tag_filter` is `guild` / `keep` with a reason.
- The migration was renumbered from `20261230130000` to `20261230150000`: `origin/main` meanwhile has `20261230130000_guild_lifecycle.sql`, and `fix/n5a-review` uses `20261230140000`. `origin/main` changed nothing in `dl-voice` since the merge base.
- Corrected after gate round 2: a change from outside the bot is now always recognised. The record stores the confirmed and the pending value instead of a range; see "After gate round 2" in `SWEEP-reliable-lanes.md`.
- Lurkers that exist before the migration hold no seat; a limit already raised for them stays as it is.
- The migration has not been applied anywhere except the test databases.
- LOW findings 14, 15, 16 are left as they are.

## Compared with the user's words

This package covers only voice lane reliability. It adds no design change, no new DM, panel or channel, and the ranked gate stays disabled. All design and server rework wishes are outside this package. The user message with image `26781.webp` (2026-12-22, 11:23 UTC) was not forwarded, so I could not check anything against it. I found no point where the brief contradicts the user's words for this part.
