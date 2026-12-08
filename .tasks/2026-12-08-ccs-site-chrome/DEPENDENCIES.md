# Clip Studio chrome: assets and routes outside this repository

The Clip Studio pages in `service/static/community-clips/` use the main site header, menu and footer. Their styles, script and logo come from the Website repository (`dl-brand/`), which Caddy serves under `/brand/` on deutsche-deadlock-community.de. The links point at main site pages.

## Release order

1. Website branch `feat/ccs-site-chrome-20261208` merges and deploys first. It ships `dl-brand/site-chrome.css` (header, footer, menu lever placement for `.ccs` pages) and the same chrome on the static Clip Studio pages.
2. Only then this dl-bot release goes live. Proof before the dl-bot swap: `curl -sI https://deutsche-deadlock-community.de/brand/site-chrome.css` returns 200 `text/css`.

## Assets (live on 2026-12-08 before this release)

| Path | Status |
|---|---|
| `/brand/nav.css` | 200 text/css |
| `/brand/nav.js` | 200 text/javascript |
| `/brand/logo/wordmark.svg` | 200 image/svg+xml |
| `/brand/site-chrome.css` | 404 until step 1, then 200 |

## Footer links (live on 2026-12-08)

| Path | Status |
|---|---|
| `/`, `/blog/`, `/streamer/`, `/coaching/`, `/wohin/`, `/transparenz/` | 200 text/html (Website `dl-landing`) |
| `/twitch/datenschutz`, `/twitch/agb` | 200 text/html |
| `/twitch/impressum` | 302 to the legal access gate `/twitch/legal/access?next=%2Ftwitch%2Fimpressum`, same link as the main site footer |
| `/community-clips/self/` | 303 to `/community-clips/login?next=self` (`navigation.rs:106-107`, `admin.rs:760`) |
| `/community-clips/privacy/` | 200 (Website `dl-landing/community-clips/privacy/`) |
