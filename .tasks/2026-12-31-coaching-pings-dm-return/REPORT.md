# OLD4C: coaching card pings and the way back from a DM block

Branch `earlysalty/coaching-pings-dm-return`, code commit `7f9966dda`, base `18849b676`. Not gated, not merged, not deployed.

## Result

**Pings.** The coaching card now sends `parse: []` plus the requester, reserved coach and unavailable coaches. `parse: []` also on the leave survey answer log (free text from a modal) and on the `!lfgtest` output (lane names). `ChannelSender` replies allow user mentions only, so `!smartping` still pings and no reply can ping everyone or a role.

**Correction to the triage claim:** the coaching card did not ping members live. `CoachingReqGlue` in `wiring/modules.rs` overwrites `allowed_mentions` on every card path. The builder change closes the gap at the source; the live gap was in the leave survey log.

**DM block.** Migration `20261231150000_dm_optin_lifts_retired_survey_optouts.sql` (with rollback twin): rows of the three removed surveys still block all DMs, but no longer hide the "Doch wieder Nachrichten erhalten" button. The own click sets those rows to `false` and clears the block. Any other opt-out source or a privacy block still refuses. No row is changed without a click, no message is sent.

**Affected:** 61 people (read-only count on production). All 61 are blocked by a retired row only, none has a privacy block.

## Proof

All runs remote via `cargo-slot`, DB tests via `test-db-run`, exit 0:

- clippy `-D warnings`, all targets: `dl-community`, `dl-discord`, `dl-bot`, `dl-central-db`
- `dm_gate_contract`: 8 passed, including `own_click_lifts_retired_survey_block_and_nothing_else_does`
- `dl-central-db`: `delta_privacy_cutover`, `fresh_migrations_schema` (33, including the rollback tests), `migrated_schema_integrity`, `migration_grants_guarded`, `migrationsversionen_eindeutig`
- `dl-community` `coaching_requests`: 18 passed, including `karte_pingt_nur_die_gemeinten_ids`
- `cargo fmt --all -- --check`, `git diff --check`, `gitleaks` on the staged diff: clean

Not checked live: nothing is deployed.

## Open points

1. The button only appears after an affected person clicks an opt-out button on an old bot DM (the old survey "never" buttons count). There is no other entry point, and no message was sent to anybody.
2. Other opt-out sources (tournament, retention, concierge, nudge) still hide the button while active. Out of scope here.
3. The broker route `send_channel_message` keeps Discord's default, because internal services such as the changelog rely on user pings. Left unchanged.
4. Integrator: the migration must run with the deploy; recheck that the version is still the newest before merging.
