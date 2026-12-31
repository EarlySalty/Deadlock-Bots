# OLD4C: coaching card pings and the way back from a DM block

Branch `earlysalty/coaching-pings-dm-return`, code commit `7f9966dda` (test extended in the following commit), base `18849b676`. Not gated, not merged, not deployed.

## Result

**Pings.** The coaching card builder now emits `parse: []` plus the requester, reserved coach and unavailable coaches. Live, `CoachingReqGlue` still replaces the field with the caller's `mention_users` (empty on the open card). `parse: []` also on the leave survey answer log (free text from a modal) and on the `!lfgtest` output (lane names). `ChannelSender` replies allow user mentions only, so `!smartping` still pings and no reply can ping everyone or a role.

**Correction to the triage claim:** the coaching card did not ping members live, because the glue in `wiring/modules.rs` overwrites the field on every card path. The builder change closes the gap at the source; the live gap was in the leave survey log.

**DM block.** Migration `20261231150000_dm_optin_lifts_retired_survey_optouts.sql` (with rollback twin): rows of the three removed surveys still block all DMs, but no longer hide the "Doch wieder Nachrichten erhalten" button. The own click sets those rows to `false` and clears the block. Any other opt-out source or a privacy block still refuses. No row is changed without a click, no message is sent.

**Affected:** 61 people (read-only count on production). All 61 are blocked by a retired row only, none has a privacy block. Production state allows the click path: suppression policy has an active key version, contract not yet switched, all 61 have an opt-out row with a consent generation.

## Proof

All runs remote via `cargo-slot`, DB tests via `test-db-run`, exit 0:

- clippy `-D warnings`, all targets: `dl-community`, `dl-discord`, `dl-bot`, `dl-central-db`
- `dm_gate_contract`: 8 passed, including `own_click_lifts_retired_survey_block_and_nothing_else_does`, which goes through the real opt-out click on an existing survey row first
- `dl-discord` lib: 112 passed, 4 ignored
- `dl-bot`: 703 passed in the main suite, 11 ignored
- `dl-central-db`: `delta_privacy_cutover`, `fresh_migrations_schema` (33, including the rollback tests), `migrated_schema_integrity`, `migration_grants_guarded`, `migrationsversionen_eindeutig`
- `dl-community` `coaching_requests`: 18 passed, including `karte_pingt_nur_die_gemeinten_ids`
- `cargo fmt --all -- --check`, `git diff --check`, `gitleaks` on the staged diff: clean

Not checked live: nothing is deployed.

## Open points

1. **Root cause of the ping class stays open:** raw sends still default to Discord's "parse all", so the next content send without `allowed_mentions` has the same hole. Follow-up: deny by default in the raw send helpers, callers opt in. That touches the changelog and the broker route `send_channel_message`, which rely on user pings today.
2. The button only appears after an affected person clicks an opt-out button on an old bot DM (the old survey "never" buttons count). There is no other entry point, and no message was sent to anybody.
3. Other opt-out sources still hide the button while active. Retention and concierge have live writers; for tournament, `user_profiles` and nudge no writer or re-enable path was found in this repo (same dead-end class). Out of scope here.
4. Integrator: the migration must run with the deploy; recheck that its version is still the newest before merging.
5. A member name containing a user mention can still ping that one user through `ChannelSender`. Not changed.
