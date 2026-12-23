# Integrator sweep before the gate run after round 3

Checked over `git diff origin/main...HEAD` at `3227b0643`, independent of the fixer. Fixer's member lists: `FIX-GATE-R4-RESULT.md`. Earlier classes: `SWEEP-R1.md` to `SWEEP-R3.md`.

| Class | Search | Members | Result |
|---|---|---|---|
| T page answer waits for a remote call | `reqwest`, `.send()`, `broker_http`, `fresh_guild_stats`, `known_public_links` in `dl-dashboard/src` | 1 remote call, 2 callers, 1 cache reader | `fresh_guild_stats` is called only by `/api/server-stats` (`server_stats.rs:108`) and the public stats route (`public.rs:136`). The page answer reads `known_public_links` from memory. Fixed |
| U external script before the first view | `<script src`, `<link`, `@import`, `cdn.`, `jsdelivr` in `dashboard.html` | 2 own scripts with `defer` | no external host left; the chart library loads on demand from `/assets/`. Fixed |
| V tab visible before it is complete | `wird geladen`, `Lade `, `Lädt`, `Noch nicht geladen`, `tab-loading` in `dashboard.html`, `visual-brain.js`, `operating-config.js` | 1 hit | `dashboard.html:5243` is a match state from the data, exempt. Fixed |

## Visual check

`pruefen.mjs bots-dashboard`, all ten tabs at 390 and 1440 px, 20 shots, 0 findings. Time to `domcontentloaded` 849 to 1497 ms at a system load of about 15; the fixer's before and after comparison is in `FIX-GATE-R4-RESULT.md`.

T3 preview browser, all ten tabs at 390 px: all 13 charts drawn, every table stacked, sideways scroll 0. The capture tool draws no chart, so this was checked in the T3 browser.

The preview tool in claude-config now serves the chart library, fills the two scrim parts and lists all ten tabs.

Not checked here: the real Rust server with live data and the chart file through the proxy, which happen after the deploy.
