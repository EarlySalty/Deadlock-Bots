# CCS request latency and vanishing permissions: root cause

Worker W2 (performance), branch `feat/ccs-ux-perf`. Brief: `Deadlock-Brain/.tasks/2026-11-25-community-clip-studio/UX-SPLIT-BRIEF.md`.

## Before (live, Caddy `ddc.access.log`, 2026-12-07 10:08 to 10:14, status 200, server time as logged by Caddy)

| Class | n | p50 | p95 | max |
|---|---|---|---|---|
| Static `.mjs` / `.css` | 25 | 324 ms | 592 ms | 1026 ms (`delta_web_vote_manage.mjs`) |
| HTML (`/{guild}/`, `ops.html`) | 5 | 283 ms | 302 ms | 302 ms |
| API (dashboard, review, owner, contests, clips, projects) | 70 | 351 ms | 1729 ms | 2891 ms (`/dashboard` 10:12:14) |

Unauthenticated requests on the same host answer in 1 to 3 ms, so Caddy, TLS and the axum stack are not the floor.

## Layer 1: mechanism (reproduced)

- The editorial `session` middleware (`rust/bin/dl-bot/src/community_clips_runtime/admin.rs`) calls `Members::fresh` for every request, static files included. `fresh` is a live Discord REST `GET /guilds/{g}/members/{u}`.
- Measured from this host with the bot token: 240 to 350 ms per call sequentially. Response headers carry `x-ratelimit-limit: 5` and `reset-after: 1.0`. A burst of 8 got five 429s. Plain RTT to discord.com is 160 to 190 ms.
- Read handlers called `fresh` a second time (`fresh_actor` in review, vote routes, submit and privacy bindings; `permission_tx` in owner). So many API requests paid two Discord round trips.
- A page load fires 5 to 8 parallel requests. Above 5 per second the bucket queues them in serenity, which produced the 1 to 2.9 s tails.
- The database is not the floor: the session lookup executes in 0.14 ms, `web_permission_revision` in about 4.5 ms cold.

## Layer 2: why it was possible

- `Members::fresh` was the only membership API. "Fresh" was used for both meanings: "must be live for a write" and "must be the current member for a read". Nothing offered a cheaper verified read.
- `host_guard` and `verified_guard` forced `no-store` on every response including immutable JS, so the browser re-fetched every module on every load, each paying the Discord call.
- The precedent `MEMBER_RECHECK_WINDOW = 60s` in `dl-community-clips-media/src/pg.rs` already accepted a 60 s window for media, but the web path never reused it.
- A `tokio::task_local` does not cross `spawn_blocking`. The media API and the review previews run their authority checks in `spawn_blocking` plus `Handle::block_on`, so a request scope set only in the async task was invisible there and `fresh` silently fell back to a live Discord call.

## Layer 3: why nobody noticed

- Local and test runs use a stub `Members`, so the Discord round trip never appears in tests.
- The first scope test only checked the async path; nothing asserted that a member check inside `spawn_blocking` sees the scope. `request_scope_crosses_spawn_blocking_and_block_on` in `member_cache.rs` now guards that contract.
- No latency metric exists for the editorial host; Caddy logs durations but nothing reads them.
- With one user the bucket rarely overflows. The tails appear only when several requests of one page load land in the same second.

## Layer 4: where else the pattern lives

| Site | Status |
|---|---|
| `session` middleware (every editorial request) | Fixed: GET/HEAD use the cache, other methods stay live. |
| `fresh_actor` / `authorized` in review.rs, delta_web_vote_routes.rs, delta_web_submit.rs, delta_web_submission_binding.rs, delta_web_publication_binding.rs, delta_web_privacy_binding.rs | Fixed: `fresh` inside a request returns the member the session middleware verified for the same guild and user in the same request (`task_local` scope `REQUEST_MEMBER` in `dl-community-clips-media/src/pg.rs`). No second Discord call. |
| Blocking media paths: `api.rs` `run` (preview, export, upload, sign, redeem), review.rs preview (`ReviewGate::allowed` via `block_on`), review.rs accept (scan proof, `approve_deadlock`, submission receipt), delta_web_submission_binding.rs preview, approve and `media_call`, c_media_wiring.rs submission receipt, team.rs storage health, delta_web_link_import.rs | Fixed: `spawn_blocking` did not carry the task-local, so `pg.rs` `member()` and `ReviewGate::allowed` called Discord live from the blocking thread. All request-path blocking calls now go through `e::pg::spawn_blocking_scoped`, which re-enters the scope with `sync_scope`, so every `block_on` future on that thread sees the request member. The preview and export body is read later on its own reader thread (`api.rs` `stream`), which rechecks access every 5 s; that thread now starts through `e::pg::spawn_thread_scoped` and carries the same scope. Paths without a session member (link import lease, public host) capture nothing and stay live. |
| Background `spawn_blocking` (a_media_consumer.rs, fanout.rs, mod.rs import and startup) | Not a request path: no scope exists, member checks there stay live. |
| `owner.rs` `permission_tx` | Fixed the same way. GET additionally no longer takes `lock_privacy_fence` or `FOR UPDATE`. |
| `owner.rs` `assign` (looks up another user) | Stays live by design: different user, write path. |
| `pg.rs` media `member()` and the receipt write `fresh` | Use the request scope through `spawn_blocking_scoped`. For POST, PATCH and other writes the scoped member is the live result the middleware fetched in this same request, so writes still get a live check. GET routes that write (the YouTube OAuth callback, which replaces the guild connection) carry the `WritesOnGet` marker layer, so the session middleware fetches them live too. All other session-guarded GET routes, including both preview streams, only read. |
| `membership_slots` semaphore (16, `try_acquire`) returning 503 Provider | Pressure removed by cache hits; behaviour unchanged. |
| `dl-discord` adapter `get_member` users elsewhere | Already prefer the serenity cache; not this pattern. |

