# World look for the login, callback, link and error cards

Goal: these cards share one card in `dl-webcore/src/card_page.rs`. Status codes, headers, links and texts stay. No CSP is loosened.

## Gate round 1: fonts and `LOGIN_PAGE_CSP`

Finding: `LOGIN_PAGE_CSP` in `dl-stats/src/auth.rs` has no `font-src`, so the browser refuses both embedded fonts for every member.

Classified as not a defect:

- Members reach this page only through Caddy. The site imports `ddc_shared_csps` (Caddy repo, `hosts/v50671/sites/ddc.caddy:55`, `snippets/security.caddy:152`), which replaces the CSP of the service. `/aktivitaet/auth/*` is not in its exception list.
- Measured on 2027-01-01: `https://deutsche-deadlock-community.de/aktivitaet/auth/discord/complete` answers 400 with exactly one `content-security-policy` header, and it contains `font-src 'self' data:`. Embedded fonts are allowed there.
- `LOGIN_PAGE_CSP` applies only when the service is called without Caddy. The card then uses its fallback fonts and stays readable.
- Adding `font-src data:` to the constant would loosen a CSP, which the task forbids, and would change nothing for members.
