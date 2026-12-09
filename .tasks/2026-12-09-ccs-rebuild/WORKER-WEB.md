# Worker WEB: Website removals, nav link, Caddy route

Brief: BRIEF-WEB.md. Worktrees `/home/nathanael/.worktrees/Caddy-ccs-rebuild` and `/home/nathanael/.worktrees/Website-ccs-rebuild`, both on `feat/ccs-rebuild` from origin, pushed, not merged.

## Caddy

### Reconcile (commit 08b2e13)
The repo and `/etc/caddy/Caddyfile` (dated 2026-12-07) had drifted in both directions. Live is the newer state: every repo commit up to ea09694 (partner one-time login, 2026-11-30) is already live. The items that exist only in the repo were present live in `Caddyfile.bak-docs-removed-20261109-121311` and gone by `Caddyfile.bak-20261130-partner-login`, so live dropped them on purpose. The reconcile copies the live file verbatim. The same goes for `partner-profiles.caddy`, which also drifted (live adds the `not file` guard and drops v1/v3/vergleich/vertriebler).
- Live only, now in the repo: the CCS blocks (8807/8808 plus static dist), turnier-preview, the brain chat split to 8088, the start/streamer redirect, the streamer_directory_slash snippet, try_files `=404` on streamer, werkzeuge, server-dashboard, the claude-account frame headers, `mail.naniderechte.cloud`.
- Repo only, dropped: `/dokus`, `/docs`, `/faq`, the streamer v1 redirect plus its comments, the `non_static_clip` partner guard, and the tb-vollreview Tailscale proxy (live serves `/srv/private-html/tb-vollreview`).

### Route switch (commit 5b9efc2)
- New: `@clip_studio path /community-clips*`. It strips `X-Internal-Token` and `X-Admin-Validated`, then `reverse_proxy 127.0.0.1:8809` with `flush_interval -1` (SSE), `X-Forwarded-For {remote_host}` and `X-Forwarded-Proto https`. Site-level `encode zstd gzip` and the general strict CSP (`@non_demo_embed`) apply, as for the neighbours. Clip Studio pages, `static/` and the API only use same-origin URLs (checked by grepping `clip_studio/pages`, `static`, `assets.rs`), so no extra CSP block is needed.
- Removed: `@ccs_user_backend`, `@ccs_editorial_paths`, `@ccs_editorial_guild` (8807/8808), `@ccs_static` (website dist), the 404 catch-all, the `/api/community-clips` path, `@clip_contest_paths` plus its CSP, the 12 `/clips*` paths in `@public_twitch`, `/clips /clips/*` in both `@non_demo_embed` lists, and `/clips/auth/*` in `dead_lock_oauth_redirects`.
- Own choice, not in the brief (veto possible): `/clips` and `/clips/*` redirect to `/community-clips/` with a **308**. Browsers cache this permanently.
- The admin host is unchanged; a test asserts it has no `community-clips`/8809 route.
- `tests/clip-contest.test.mjs` was renamed to `tests/public-routes.test.mjs`: the contest assertions were replaced by two assertions for "legacy gone plus redirect" and "one 8809 matcher, user host only"; the challenges, connect and collector checks stay. The workflow was renamed to `public-routes.yml` and points at the new file. `docs/clip-contest.md` was deleted.

## Website (commits b407350, 5eaec7e)
Removed (2385 lines):
- `dl-landing/community-clips/{index,submit/index,vote/index,privacy/index}.html`
- `dl-landing/src/community-clips.css`
- `dl-landing/src/delta-web-{client,client.test,media-retry,privacy,submit,vote}.mjs`
- `dl-brand/ccs.css`, `dl-brand/ccs-header.mjs`, `dl-brand/ccs-chevron.svg`
- the 4 Vite inputs, plus the `test` script in `dl-landing/package.json` (it only ran the deleted `delta-web-client.test.mjs`; no CI or script calls it).

Kept: `/brand/tokens.css`, `/brand/nav.css` and `/brand/nav.js` (the dl-bot page loads all three). The `shouldSkipPreferredSource('/community-clips')` skip in nav.js also stays.

Added:
- Nav: `{ label: 'Community-Clips', href: '/community-clips/', floor: 'K' }` after Helden. The letter K and the position are my own choice.
- `speculation.json`: `/community-clips*` excluded from prerender, like `/analyse*` and `/social-media*` (logged-in app with SSE). Prefetch is unchanged.

Backend handlers: the Website `builds/backend-rust` has no CCS handler. The only `clip` hits are clippy allows and a demo string. Remaining links to old CCS or `/clips` URLs in the Website: none outside the deleted files (grep over the whole repo without dist/node_modules).

### ddc_session cookie
`routes/auth.rs:152` issues `ddc_session` through `auth::set_cookie`. That function sets `Path=` from `AUTH_COOKIE_PATH` (default `/`, config.rs:176) and `Domain=deutsche-deadlock-community.de` from the request host. The unit's EnvironmentFile does not override `AUTH_COOKIE_PATH`/`AUTH_COOKIE_DOMAIN` (key-only count = 0). Live, the same function gives `ddc_pre_auth=…; Path=/; HttpOnly; SameSite=Lax; Max-Age=600; Secure; Domain=deutsche-deadlock-community.de` (curl on `/api/auth/discord/login?next=/community-clips/`). `normalize_redirect_path` accepts `next=/community-clips/...`. The actual `ddc_session` header needs a real login and has not been seen.

