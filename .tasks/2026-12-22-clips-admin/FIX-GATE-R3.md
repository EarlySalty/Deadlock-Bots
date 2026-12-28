# Admin dashboard: fix brief for gate round 2 (BLOCK on 9b4d463b1)

Full verdict: `GATE-R3-FINDINGS.md`. Classes A to Q (`FIX-GATE-R1.md`, `FIX-GATE-R2.md`, `SWEEP-R1.md`, `SWEEP-R2.md`) stay fixed.
`D` = `service/static/dashboard.html`, `R` = `rust/crates/dl-dashboard/src`.

## Classes

| ID | Rule | Search | Known sites |
|---|---|---|---|
| R | `/admin` is delivered complete. What the server already knows, or can read itself, is in the first HTML answer, not fetched afterwards. The start view (attention list and figures) and the clip counts come with the page and are visible at first paint, without "Wird geladen…". | every request started by page load in `D` (`ensureAuth`, every `runNow()` at script end, `startLoads('overview')`, `startLoads('clips')`): is its answer needed for the first view? | D 2615, 9560 ff. (`startLoads`, `activate`, `firstLoads`), R `web.rs` `index` and `spa` |
| S | The header shows the true session state in the delivered HTML: signed in (name, "Abmelden"), agent session ("Agenten-Sitzung beenden"), not signed in ("Mit Discord anmelden"). Exactly one of the three links is visible, the label text is the same before and after `/api/auth/me`, and a failed or slow check never adds a second link or a wrong sign-in link. | every `{{AUTH_USER_LABEL}}`, `{{DISCORD_LOGIN_URL}}`, `{{AUTH_LOGOUT_URL}}`, `authLoginLink`, `authLogoutLink`, `authAgentExitLink`, `authUserLabel` | D 2607 to 2611, 3957 ff., the `ensureAuth().catch` at the script end; R `render_spa` |

## Direction

- `index` reads the same data as the API handlers through shared functions (no HTTP call to itself, no second query), in parallel, with a time limit from the existing configuration or constants. The result goes into the page as one JSON data block. The browser renders it with the existing render functions, synchronously, before the first paint; polling starts afterwards and keeps visible data.
- A part that fails or exceeds the limit is left out. The page still comes, that one part shows its German error or is loaded by the existing way, and the others are visible at once.
- The rights are those of the API routes: a person or agent who may not read a part never gets it in the page.
- JSON inside HTML must not be able to close the script element or inject markup (`<`, `>`, `&`, U+2028, U+2029). Names come from Discord users.
- The answer now holds personal data: `Cache-Control: no-store`.
- A tab opened by click, or directly by its hash (the server never sees the hash), may show the one shared loading state. The start view and the clip counts may not, also not when `/admin#clips` is opened directly.
- Placeholder replacement must not run over already inserted values: a display name such as `{{AUTH_LOGOUT_URL}}` stays plain text.

## Edges to test

Signed in, agent session, not signed in with sign-in not enforced; name with `</script>`, quotes and placeholder text; empty attention list; zero clips; every single part fails; one part hangs until the limit; `/api/auth/me` answers 500, times out, or 401 after the session ended; refresh and polling after the first view; `#clips` opened directly.

## Acceptance

- `scripts/test_dashboard_ui.cjs` covers R and S and passes, node tests pass; `dl-dashboard` tests on ionos pass through the usual wrapper, with contract tests for the header states, the data block and its escaping; rustfmt and clippy for the changed crate clean.
- Looked at in the T3 preview browser at 390 and 1280 px in all three session states, with a slow and a failing `/api/auth/me`, start view and clips: no placeholder, no second link, no sideways scroll.
- `FIX-GATE-R3-RESULT.md` here: per class the search, the member count, each member fixed or exempt with a reason.

## Boundaries

No database on this host, no writing clicks on live pages, no gate run, no integration into the main branch, no deploy. New commits only, pushed to `clips/admin-dashboard`.
