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
