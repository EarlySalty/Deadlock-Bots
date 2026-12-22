# Decisions

All OPEN. The brief says to wait for the owner, so the 20-minute default does not apply.

| # | Question | Recommendation | Reason |
|---|---|---|---|
| 1 | Finish publishing and voting (Twitch-Bot branch `feat/ccs-rebuild`)? | Yes, before promoting the page | Without it the path ends at the cutting package |
| 2 | Where does the team work on clips? | In the studio, with a "Clips" block in `/admin` | One place to decide; cutters may lack `/admin` access |
| 3 | Which area did the owner mean by "admin dashboard" (`/admin`, the studio, or the removed old studio), and does `/admin` take on the studio look or keep its own? | `/admin` takes on the studio look; clips, overview and Helden & Rollen first, other pages later | One look for the team, real defects first |

Later, not blocking: link "Community-Clips" in the site menu once question 1 is live; pause the clip quest until studio clips count.

Needs its own explicit yes: deleting the old contest's stored rows and the leftover test view row.
