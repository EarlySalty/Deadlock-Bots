# Fix brief, package C, after gate round 4 (manager round 1 of 4)

Findings and the Gate-Manager's instruction: `GATE-R5-FINDINGS.md`. Branch `clips/admin-dashboard`, this worktree.
Rules: the global CLAUDE.md. If the class comes back once more, the Gate-Manager stops the branch.

## Class

A view must never be visible while a part of it still waits for its first content. No exemption by wording: a sentence
such as "erscheint, sobald sie bereit ist" is a placeholder.

Search: every request that starts because of a tab (`startLoads`, `startBrainMap`, `show`, `boot`, `renderPageData`,
the pollers, `operating-config.js`, `visual-brain.js`, `insights`), and every text in the markup or script that is
shown before the data it stands for ("sobald", "geladen", "bereit", "geprüft…", "erscheint", empty shells with
disabled controls). List every member.

Known members: Steam settings card (`operating-config.js:290`, exempted in d47027eee so that a slow Steam service would
not hold the tab), knowledge map with its source state, game knowledge and knowledge status in the tab "Zweitgehirn".

## Required behaviour

1. Each tab has one gate: it opens in one step when every part has its content or its final error text. `complete`
   from the page data counts only if really every part of that tab was delivered; otherwise the tab is seeded.
2. Each part has a time limit for the first opening (pick one value, well under the general request limit, and give
   the reason in the result). At the limit the part ends in its error text with a working "Neu laden". A late answer
   must not shift an open page by itself: it is taken on the next reload or the next opening of the tab.
3. The knowledge map needs a visible, sized container to draw. Load its data before the tab opens and draw it in the
   same step in which the tab becomes visible, inside a container whose height is already reserved.
4. Remove every placeholder sentence from the markup; an element without content yet is empty, because it is never
   visible in that state.
5. LOW from the gate: when `loadAll` fails temporarily after figures were shown, keep the last figures and charts with
   a dated hint, as the audit, project and brain tabs do. A refusal (401, 403) still clears them.

Do not reintroduce: a page request waiting for remote or uncached service calls; a blocking external script; a wrong
sign-in header; a tab that can never open when a service hangs; a settings draft lost by a reload.

## Edges

Steam or Discord service slow, hanging, 5xx, 401, 403, both at once; knowledge map slow or script missing; direct
address `#betrieb` and `#brain`; fast switching between two tabs that both still load; reopening a tab after a timeout;
settings with an unsaved draft; empty answers.

## Guard and checks

- Extend `scripts/test_dashboard_ui.cjs` with one generic test over all ten tabs: hold back each request a tab starts,
  one at a time, and require that the panel is not visible until it settles or hits the limit; after opening, no
  further change of the panel's content without a user action or a regular refresh. New tabs or requests must be
  covered without editing a list. Show that it fails against `abee14d05`.
- Browser at 390 and 1440 px in the T3 preview browser with delayed answers, for all ten tabs: layout shift after
  opening measured, not guessed. Preview server: `bots-dashboard-preview.mjs` in
  `/home/nathanael/Documents/claude-config/tools/sichtpruefung` (`--repo`, `--port`); then `produkt.mjs` over all pages.
- Rust checks only if Rust changes; database tests only on ionos through `test-db-run`; builds through `cargo-slot`.
- `git diff --check`, `gitleaks git --redact`. New commits, no amend. No gate run, no merge.

Write `FIX-GATE-R5-RESULT.md`: the member list with fixed or exempt and reason, the measurements, the proof. Publish
the branch to its remote and report: result, proof, open points, path.
