# Community Clip Studio external routes

The Clip Studio pages (`rust/bin/dl-bot/src/clip_studio/pages/mod.rs`) link to routes that dl-bot does not serve. They belong to the Website repo and the Caddy site `deutsche-deadlock-community.de`. This file is the contract; dl-bot adds no handlers for them.

| Route | Used for | Owner | Live check 2026-12-09 |
|---|---|---|---|
| `/brand/tokens.css` | colour and font tokens | Website | 200 |
| `/brand/nav.css` | brand navigation styles | Website | 200 |
| `/brand/nav.js` | brand navigation (`data-footer="false"`) | Website | 200 |
| `/api/auth/discord/login?next=<path>` | login button and gate notices | Website | 302 to Discord OAuth |
| `/beitreten/` | "Server beitreten" for signed-in non-members | Website | 200 |

Degradation: `static/ccs.css` declares the same token values under `:where(:root)`, which has zero specificity, so `/brand/tokens.css` wins when it loads and the pages keep colours and fonts when it does not. Without `/brand/nav.js` the page loses only the brand menu; the Clip Studio header with its own links stays. If one of these routes moves, change `pages/mod.rs` and this table in the same change.
