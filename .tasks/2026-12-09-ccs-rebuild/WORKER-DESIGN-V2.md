# Worker report: Community-Clips design v2

Brief: `/home/nathanael/.worktrees/Deadlock-Bots-ccs-rebuild/.tasks/2026-12-09-ccs-rebuild/BRIEF-DESIGN-V2.md`
Branch: `worktree-agent-a6a522e381ef439d5`, on top of 588fedd0.

## What changed

- `static/ccs.css`: full rewrite on the v2 tokens, scoped to `.ccs` (body class). Warm noir background (grain SVG data URI, vignette, top glow, all `scroll` attachment), Barlow Condensed headings (uppercase, .06em tracking, Sora fallback), Manrope body, brass focus ring via `box-shadow: var(--focus)` on every interactive element, Art Deco hairline with center diamond above section heads, corner accents only on the hero card, reduced motion respected.
- `pages/mod.rs`: header with brand title plus "Zur Hauptseite" back link, community tabs, divider with "Team" label and team tabs (same role conditions as before), username plus brass role badge. Mobile: brand and user on row 1, community tabs on row 2, team tabs on row 3; tab rows scroll horizontally instead of wrapping. Shared helpers `icon`, `section_head`, `announce_url`, `empty_state`. Notices got the info icon.
- `pages/member.rs`: Übersicht hero with status banner (only when paused), the two existing CTAs, 3-step flow, "Neueste Videos" as 16:9 grid (1/2/3 columns) with ghost-frame placeholder. Einreichen paused and Abstimmung empty use the centered empty-state card with "what happens next" line, announce channel link (only when a channel is set) and "Zur Übersicht". Meine Clips: stats row, then clips, consent, then "Deine Daten" (crimson only on "Alles löschen").
- `pages/studio.rs`: header bar with joined "Projekt anlegen" form on the right, one filter toolbar (status, source, client-side search), card grid (1/2/3 columns). Einstellungen: two columns at 900px and up (left: switch "Clip Studio aktiv", roles, channels; right: texts, invite link and hashtags), sticky save bar with "Ungespeicherte Änderungen", failed jobs as `details.ccs-system`.
- `static/ccs.js`: dirty tracking for `form[data-dirty]` (input/change set it, a successful save clears it), page search over `.ccs-grid .ccs-card` with an empty note, Enter in the search field does not submit.
- `route_probe.rs`: logo, wordmark and alley probes removed; the world.css probe stays because the Barlow Condensed font-face comes from it.

Routes, form fields, `data-api` targets and behaviour are unchanged. The search input has no `name`, so the GET filter form submits exactly what it did before.

## Decisions and deviations to note

1. Stat "Stimmen" is not available: no store function counts a user's ballots (ballots are only read in voting and privacy export/erase). The middle card shows "Im Video" (own clips in state published) instead. Counts read "N+" when `list_by_creator` has a next page; the stats row only renders on the first page.
2. Studio search filters only the cards on the current page (client-side). The label says "Auf dieser Seite suchen".
3. "Zustimmung widerrufen" is now a normal button, not crimson, so crimson stays reserved for "Alles löschen".
4. The failed-jobs `details` is open when entries exist and closed when empty.
5. The nav.js elevator mobile placement lived under `.deadlock-world` in world.css. Since the body no longer carries that class, the same rule is copied into ccs.css under `.ccs` (max-width 600px). Sticky save bar and bulk bar sit at `bottom: 4.5rem` on mobile so the elevator does not cover "Speichern".
6. Thumbnails: with no poster, cards show the frame gradient. The preview fixtures have no media files, so posters 401/404 there and `img.ccs-thumb` in Meine Clips shows the broken-image outline. With real media this does not occur. No inline `onerror` because of CSP.

## Proof

Preview: `rust/target/verify/dl-bot ccs-preview --port 18431 --brand /home/nathanael/repos/Website/dl-brand`, sessions minted with the preview key (`scratchpad/tools/mint.py`).

Screenshots (not committed): `/tmp/claude-1000/-home-nathanael-repos-Deadlock-Bots/5b87eb54-d4b2-4f6e-82ec-d677c84cb0e2/scratchpad/v2/`

- anon, member, owner: home, submit, votes, mine, studio, 404 (anon/member), vote detail (member), settings (owner), each at 390 and 1440 (full page plus `-top` viewport).
- Extra widths: 360 (studio, settings, mine, paused home), 2560 (studio).
- Paused state after switching "Clip Studio aktiv" off in the UI and saving: `paused-home-*`, `paused-submit-*`. Dirty state: `settings-dirty-1440-*`.
- `scrollWidth == innerWidth` on every capture (360, 390, 1440, 2560).
- Dirty tracking measured in the browser: switch toggled gives `is-dirty` and visible hint; save returns "Einstellungen gespeichert." and clears the hint.

Checks: `cargo-slot clippy -p dl-bot --features ccs-preview` without dl-bot warnings, `rustfmt --edition 2021 --check` clean, `node --check ccs.js` clean, targeted `cargo-slot test -p dl-bot --features ccs-preview clip_studio`: 10 passed.

## Open points

- The Abstimmung empty state cannot be captured with the preview fixtures (two publications exist); it uses the same `empty_state` card as Einreichen.
- Moli quirk: some full-page captures of the later shots in a run render the page background as pure black below the header. A fresh capture of the same page renders the warm background (`scratchpad/bgt/bg-asis.png`); computed body background is `rgb(14,13,11)`. Capture artefact, not page CSS.
- At 360px the community tab row scrolls horizontally ("Meine Clips" is partly off screen until scrolled). No page overflow.
