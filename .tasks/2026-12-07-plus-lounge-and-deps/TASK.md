# Plus equals supporter (Discord side), 2026-12-07

## Goal

User decision 2026-12-04: "Plus and supporter are the same thing, no difference". Remove the leftover Plus code and config from Deadlock-Bots so `Server Unterstützer` is the single supporter concept.

## Boundaries

- No Discord write: no role, channel or permission is created, granted, changed or deleted (orchestrator correction 2026-12-07).
- `Server Unterstützer` (1483135384098570363) and its code stay untouched.
- Member identifiers stay out of git.

## Acceptance

- No Plus role, Plus category, `plus-lounge`/`plus-abstimmungen`, `PLUS_ROLE_ID` or `plus_role_id_from_lookup` left in the Discord bot code.
- The server-sync desired model no longer contains a Plus tier.
- `dl-server-as-code` and `dl-core` tests and the `dl-bot` build pass; the deployed release contains the change.

## Read-only live check (2026-12-07 ~01:01)

- Role `Plus`: does not exist live, 0 holders. No Plus category, no `plus-lounge` or `plus-abstimmungen`.
- Cause: the Plus tier (commit 4e5569af) only lived in the server-as-code desired model and required a bot role named `Deadlock Bot`; the live bot role is `Deadlock Master Bot`, so the rule always skipped with a preview warning and was never applied.
- `Server Unterstützer`: 20 holders of 3550 members. Nothing to delete or grant.

## Changes

- `dl-server-as-code`: Plus role, color, bot-role position logic, Plus category and channels, topics, `PLUS_ROLE_ID` env, `plus_role_id_from_lookup` and the Plus tests removed; two comments that only explained the Plus area removed.
- `dl-core`: the `supporter_plus_monthly_cents` line in the rejected-key test list removed. The key was never read; unknown keys stay rejected by the parser.
- Kept on purpose: `support_publish.rs` test asserting stored panel options with legacy `plus_monthly_cents` fail to parse (guards old DB rows). The Steam-Bot migrations `2026080701_steam_plus_subscriptions.sql` and `2026080801_steam_plus_priority_slots.sql` are applied migrations and are never edited.
- The Steam-Bot notes `.tasks/2026-12-04-plus-equals-supporter/` named in the brief do not exist on this host.

## Deploy (2026-12-07 02:39)

- Release `66bcc4d2` installed via `/opt/deadlock/bots/.install-plusremoved-20261207.sh`; only `dl-bot` rebuilt (sole dependent of `dl-server-as-code`), other binaries retained byte-for-byte from `3bca94c3`.
- `dl-bot` and `dl-web` run from `releases/66bcc4d2`, `journalctl -p err` empty, Gateway READY 02:40:05.

## Code scanning (Package C)

- GitHub Actions was disabled, which blocks default setup. Actions enabled with only GitHub-owned actions allowed (no workflow files exist); default setup configured, first run 47730538805 succeeded.
- Before: 28 open alerts. Dismissed as won't fix because the file no longer exists: 9 Trivy (`cogs/steam/steam_presence/package-lock.json`) and 1 Scorecard (`.github/workflows/lint-and-typecheck.yml`).
- Closed by the fresh analysis as fixed: 14 Python alerts on removed files and 3 JS alerts (`dashboard.html`, `visual-brain.js`).
- After: 22 open, none dismissed: 1 old JS (`js/bad-tag-filter`, `scripts/test_dashboard_ui.cjs:155`) and 21 new from the first Rust analysis:
  - `rust/hard-coded-cryptographic-value` x11: dl-verbinder `lib.rs` (5), dl-bot `pugglue/tests.rs` (2), dl-bot `coaching_seam.rs` (2), dl-community `team_applications.rs`, `community_clips_discord/reconcile.rs`.
  - `rust/cleartext-transmission` x4: dl-dashboard `oauth.rs` (2), dl-ai `lib.rs`, `tool_chat/anthropic_http.rs`.
  - `rust/non-https-url` x4: dl-token-secrets `lib.rs` (3), dl-unit-failure-notify `secrets.rs`.
  - `rust/cleartext-logging` x2: dl-community `coaching_rework/launch_plan.rs`, dl-central-etl `tests/etl_barrier.rs`.
- The new Rust alerts are not triaged here; they need a separate review.
