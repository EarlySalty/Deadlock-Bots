# Community Clip Studio external routes

The Clip Studio pages (`rust/bin/dl-bot/src/clip_studio/pages/mod.rs`) link to routes that dl-bot does not serve. They belong to the Website repo and the Caddy site `deutsche-deadlock-community.de`. This file is the contract; dl-bot adds no handlers for them.

| Route | Used for | Owner | Live check 2026-12-09 |
|---|---|---|---|
| `/brand/tokens.css` | colour and font tokens | Website | 200 |
| `/brand/nav.css` | brand navigation styles | Website | 200 |
| `/brand/nav.js` | brand navigation (`data-footer="false"`) | Website | 200 |
| `/api/auth/discord/login?next=<path>` | login button and gate notices | Website | 302 to Discord OAuth |
| `/beitreten/` | "Server beitreten" for signed-in non-members | Website | 200 |
| `/community-clips*` | public mount of all Clip Studio pages and `/community-clips/api/*` | Caddy, proxy to dl-bot `127.0.0.1:8809` | see evidence below |

Degradation: `static/ccs.css` declares the same token values under `:where(:root)`, which has zero specificity, so `/brand/tokens.css` wins when it loads and the pages keep colours and fonts when it does not. Without `/brand/nav.js` the page loses only the brand menu; the Clip Studio header with its own links stays. If one of these routes moves, change `pages/mod.rs` and this table in the same change.

## Evidence for the owners

- Caddy: branch `feat/ccs-rebuild`, commit `5b9efc2` ("route /community-clips to the dl-bot Clip Studio and drop legacy clip routes"), `hosts/v50671/Caddyfile` site `deutsche-deadlock-community.de`: matcher `@clip_studio path /community-clips*` proxies to `127.0.0.1:8809`, and `@legacy_clips` redirects old clip paths with 308 to `/community-clips/`. That branch passed its merge gate with ALLOW.
- Website: branch `feat/ccs-rebuild`, commit `66127cf`, `docs/internal/deployment.md` section "Externer Routenvertrag: Community-Clips": the Website serves nothing under `/community-clips*`, keeps `/brand/*`, `/api/auth/discord/login` and `/beitreten/`, and its preview proxies `/community-clips*` to `CLIP_STUDIO_ORIGIN` (default `http://127.0.0.1:8809`).
- dl-bot binds the port from `CLIP_STUDIO_BIND` (`rust/bin/dl-bot/src/clip_studio/mod.rs`) and serves every page under the `BASE` prefix `/community-clips`.

## Enforced probe in dl-bot

All five paths are defined once, as constants in `rust/bin/dl-bot/src/clip_studio/route_probe.rs` (`LOGIN`, `JOIN`, `BRAND_TOKENS_CSS`, `BRAND_NAV_CSS`, `BRAND_NAV_JS`); `pages/` only references those constants. dl-bot probes them against `public_origin` at startup and every ten minutes (2xx expected, a redirect for the login, redirects not followed) and keeps the result in memory. A failed probe changes behaviour:

- `GET /community-clips/api/health` answers 503 with `"ready": false` and `missing_routes` listing the failed paths (200 and `"ready": true` otherwise; `routes_checked` is false until the first full pass).
- The owner settings page `/community-clips/studio/einstellungen` shows the block "Fehlende Website-Adressen" with a German label and the path of each failed route.
- Member pages drop a button whose route failed: the login button in the header becomes "Anmeldung gerade nicht erreichbar", gate notices and the home hero show a German notice instead of "Mit Discord anmelden" or "Server beitreten", and downloads no longer redirect to a dead login.

Before the first probe finishes every route counts as present, so a slow startup never hides the buttons.

## Live proof 2026-12-09 (round 5)

`curl` against `https://deutsche-deadlock-community.de`, redirects not followed:

| Route | Status |
|---|---|
| `/api/auth/discord/login` | 302 to `discord.com/api/v10/oauth2/authorize` |
| `/beitreten/` | 200 |
| `/brand/tokens.css` | 200 |
| `/brand/nav.css` | 200 |
| `/brand/nav.js` | 200 |
| `/community-clips/` | 200 |

Proxy location: Caddy repo `/home/nathanael/repos/Caddy`, branch `feat/ccs-rebuild`, `hosts/v50671/Caddyfile` lines 567 to 574 (`@legacy_clips` 308 redirects, `@clip_studio path /community-clips*`, `reverse_proxy 127.0.0.1:8809`); `/brand/*` at line 1014 (`handle_path /brand/*`), `/beitreten` at line 586.

Serving these routes from dl-bot or moving the proxy rule into this repository is an architecture decision for the user and is not part of this change.
