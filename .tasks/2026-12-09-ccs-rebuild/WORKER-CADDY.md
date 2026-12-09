
## Gate round 3 fix

Commit c6b91ed on feat/ccs-rebuild (Caddy repo), pushed.

- 1, 2, 6, 7: `@legacy_clips` on both hosts now also matches `/website/clips /website/clips/*`; adapted JSON order on the main host: legacy redirect route 18, `/website*` route 81, fallback 110. On dead-lock.de the handle sits before `handle_path /website*` in the literal route block. Twin sweep over every `website/dist` root: /streamer* (already redirected), streamer_directory_slash (redirect only), /twitch/onboarding and /twitch/faq (other subtrees). Asset files under /streamer/clips/*.js stay reachable as static files; the HTML page is not.
- 3: Ursache block with all four layers in the commit message of c6b91ed.
- 4, 5: main-domain fallback is `error 404`; `handle_errors 404` serves `/etc/caddy/errors/404.html` with status 404. Source `hosts/v50671/errors/404.html` (brand tokens.css, nav.css, nav.js, link to /). Installed by README "Ändern → Live" (new scp + install -D lines) and the workflow. Admin host errors block unchanged (checked in adapted JSON).
- 8: workflow path filter adds both partner snippets, errors/**, dead-lock-alias test.
- 10: `/community-clips /community-clips/*` added to the main-host `@non_demo_embed` exclusion.
- 12, 14: dead-lock-alias test drops /docs/, /dokus/, /faq/ and /clips/ from the plain-redirect list and expects /clips/, /website/clips/, /website/clips/app.js to 308 to /community-clips/. The test file still fails on its pre-existing structural assertions (dead-lock.de is the English dashboard with reverse_proxy; HTTP root redirects to https dead-lock.de), same as at the merge base.
- Checks: `caddy adapt` OK; `node --test tests/public-routes.test.mjs tests/turnier-cache.test.mjs` 16/16 pass. Temp Caddy on a free loopback port: /docs/, /faq, /dokus/x answer 404 text/html with the page; Moli via CDP at 390 and 1280: no horizontal scroll, Sora font, gold 404, nav does not cover the text at 390 (screenshots in the session scratchpad p404-390.png, p404-1280.png). Live Caddy untouched.
- Left: 9/15 (SSE write timeout), 11, 13 as LOW.

## Gate round 4 fix

- Both hook findings (no sichtpruefung target, no product walk) fixed in claude-config, not in the Caddy repo; the Caddy repo needs no change.
- claude-config 0705ce0: opt-in `status_erwartet` per page in pruefen.mjs and produkt.mjs, so a designed error page is checked at its real 404 instead of being flagged as a bare response. Deviation beyond the brief: without it no 404 page can pass either tool. Default behaviour unchanged; test-aufraeumen, test-browserwache, test-bruecke pass.
- claude-config 4b50048: target `caddy-fehlerseite` (only this hunk committed; other sessions' uncommitted ziele.json edits untouched). Throwaway Caddy from a generated Caddyfile in a mktemp dir: admin off, auto_https off, 127.0.0.1:{port}; `/brand/*` from Website/dl-brand, `/` a placeholder start page carrying the recognition text, every other path `error 404` into `handle_errors 404` with root {repo}/hosts/v50671/errors, rewrite /404.html, file_server status 404. Pages /docs/ and /gibt-es-nicht, widths 390/1440 (product 390/1280), state anonym. deckt covers hosts/v50671/errors/ and .github/workflows/public-routes.yml.
- Proof: `node fuer-kritiker.mjs --repo /home/nathanael/.worktrees/Caddy-ccs-rebuild --range origin/master..HEAD` gives STATUS geprueft, 4 of 4 OK, PRODUKTPRUEFUNG gelaufen, 4 combinations without violation. Screenshots checked at 390 and 1440 (branded 404, nav, footer, no overflow): /home/nathanael/.claude/sichtpruefung/caddy-fehlerseite-20261209-212403/
- Not pushed (claude-config). Gate not run.
