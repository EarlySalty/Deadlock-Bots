# DISCORD-REVOKE: Handle Discord scam-revoke button clicks

## Goal

Handle clicks on the `scam-revoke:<verdict_id>` button rendered on automatic Twitch scam-guard Discord cards, calling the existing Twitch internal revoke endpoint (`POST /internal/twitch/v1/scam-guard/revoke`) against the `origin/fix/promo-reads-by-id` contract.

## Boundaries (out of scope)

- No changes in `Deadlock-Twitch-Bot` (Twitch revoke route and card emitter are owned by `origin/fix/promo-reads-by-id`).
- No new token, secret, or HTTP client; reuse `TwitchApiClient` and existing `TWITCH_INTERNAL_API_TOKEN` handling.
- No changes to unrelated Twitch buttons (`SpamLearningHandler`, `CrewBanHandler`) or other `dl-bot` interaction handlers; list them as twins.
- No gate run, merge, or deploy (leaf worker handover on `fix/scam-revoke-button`).

## Acceptance criterion

Clicking `scam-revoke:<verdict_id>`:
1. Denies non-moderators, DMs, foreign guilds, and missing member/permission payloads fail-closed on every click without calling Twitch or editing the card.
2. Immediately acknowledges the Discord interaction via `needs_immediate_defer` before performing any Twitch HTTP call.
3. Sends `POST /internal/twitch/v1/scam-guard/revoke` with `{"verdictId": <id>}` and `X-Internal-Token`.
4. On `status == "revoked"`, marks the case completed, disables the card button, and shows the server `message` whenever `unbanned == false` (with an honest German fallback if `message` is absent).
5. On HTTP 503, leaves the button active and tells the moderator the case could not be read and to try again.
6. On transport/timeout/unexpected 5xx/unreadable 2xx responses, leaves the button active and explicitly states that the outcome is unknown.
7. Rejects concurrent and repeated double clicks without sending a second revoke POST to Twitch.

## Four cause layers

1. **Mechanism (reproduced by code inspection):** `dl-discord/src/adapter.rs:296` renders `ViewSpec::ScamRevoke` with `custom_id = "scam-revoke:{verdict_id}"`, while `dl-bot/src/main.rs` never registers a `"scam-revoke:"` prefix handler on `InteractionRouter`. Every click reaches `dl-discord/src/dispatch.rs:155`, logs `Kein Handler für Komponente`, and returns without acknowledging the interaction.
2. **Why it was possible:** The card emitter lives in `Deadlock-Twitch-Bot` (`scam_notify_impl.rs`), the broker/button renderer lives in `dl-broker`/`dl-discord`, and the click handler lived in legacy Python (`service/scam_revoke.py`). During the Rust port, `ViewSpec::ScamRevoke` was ported to `dl-broker` and `dl-discord`, while the click handler in `dl-bridges` and its registration in `dl-bot` were missed.
3. **Why nobody noticed:** `dl-discord/src/adapter.rs:1711` only tested button JSON rendering and `dl-broker/src/payload.rs:335` only tested `view_spec` parsing; no test clicked `scam-revoke:<id>` through `InteractionRouter` or `dl-bot` wiring.
4. **Where else the same pattern lives (twins outside this package):**
   - `dl-broker` `ViewSpec` variants: only `LinkButton` (URL, no click handler), `TwitchLiveTracking` (handled by `TrackingClickHandler`), and `ScamRevoke` (fixed here). No other unhandled `ViewSpec` variant exists.
   - `SpamLearningHandler` (`dl-bridges/src/twitch.rs:812`) and `CrewBanHandler` (`dl-bridges/src/twitch.rs:885`): sibling Twitch moderation buttons not in `needs_immediate_defer`, without in-flight double-click guards, and with `"Platzhalter"` error messages (`CrewBanHandler`) or `.unwrap_or(Value::Null)` body parsing (`TwitchApiClient::request`). Left untouched as out-of-scope twins.
