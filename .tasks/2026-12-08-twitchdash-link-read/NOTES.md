# twitchdash read access to verified Twitch links (2026-12-08)

Why: the Twitch dashboard (role twitchdash) must resolve a Discord dashboard session to its verified Twitch account for Community-Clips (Twitch-Bot branch fix/ccs-page-signed-out-20261208). Integrator decision: least privilege, view only.

- New view core.verified_twitch_links (security_barrier): discord_id, twitch_user_id, verified, updated_at; only platform twitch, verified, no privacy tombstone.
- SELECT only on the view for twitchdash, guarded by role presence. The migration also revokes the column SELECT on core.discord_platform_connections that 20261111120000_supporter_sources.sql granted (live on 2026-12-08: platform, platform_user_id, discord_id, verified). Twitch-Bot main has no query on that table, so nothing reads it today.
- Test platform_connections_roundtrip::twitchdash_liest_nur_verifizierte_twitch_verknuepfungen on ionos throwaway DB: 6/6 passed, plus migration guard and version tests. Gate round 1 fix: the test now applies the production column grant before the migration and asserts no column privilege remains.
- Must merge and deploy (dl-bot, migration applies) before the Twitch-Bot branch deploys. Gate only after 06:00.

## Gate round 1 twin sweep

- Class "role keeps an older grant the migration claims to remove". Pattern: every GRANT or REVOKE in `git diff origin/main...HEAD` and every earlier migration line granting to the same role. Members: 1 (twitchdash on core.discord_platform_connections from 20261111120000_supporter_sources.sql), fixed by REVOKE ALL. twitchdash grants on core.supporter_sources are exempt: they are its supporter write path and this branch makes no claim about them.
- Class "privilege assertion that cannot fail". Pattern: every `is_err()` privilege probe in the branch tests. Members: 1 (base-table SELECT probe), kept and backed by has_any_column_privilege; mutation run without the REVOKE fails at that assertion.
