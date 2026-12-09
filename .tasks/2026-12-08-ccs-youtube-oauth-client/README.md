# CCS YouTube connect: Google "401 deleted_client"

Goal: the owner YouTube connect on /community-clips/owner uses the same live Google OAuth client as the Twitch social media dashboard.

Acceptance: dl-bot reads GOOGLE_OAUTH_ID + GOOGLE_CLIENT_SECRET as one pair, logs "CCS YouTube OAuth client accepted by Google" after restart, and the authorize URL with the CCS callback reaches Google's sign-in page.

## Cause layers

1. Mechanism (reproduced 2026-12-08): `google_client()` read YOUTUBE_CLIENT_ID / YOUTUBE_CLIENT_SECRET. Token endpoint probe with a bogus code: that pair returns 401 `deleted_client`; GOOGLE_OAUTH_ID + GOOGLE_CLIENT_SECRET returns 400 `invalid_grant` (client live); mixing GOOGLE_OAUTH_ID with YOUTUBE_CLIENT_SECRET returns 401 `invalid_client`. All three names live in the same Infisical project, env prod, path `/`, which the dl-bot FD3 snapshot loads completely, so only the code's key choice was wrong.
2. Why possible: CCS picked its own key names instead of the shared Google names. The Twitch bot already documented in tb-social-media/src/oauth.rs that YOUTUBE_CLIENT_ID holds an old client, but that knowledge lived in a code comment in another repo, and the stale YOUTUBE_CLIENT_* values stayed in Infisical as a trap.
3. Why unnoticed: `ready` only checked that the values exist, never that Google accepts them; no startup probe and no owner connect proof before go-live; `token_request` folded `deleted_client` into a generic "unavailable".
4. Twins: Deadlock-Twitch-Bot resolves ID and secret by independent fallback chains (tb-social-media oauth.rs, tb-dashboard-api plattform_oauth.rs), which can pair a GOOGLE id with a YOUTUBE secret if one GOOGLE_* value goes missing. Stale YOUTUBE_CLIENT_* in Infisical. Both recorded in OFFENE-URSACHEN.

## Fix

- dl-core secret allowlist: GOOGLE_OAUTH_ID, GOOGLE_CLIENT_SECRET instead of YOUTUBE_CLIENT_*; no fallback to the dead pair.
- Startup probe (non-blocking): invalid_grant = live (info), invalid/deleted/unauthorized_client = rejected (error, `ready` false, start refused with schluessel_fehlt so the owner sees the German notice instead of Google's error page), anything else = warn.
- `token_request` logs a rejected client as error.

## Redirect URI

Checked with Moli before deploy: the live client plus the CCS callback reaches Google's sign-in page; the same request with an unregistered callback path returns `Error 400: redirect_uri_mismatch`. The CCS callback is registered; no owner console step.

Existing connections: 0 rows in community_clips.youtube_connections, nothing to reconnect.
