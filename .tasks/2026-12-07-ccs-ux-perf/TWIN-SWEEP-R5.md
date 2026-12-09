# Twin sweep before W2 main gate round 3 (2026-12-07)

Scope: every file in `git diff origin/main...HEAD --name-only` (origin/main 93bbaf52). Touched runtime files: admin.rs, c_media_wiring.rs, delta_web_link_import.rs, delta_web_submission_binding.rs, delta_web_submit.rs, member_cache.rs, mod.rs, owner.rs, review.rs, team.rs, main.rs; media crate api.rs, lib.rs, pg.rs.

## Class 1: lookup or DB error turned into a denial (403), not-found (404) or conflict (409)

Search patterns, run over all touched files: `else { return denied()`, `else{return`, `let Ok(..) = .. else`, `is_ok_and`, `.is_ok()`, `.ok()`, `unwrap_or(false)`, `_ => StatusCode::FORBIDDEN`, `Err(_) =>` before a refusal, `e::Error::Provider` maps, and every `.fresh(`, `fresh_actor(`, `fresh_roles(`, `.verified(` caller across the whole runtime dir.

Rule: a Discord or DB failure answers 503; only a real negative answers 403 (not owner, not member, Discord 403/404 for a channel, approval refused, no grant); a missing row answers 404; a revision mismatch, a no-op update or a refused reconcile (`Invalid`, `StaleLicense`, `Uncertain`) stays 409. Every member-error map treats `Provider`, `Storage` and `Busy` alike.

| File | Members | Result |
|---|---|---|
| owner.rs | assign `fresh` (`member_refusal`), assign guild_settings lookup (now Err 503, None 404), retry tx/fence/owner FOR UPDATE/update/commit, configure tx/fence/revision/insert/commit, three `get_channel` lookups (`guild_channel`), missing bot id, config/uncertain/dlq reads, panel/confirm/retire_panel (`discord_refusal`), `fresh_roles` and `permission_tx` member maps | Fixed |
| owner.rs | :24 `allowed.unwrap_or(false)` after `map_err(|_| ())?`; :663 guild id parse; :669 `get_guild_roles` (already Storage); :718 commit (already Storage) | Exempt: `None` means no guild settings, a real negative; the parse is static config; the other two already answer 503 |
| review.rs | `authorized` member map, preview asset lookup, preview reader result, approve submitter `fresh`, both `fresh_actor` calls, `approve_deadlock`, `committed_status`, `resolve_operation`, `submit_from_discord_attested` | Fixed. Contract errors go through `contract_refusal`: `Storage` 503 and the error's own status otherwise, except `Unauthenticated` and `Forbidden`, which stay 409 because they concern the submitter, and `ops.mjs:17` drops the reviewer session on 401/403 |
| review.rs | `ReviewGate::allowed` (`?` propagates `e::Error`); accept scan and proof `Ok(Ok(..)) else 503` | Exempt: the caller now maps the error kind; the scan and proof paths fail closed to 503, never to a denial |
| team.rs | inbox `can_ack`, ack `found` lookup | Fixed |
| team.rs | :80 inbox read, :172 monitor `storage().ok()` | Exempt: :80 already answers 503; :172 is a background monitor, no response |
| admin.rs | session middleware `verified`; login callback member lookup, `historical_grant` (now `Result`), privacy `allowed`, session insert; self status, withdraw, revoke (`Storage` 503); logout delete | Fixed |
| delta_web_submit.rs | `fresh_actor` member map | Fixed |
| delta_web_submission_binding.rs | `resolve` uses `me`, which maps every non-negative to `Storage` | Already correct |
| c_media_wiring.rs, delta_web_link_import.rs, mod.rs, member_cache.rs, api.rs, pg.rs | `.ok()` hits are header/parse/config reads and test asserts | Exempt: no lookup before a refusal |

Outside the branch (files not in the diff): delta_web_privacy_binding.rs:120 `status` reads a Discord failure as "no reimport member" (a flag, not a denial); delta_web_privacy_binding.rs:330/392 and delta_web_publication_binding.rs:35 map only `Provider` to Storage (complete today, since `Members::live` and the cache return only `Forbidden` or `Provider`, but inconsistent with the touched files). Listed in `REVIEW-BACKLOG.md` and in claude-config `orchestrierung/OFFENE-URSACHEN.md`.

## Class 2: request member scope lost on a thread the request starts

Pattern: `std::thread::spawn`, `thread::Builder`, `spawn_blocking(` in request paths of dl-bot community_clips_runtime and dl-community-clips(-media). Members: api.rs `stream` reader thread; scan.rs, delta_media_provider.rs and ingress.rs spawns are test servers.

api.rs starts its reader via `e::pg::spawn_thread_scoped`, which marks the scope as a stream. After the scope is TTL old the reader's 5 s rechecks answer from the member cache (`in_stream` in `Members::fresh`), also for other users looked up in that thread. A revoked role ends a stream within 2 x TTL + 5 s (derivation in LATENZ-URSACHE.md). Guarded by `pg::request_scope_tests` (flag, member, expiry) and `member_cache::tests::stream_rechecks_answer_from_the_cache_instead_of_discord` (no Discord call inside a stream, live outside).

## Class 3: one default in two places

`unwrap_or(60)` for the membership cache, mod.rs twice: both use `e::pg::REQUEST_MEMBER_DEFAULT_SECS` via `membership_cache_ttl()`. Test fixtures keep literal 60 s.

## Low note: live member on GET routes that write

`build_with_web` layers the YouTube callback as `.layer(session).layer(writes_on_get)`, so `writes_on_get` is outer and sets the marker before `session` reads `needs_live_member`. `live_member_tests` covers the marker semantics. The DB-backed `callback_without_or_with_expired_session_redirects_to_login` builds the real router with an active runtime but covers only the no-session redirect; observing the live member call needs a logged-in session plus a Discord stub the runtime does not offer, so no router-level test for the marker order was added.
