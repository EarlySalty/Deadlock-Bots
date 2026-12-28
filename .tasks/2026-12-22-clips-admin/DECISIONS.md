# Decisions

Owner, 2026-12-22, verbatim: "Alles fertig stellen das wir das durch testen können und auch alle uis usw mal durch gehen die müssen sauber sein"

| # | Question | Decision | Source |
|---|---|---|---|
| 1 | Finish publishing and voting? | Yes | owner |
| 2 | Where does the team work on clips? | Decide only in the studio; `/admin` gets counts and a link | our recommendation, not contradicted; revert: drop the block |
| 3 | How far does the UI work go? | Every studio page and every `/admin` page | owner ("alle uis") |
| 4 | Look of `/admin` | Studio look (tokens of `ccs.css`) | our recommendation, not contradicted; revert: token block in `dashboard.html` |
| 5 | Old contest code | Remove, as decided on 2026-12-09 (items 15 and 22) | owner |
| 6 | Where does the clip title in „Meine Clips“ come from (U6)? | New nullable column `clip_studio.clips.title`, filled from the yt-dlp metadata at download. No backfill: existing clips and direct uploads show their source as before. The title is personal data of the clip and is erased and exported with it | implementer; revert: `own_title` returns the source, the column may stay |

OPEN, need an explicit yes: go-live (merge and deploy of the packages), dropping the old contest and CCS tables, deleting the leftover test view row, linking the page publicly in the website menu.
