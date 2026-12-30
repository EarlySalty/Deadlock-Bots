# Community Clip Studio external routes

The Clip Studio pages (`rust/bin/dl-bot/src/clip_studio/pages/mod.rs`) link to routes that dl-bot does not serve. They belong to the Website repo and the Caddy site `deutsche-deadlock-community.de`. This file is the contract; dl-bot adds no handlers for them.

| Route | Used for | Owner | Live check 2026-12-09 |
|---|---|---|---|
| `/brand/tokens.css` | colour and font tokens | Website | 200 |
| `/brand/nav.css` | brand navigation styles | Website | 200 |
| `/brand/nav.js` | brand navigation (`data-footer="false"`) | Website | 200 |
| `/api/auth/discord/login?next=<path>` | login button and gate notices | Website | 302 to Discord OAuth |
| `/beitreten/` | "Server beitreten" for signed-in non-members | Website | 200 |
| `/twitch/impressum` | "Impressum" link in the page footer | not verified | not checked |
| `/twitch/datenschutz` | "Datenschutz" link in the page footer | not verified | not checked |
| `/community-clips*` | public mount of all Clip Studio pages and `/community-clips/api/*` | Caddy, proxy to dl-bot `127.0.0.1:8809` | see evidence below |

Degradation: `static/ccs.css` declares the same token values under `:where(:root)`, which has zero specificity, so `/brand/tokens.css` wins when it loads and the pages keep colours and fonts when it does not. Without `/brand/nav.js` the page loses only the brand menu; the Clip Studio header with its own links stays. If one of these routes moves, change `pages/mod.rs` and this table in the same change.

## Evidence for the owners

- Caddy: branch `feat/ccs-rebuild`, commit `5b9efc2` ("route /community-clips to the dl-bot Clip Studio and drop legacy clip routes"), `hosts/v50671/Caddyfile` site `deutsche-deadlock-community.de`: matcher `@clip_studio path /community-clips*` proxies to `127.0.0.1:8809`, and `@legacy_clips` redirects old clip paths with 308 to `/community-clips/`. That branch passed its merge gate with ALLOW.
- Website: branch `feat/ccs-rebuild`, commit `66127cf`, `docs/internal/deployment.md` section "Externer Routenvertrag: Community-Clips": the Website serves nothing under `/community-clips*`, keeps `/brand/*`, `/api/auth/discord/login` and `/beitreten/`, and its preview proxies `/community-clips*` to `CLIP_STUDIO_ORIGIN` (default `http://127.0.0.1:8809`).
- dl-bot binds the port from `CLIP_STUDIO_BIND` (`rust/bin/dl-bot/src/clip_studio/mod.rs`) and serves every page under the `BASE` prefix `/community-clips`.

## Decision 25 (user, 2026-12-09, option A)

Login, join, the brand assets and the `/community-clips` proxy mount stay owned by the Website repo and the Caddy repo. dl-bot does not serve or duplicate them. The merge gate counts every path served by the Caddy repo's site block `deutsche-deadlock-community.de` on `origin/master` as served (gate change #39); the Caddy branch is merged before this branch. Recorded as decision 25 in `.tasks/2026-12-09-ccs-rebuild/DECISIONS-2026-12-09.md`.

## Caddy location (Caddy repo `origin/master` c5c7603, `hosts/v50671/Caddyfile`, site `deutsche-deadlock-community.de`)

| Route | Caddy location | Backend |
|---|---|---|
| `/community-clips*` | lines 566 to 578: `@legacy_clips` 308 redirects, `@clip_studio path /community-clips*`, `reverse_proxy 127.0.0.1:8809` | dl-bot Clip Studio |
| `/beitreten/` | line 586 in matcher `@landing`, served by `handle @landing` (line 607) | Website static build |
| `/brand/tokens.css`, `/brand/nav.css`, `/brand/nav.js` | line 1014 `handle_path /brand/*`, root `Website/dl-brand` | Website brand package |
| `/api/auth/discord/login` | line 1203 `handle /api/auth/*`, `reverse_proxy 127.0.0.1:8772` | Website auth backend |

## Monitoring probe in dl-bot

The probe covers six paths, defined as constants in `rust/bin/dl-bot/src/clip_studio/route_probe.rs` (`LOGIN`, `JOIN`, `BRAND_TOKENS_CSS`, `BRAND_NAV_CSS`, `BRAND_NAV_JS`, `BRAND_WORLD_CSS`; list `ROUTES`, lines 34 to 65). The footer links `IMPRINT` (`/twitch/impressum`) and `PRIVACY` (`/twitch/datenschutz`) are constants in the same file (lines 9 and 10) and are not probed. `pages/` references these constants. The probe is monitoring only: pages always render the normal login and join links, and health never answers 503.

- Every ten minutes dl-bot requests each route against `public_origin` (2xx expected, a redirect for the login, redirects not followed). One pass tries a route up to three times with a 5 s and 10 s backoff.
- A route counts as missing only after three consecutive failed passes (about 30 minutes). One success resets the count, so a single blip shows nothing.
- When a route reaches the threshold, dl-bot logs `Clip Studio: externe Route fehlt dauerhaft` once, the owner settings page `/community-clips/studio/einstellungen` shows the block "Fehlende Website-Adressen" with label and path, and `GET /community-clips/api/health` lists it under `missing_routes` (always 200).

## Live proof 2026-12-09 (round 6)

`curl` against `https://deutsche-deadlock-community.de`, redirects not followed:

| Route | Status |
|---|---|
| `/api/auth/discord/login` | 302 to `discord.com/api/v10/oauth2/authorize` |
| `/beitreten/` | 200 |
| `/brand/tokens.css` | 200 |
| `/brand/nav.css` | 200 |
| `/brand/nav.js` | 200 |
| `/community-clips/` | 200 |