## What to prove live (after deploy and the Caddy reload)
1. `/community-clips/` returns dl-bot HTML. `/community-clips` redirects to `/community-clips/`. `static/ccs.<sha12>.css|js` are served `immutable` and gzip/zstd through Caddy.
2. SSE events arrive unbuffered through `encode`. Check with `curl -N` and a member cookie.
3. Upload resume with large bodies through Caddy, and Range requests (206) on clip media and posters.
4. CSP console clean at 390, 1280 and 2560 px, logged in.
5. `/community-clips/` on `admin.deutsche-deadlock-community.de` does not reach 8809.
6. `/clips` and `/clips/x` return 308 to `/community-clips/`. Old `/community-clips/submit|vote|privacy` links (Discord posts) now hit dl-bot. They return 404 unless dl-bot redirects them to `/einreichen`, `/abstimmung` and `/meine-clips`.
7. Ports 8807 and 8808 no longer listen.
8. The live `/brand/nav.js` shows the K floor. The deploy path for dl-brand (`scripts/deploy-devfeed-web.sh` compares nav.js) belongs to the Website deploy. `dl-landing/dist/community-clips` stays on disk until the next dl-landing build or clean; Caddy no longer serves it.

## Open points
- Caddy `tests/dead-lock-alias.test.mjs`: 3 tests fail. They fail the same way on untouched origin/master (baseline run on a git archive), and CI does not run this file. Cause not investigated (the alias routes contain reverse_proxy/file_server).
- The local `caddy adapt` and tests import the live `/etc/caddy/*.caddy` snippets, not the repo copies (the reconcile makes them identical).
- Nav at 390 px was not checked visually: Moli 1.1.14 has no viewport option. The panel list has `overflow-y: auto`. 1920x1080 checked, 15 floors fit.
- Commit language: my agent prompt asks for German commit messages, CLAUDE.md and both repos' history use English. I wrote them in English.

## Checks
- Caddy: `caddy adapt` ok; `sudo -n caddy validate` "Valid configuration" (after the reconcile and after the switch); `node --test tests/public-routes.test.mjs tests/turnier-cache.test.mjs` 13/13 pass; dead-lock-alias 3 fail as on the baseline.
- Website: `npm ci && npm run build` in dl-landing ok (no `dist/community-clips`); `node --check dl-brand/nav.js` ok; `speculation.json` valid JSON. Moli screenshot of the open nav, served locally: floor K "Community-Clips" between Helden and Streamer, `href="/community-clips/"`.

## Branches
- Caddy (EarlySalty/caddy-config) `feat/ccs-rebuild` head 5b9efc2c5d53fec924cddc0d1c733df7172d553f, pushed. Checks: adapt and validate green, public-routes and turnier-cache green, dead-lock-alias red as on the baseline.
- Website (EarlySalty/Website) `feat/ccs-rebuild` head 5eaec7e5fd425e59b79e7752366fb7e7ebec1e37, pushed. Checks: Vite build green, nav.js syntax ok, Moli nav screenshot ok.

## Gate round 1 fix

Website commit 66127cf (pushed), claude-config commit 42e6ca2 (local, main, not pushed).

- 2, 3, 4: `docs/internal/deployment.md` has a new section "Externer Routenvertrag: Community-Clips" (owner dl-bot behind Caddy on 127.0.0.1:8809, `/clips*` 308, legacy map via `LEGACY_REDIRECTS`, deploy order Caddy and dl-bot first, nothing under `/community-clips*` from this repo). `dl-landing/vite.config.js` proxies `/community-clips` and `^/clips(/|$)` to `CLIP_STUDIO_ORIGIN` (default http://127.0.0.1:8809) in dev and preview; without a studio the proxy errors instead of serving the homepage. `web.config` has no SPA fallback rule, so IIS returns 404.
- 5: prefetch rule in `dl-brand/speculation.json` now also excludes `/community-clips*`.
- 1: cause was a stale `website-mitglieder` target in `claude-config/tools/sichtpruefung/ziele.json` (old pages, belege on deleted website files and the old community_clips_runtime). It now walks `/` and `/community-clips/` in states anonym and mitglied; its server builds dl-landing, starts `dl-bot ccs-preview` on port+1 from `CCS_DLBOT_REPO` (default /home/nathanael/repos/Deadlock-Bots) and runs vite preview with the proxy; SIGTERM ends both (checked). Session belege point at `rust/bin/dl-bot/src/clip_studio/{auth,preview}.rs` on Deadlock-Bots origin/main, so the walk is only green once the dl-bot branch is merged (matches the deploy order).
- 6, 7: left as pre-existing LOW.

Proof: `npm run build` in dl-landing ok. Preview 5174 with ccs-preview 8809: `/community-clips/` 200 title "Übersicht · Community-Clips", `/community-clips/submit/` 308 to `/community-clips/einreichen`, with the mitglied cookie the page shows "Lena" and no sign-in button. `produkt.mjs website-mitglieder` with belege temporarily on `feat/ccs-rebuild`: 8 of 8 OK (2 pages x 2 states x 390/1280), RESULT walked 0 missing; with origin/main it reports the belege missing as expected. Moli screenshots at 390 and 1280 in the scratchpad `webshots/`, scrollWidth equals viewport.

Open: website nav itself is only visible through the gate config (plain `vite preview` does not serve `/brand/`); claude-config commit not pushed.
