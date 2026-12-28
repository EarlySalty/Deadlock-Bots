# Integrator sweep before the second gate run

Checked over `git diff origin/main...HEAD`, independent of the fixer. The first gate run ended on a usage limit, so this is still round 1.
Class names and search patterns: `FIX-GATE-R1.md`. Member lists of the fixer: `FIX-GATE-R1-RESULT.md`.

| Class | Search | Members | Result |
|---|---|---|---|
| A | `loadPart(` and `catch` in `load*` | 19 loaders | fixed, covered by the UI script on 10 tabs |
| B | ids with `empty`, `Wird geladen`, `Wird geprüft` | 11 | fixed |
| C | `<table`, `createElement('table')` | 17 | all stack at 390 px |
| D | `_id` in `json!` and serialised rows | 43 Discord id fields | all strings; the other ids are database, hero, build, Steam or Twitch ids and exempt; no `Number()` on a Discord id in the page |
| E | `setInterval`, `createPoller` | 7 | fixed |
| F | status formatters and maps | 5 | fixed |
| G | flex and grid rules, two controls in a row, `<label>text<select or input>` | 9 fixed, 4 exempt by the fixer; 3 labels with inline text | one more found: "Zeitraum" touched its select on the voice tab, fixed with `.filter-row > label`; the two labels of the knowledge map already have a grid gap |
| H | raw `error`, `detail`, `message` values | all go through `failureText` or `rethrowFetchError` | no English server text or internals left in the page |
| I | placeholder words on overview and clips | 2 tabs | one loading state per section |
| J | font tokens | 2 fonts | served from `/fonts/`, load with status 200 in the preview |
| K | UI script | 10 tabs | passes |

## Visual check

T3 preview browser. All 10 tabs at 390 px and at a desktop width (1024, 1280 or 1440 px): no sideways scroll, no `undefined` or `NaN`, no cut text.

## Not run

`scripts/test_operating_config_ui.cjs` needs a separate Chromium, which is not approved on this host. The texts it waits for (incomplete answer, kept draft, discard and reload, saved, protected) were compared with `operating-config.js` instead and are all still present. The script was already outdated on `main`: it clicks a button "DeepSeek V4.1 Flash für Fireworks wählen" that exists neither there nor in this branch.