## Fix

- `member_cache.rs`: per-user cache with one leader lookup per user, TTL `COMMUNITY_CLIPS_MEMBERSHIP_CACHE_SECONDS` (registered in `CommunityClipsOptions` and the settings catalog, default 60, range 1 to 300, values outside fall back to 60), successes only. Concurrent waiters receive the leader's result, errors included, so a slow Discord costs one lookup timeout per page load, not one per request. The map lock is a short std mutex: `store` and `invalidate` never wait for a remote call. Generations come from one process-wide counter, so a slot recreated after eviction never matches a generation captured before it. Live `fresh` results are stored only for users that already have a slot from an editorial GET, so public-host lookups cannot fill the map and evict editorial entries.
- Invalidation: `Runtime::watch_members` drops the entry on Discord role gained/removed, member remove and ban; a lagged event stream clears all entries. Events are best effort (role events need the old member in the serenity cache). The request member scope is valid for at most the same TTL counted from the start of the request (`configure_request_member_max_age`, one shared default `REQUEST_MEMBER_DEFAULT_SECS` = 60). A revoked role takes effect on ordinary read requests at the latest after the TTL (60 s by default, at most 300 s). A running preview or export stream rechecks access every 5 s. It uses the scoped member until the scope is TTL old; after that its reader thread is marked as a stream (`e::pg::in_stream`) and `Members::fresh` answers from the member cache (`verified(.., false)`), so a long stream costs one Discord call per TTL per user instead of one every 5 s. Inside a stream reader thread this cache answer also covers lookups of other users (the clip creator in the binding preview gate) from the first recheck on, with the same TTL bound. A stream opened without a session member has no scope, is not marked, and keeps checking live every 5 s. Bound for a revocation at time R: the scoped member came from a cache entry fetched before the request started, and the request started before that entry was TTL old, so the scope ends before R + 2 x TTL; any cache entry fetched before R is older than TTL from R + TTL on, so the cache answer the stream then gets was fetched after R. A stream therefore ends at the latest 2 x TTL + 5 s after the revocation (125 s by default), sooner when a role event drops the cache entry, and review and binding preview readers end 120 s after they open in any case. Every write is checked live, including GET routes marked `WritesOnGet`. Owner checks answer 503, not 403, when the database or Discord fails, on every owner route; only a real negative (not owner, not a member, unknown channel) answers 403. The same rule holds for the review preview and accept paths (asset lookup, submitter lookup, Deadlock approval, reviewer check), the team inbox `can_ack` and acknowledge lookups, and the login callback (member lookup, historical grant, privacy check, session insert), self status, withdraw, revoke and logout.
- Static assets: pages reference `./a/<content-hash>/<asset>`. Those responses carry `Cache-Control: private, max-age=31536000, immutable` and stay behind the same session and guild check. HTML and unversioned paths stay `no-store`. The `CacheableAsset` response marker is the only exemption from the `no-store` guards.
- One-round owner data: `GET /community-clips/owner/overview` (safety router, so it also answers while the studio is disabled) returns `config`, `uncertain`, `dlq` and `permissions`, each as `{state: ok|empty|error|forbidden, data}`. Config, uncertain and dlq need `safety_owner`; permissions needs `roles.manage` via `check_subject`, so a non-owner role manager gets only that section. A database error in the owner check puts config, uncertain and dlq in `error`, not `forbidden`. A permissions `Storage` error puts that section in `error`; any other permissions refusal (forbidden, unauthenticated, missing settings row) is `forbidden`. Status: a confirmed owner or a permission holder gets 200; a user who is neither gets 403; when the owner check or the permissions check failed transiently and no section is authorized, the endpoint answers 503 instead of guessing 403. The four reads run concurrently inside one request and share the one member check of the session middleware. Measured live DB execution for all four: 0.5 to 3 ms total. `directory` stays a separate request (it lives on W3's branch).
- Client side (`ops.mjs`, `studio.mjs`) is W3 territory and W3 is still editing those files. The one-round client loading and the vanishing-section fix are commit `fb9baf7d` on branch `feat/ccs-ux-perf-ops` (on top of W3's `91400acc`), handed to W3 to fold in. They are not part of `feat/ccs-ux-perf`.

## Vanishing "Explizite Rollenberechtigungen"

### Mechanism (reproduced)

- `ops.mjs` called `reset()` at the start of every `refresh()`, on every `visibilitychange` (tab hidden), and in the outer catch. `reset()` empties every section.
- `refresh()` then loaded sequentially: dashboard, review, review/web, owner trio, permissions, contests. The permission editor rendered second to last.
- Live log 10:11:05, 10:11:59 and 10:12:48 shows refreshes without a page load (tab return or mutate). Each time the editor was gone until 10:11:10.6, 10:12:02.2 and 10:12:51.3, that is 3 to 5.3 s.
- Harness with the real origin/main `ops.html` and modules in Moli, mock endpoints at live latencies, one 300 ms tab switch:
  - normal: editor visible at 2.7 s, then absent from 2.8 s to 5.7 s;
  - slow permissions (1.7 s, live tail): absent from 3.8 s to 7.7 s;
  - contests answering 500 once: editor appears, then disappears for good (outer catch calls `reset()`);
  - one permission row with `configure`, `roles.manage` or `targets.manage` (actions the server enum has, the page list lacked): the whole owner area never renders, status "Berechtigungsstand ungültig". Live rows today use only known actions, so this was latent.

### Why possible, why unnoticed

- Error handling and refresh were page-global: one failing step or one tab switch wiped all sections.
- The serial load chain only looked acceptable with fast responses; with Discord-bound handlers each step cost 300 to 1700 ms.
- No test or check ran the page with a tab switch or a single failing endpoint.

### Fix and after (same harness, commit fb9baf7d on feat/ccs-ux-perf-ops, for W3)

- No wipe on refresh or tab switch (tab hidden only stops preview videos). Each section has its own loading, empty and error state. 401 still clears the page.
- Permission editor visible at 1.1 s (2.1 s with slow permissions) and never absent afterwards in all four modes, including contests 500 and unknown actions.
- Empty states: "Keine ungewissen Discord-Effekte. Alle Discord-Aktionen sind bestätigt." and "Die Dead Letter Queue ist leer. Es gibt keine fehlgeschlagenen Vorgänge."

## Config GET while the studio is disabled (W3 open cause)

- `owner::router` (config GET/POST, panel) is merged only when `runtime.active()` (`COMMUNITY_CLIPS_ENABLED`). Inside it, config GET checked `owner()`, which also requires `guild_settings.enabled`. With the process active and the guild disabled, the owner got 403 exactly when settings were needed.
- d5743dc5 makes config GET use `safety_owner`; POST keeps `owner()`. With the process flag off the route does not exist at all, so `/owner/overview` (safety router, always mounted on the editorial host) carries the config section too.

## After: server side

- The client timings from the harness (studio data round 686 ms to 353 ms, ops page first full render 2.7 s to 1.1 s) belong to commit `fb9baf7d` on `feat/ccs-ux-perf-ops`, not to this branch. This branch changes only the server side.
- Before, live Caddy `ddc.access.log` (all CCS 200s up to 2026-12-07 noon): static p50 298 / p95 590 / max 1026 ms; API p50 349 / p95 1011 / max 2891 ms.
- After, warm (cache hit, every GET after the first per user per TTL, including media previews and review previews through the scoped blocking calls and the scoped reader thread, whose 5 s rechecks use the scope and then the cache): Caddy and axum floor 1 to 3 ms + session SQL 0.14 ms + in-memory hit + handler SQL (overview 0.5 to 3 ms measured live). Expected well under 50 ms for static and under 30 ms for API.
- After, cold (first GET per user per TTL, or after a role event): one Discord call, 240 to 350 ms, shared by all parallel requests of that page load (one leader per user, waiters share its result or error), so a page load pays it once instead of 5 to 8 times. Writes still make one live call each. Cold HTML can still be about 300 ms; the p95 target holds because cold requests are one per user per TTL.
- Cached GET path on the server: session lookup (0.14 ms execution) + in-memory member hit + the existing per-route DB queries. The Discord round trip (240 to 350 ms) is gone from every editorial GET after the first per user per TTL, media and review previews included.
- Live after-numbers need the deploy, which the integrator does. Same routes, same Caddy log:

```bash
sudo -n cat /var/log/caddy/ddc.access.log | python3 -c 'import sys,json;[print(int(j["duration"]*1000),j["status"],j["request"]["uri"]) for j in map(json.loads,sys.stdin) if "community-clips" in j["request"]["uri"]]' | tail -80
```

Targets: static under 50 ms, HTML and API p95 under 300 ms. The first GET per user per TTL still pays one Discord call.
