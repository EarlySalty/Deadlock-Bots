# twitchdash read access to verified Twitch links (2026-12-08)

Why: the Twitch dashboard (role twitchdash) must resolve a Discord dashboard session to its verified Twitch account for Community-Clips (Twitch-Bot branch fix/ccs-page-signed-out-20261208). Integrator decision: least privilege, view only.

- New view core.verified_twitch_links (security_barrier): discord_id, twitch_user_id, verified, updated_at; only platform twitch, verified, no privacy tombstone.
- SELECT only on the view for twitchdash, guarded by role presence; no access to core.discord_platform_connections.
- Test platform_connections_roundtrip::twitchdash_liest_nur_verifizierte_twitch_verknuepfungen on ionos throwaway DB: 6/6 passed, plus migration guard and version tests.
- Must merge and deploy (dl-bot, migration applies) before the Twitch-Bot branch deploys. Gate only after 06:00.
