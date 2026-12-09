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

## Startup probe in dl-bot

`rust/bin/dl-bot/src/clip_studio/route_probe.rs` checks this contract from this repository. At Clip Studio startup it requests `/brand/tokens.css`, `/brand/nav.css`, `/brand/nav.js` and `/beitreten/` (expects 2xx) and `/api/auth/discord/login` (expects a redirect, redirects are not followed) against `public_origin`, in the background with the configured `http_timeout`. Each missing or unreachable route logs one error `Clip Studio: externe Route fehlt` or `... nicht erreichbar` with the URL; a reachable one logs `externe Route erreichbar`. The pages keep working either way. Live proof: `journalctl --user -u <dl-bot unit> | grep "externe Route"` after a restart shows five `erreichbar` lines.

The owners' gates and live checks remain responsible for serving these routes. A route change lands in Caddy or the Website first and in `pages/mod.rs` and this file in the same release.
