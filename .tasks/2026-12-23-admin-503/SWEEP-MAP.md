# Twin sweep after gate round 1 (knowledge map)

| Class | Search | Members | State |
|---|---|---|---|
| Raw group key shown to the user | `\.group` in `service/static/visual-brain.js` | result hint, detail meta line, search text, topic labels | all through `groupName`; grouping keys and comparisons keep the raw value on purpose |
| View placed without regard to overlays | `moveTo`, `fit(`, zoom buttons in `visual-brain.js` | fit, start view, zoom | all through `freeMapArea` and `placeMap` |
| Panel covers the toolbar | `top:` of results and detail panel per breakpoint in `dashboard.html` | desktop, up to 1023 px, up to 720 px | all start below the toolbar; toolbar stays on one row down to 360 px |
| Counted text with a wrong singular | `+ ' <plural noun>` in `visual-brain.js` | scope note, subtitles, evidence lines, source entries, unlinked documents | all through `counted` |
| `hidden` overridden by a display rule | `[hidden]` elements with a computed display other than `none` | `#brain-map-more` | fixed; no other element on the page |

Viewed with real map data (1500 nodes) in the preview browser at 1280, 900, 390 and 360 px.
