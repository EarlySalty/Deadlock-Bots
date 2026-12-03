# Deadlock-Bots merge gate review after round four

- Round one stopped mechanically at a fixed PUG HTTP timeout. The next commit moved it into validated operating configuration.
- Round two found that the catalog help duplicated numeric bounds, the insert default differed from the migration backfill, and proposal members saw internal HTTP errors. The follow-up removed literal bounds, shared the legacy insert mapping, and sanitized those errors. It also supplied the requested cause record for the existing fix commit.
- Round three found withdrawn cards that stayed interactive and a regression that lost valid proposal rejection reasons. The fix reconciles withdrawn cards and preserves typed business rejections. It also sanitizes saved and generated plan parse failures and Discord card failures.
- Round four identified a previously missed PUG error-reporting sibling and partial rosters in long team cards. The previous PUG tests covered small rosters and authorization errors. The earlier team overflow test exercised menu reachability and missed the team roster display.

## Open blocking findings

- REAL. A malformed successful PUG response or a client error without the expected envelope can reach the generic reply without an operator log. An error classified as unexpected must log the status and reason category without logging the response body. Test malformed success, malformed client error and ordinary business rejection.
- REAL. Both public team announcements and captain pick cards silently cut long roster lists to one text component. Pack whole team blocks within the per-component and total message budgets, list only mentions that actually appear, and give members a direct route to the full roster when the Discord message cannot fit it. Test a roster that exceeded the old component cap and one that exceeds the total budget. Confirm whether the acceptance rule needs an in-Discord continuation for the latter.
- REAL. The gate's two derived cause findings refer to the unlogged PUG failures above. Resolve that shared path before the final round.

## Other review notes

- The contract checks for proposal rejection `detail`, PUG creation `created`, and the mirror filter can be settled from the companion Turniere handlers. These are contract checks rather than demonstrated incompatibilities.
- Blank preset labels, unavailable presets beyond Discord's option cap, recovery beyond the marker scan limit, and the old terminal captain status wording identify distinct reachable edge cases. They are outside the two blocking defects. Confirm which belong to the final pass.
- A repost after a very distant anchor loss, a second private page on a slow reply, repeated German wording, duplicated flag values and catalog constants, and coverage gaps in the missing-token fixtures are advisory. They do not prove a blocker in the deploy path.
- The identity sequence note needs a read-only check against live state before migration. Fresh and legacy schema upgrade tests already pass.

## Second opinion

Fable confirmed the two blockers and the single-message limit. Pack whole teams, list the omitted count, and link to the complete roster when the URL is valid. The announcement will ping only the players it shows. A second public message requires a separate anchor contract. The companion routes confirm both error envelopes, the creation flag and the mirror filter. The live preset table is empty and its identity sequence has no conflicting ID. The final pass also gives blank preset names a usable select label.
