# Deadlock-Bots merge gate review after round four

- Round one stopped mechanically at a fixed PUG HTTP timeout. The next commit moved it into validated operating configuration.
- Round two found that the catalog help duplicated numeric bounds, the insert default differed from the migration backfill, and proposal members saw internal HTTP errors. The follow-up removed literal bounds, shared the legacy insert mapping, and sanitized those errors. It also supplied the requested cause record for the existing fix commit.
- Round three found withdrawn cards that stayed interactive and a regression that lost valid proposal rejection reasons. The fix reconciles withdrawn cards and preserves typed business rejections. It also sanitizes saved and generated plan parse failures and Discord card failures.
- Round four identified a previously missed PUG error-reporting sibling and partial rosters in long team cards. The previous PUG tests covered small rosters and authorization errors. The earlier team overflow test exercised menu reachability and missed the team roster display.

## Findings of round four (fixed in 42e76f22 and c0f50ca4)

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

## Root cause record, round fixes 2026-12-03

### PUG user columns missing from privacy export and erasure

- Mechanism: `turnier.captain_pick_pool.discord_id/picked_by` and `turnier.pug_requests.requested_by/requested_name/decided_by` were created without entries in `dl-community/src/privacy.rs`, so a member's export missed them and erasure kept them.
- Why possible: the privacy contract scanner `is_user_id_like_column` only matched `user_id` and `discord_id` style names. Actor columns ending in `_by` passed unchecked. `decided_by` was also forced non-null by the decision CHECK, so it could not be nulled.
- Why unnoticed: the scanner test was green because it could not see the class.
- Fix: the scanner now treats every `*_by` column as a user reference. The PUG tables are registered (requests and pool rows of the member are deleted, `decided_by` and `picked_by` are nulled). The unapplied migration relaxes the CHECK so `decided_by` may be null after a decision. `pug_anfragen_und_pick_pool_werden_exportiert_und_geloescht` proves export and erasure.
- Twins: 14 older `_by` columns surfaced by the wider scanner are listed in `legacy_actor_column_backlog()` and tracked in claude-config `orchestrierung/OFFENE-URSACHEN.md`: bot.customgames_tournament_teams.created_by, bot.tournament_periods.created_by, clips.clip_templates_global.created_by, coaching.coach_applications.reviewed_by, core.user_mod_tags.set_by, tierlist.meta_tier_history.changed_by, turnier.draft_actions.taken_by, turnier.draft_sessions.started_by, turnier.match_casters.assigned_by, turnier.match_result_reports.reported_by, turnier.match_result_reports.resolved_by, turnier.tournament_casters.assigned_by, turnier.tournament_presets.created_by, turnier.tournaments.created_by. A test fails once any of them is registered, so the list cannot go stale. `coaching.suggestion_log.respond_by` matches the name pattern but is a TIMESTAMPTZ deadline, so it sits in the allowlist instead.

### Retired team card stayed active

- Mechanism: `pugglue/sync.rs` `retire` skipped `Slot::Teams` on purpose to keep the public team post, but never edited it, so a deleted or archived tournament left an active roster card.
- Why possible: keeping the post and closing it were treated as one decision.
- Why unnoticed: the retire test asserted only that request and lobby messages were deleted.
- Fix: `close_teams` edits the card to `retired_teams` (no components) and then drops the anchor. Test `gone_entities_delete_messages_and_anchors_and_close_team_posts`.
- Twins: every other slot in `retire` deletes its message; the request card and captain pick card were checked and are deleted. The guest pick filter in `render.rs` and `handler.rs` was the same id-shape class as the Turniere guest fix.

### Guest players shown as "Unbekannt" on the captain pick card (round five)

- Mechanism: making guests pickable put negative ids into team member lists, but `pick_team_blocks` and the "ist dran" header rendered members with `person(member, None)`, so guests had no name source.
- Why possible: three render sites resolved member ids, only `team_block` looked names up in `tournament.players` and the pick pool.
- Why unnoticed: pick tests used only Discord snowflakes as team members and captains.
- Fix: one `member_label` resolves every member id through mention, then `tournament.players`, then the pick pool; all three sites use it. Test `captain_pick_card_names_guest_members_and_guest_captains`.
