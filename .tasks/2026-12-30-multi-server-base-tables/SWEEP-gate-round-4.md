# Twin sweep before gate round 4

Classes of the round 3 findings, searched over every SQL literal in `rust/crates` and `rust/bin` that names a per-server table.

## A restriction anywhere accepts the whole statement

- Pattern: literals the old rule accepted and the per-reference rule reports, taken from the guard itself.
- Members: 12, all added to the baseline with their package: `vanity.rs` 1, `dl-verbinder/src/main.rs` 3, `lfg_freetext.rs` 1, `survey_pulse.rs` 2, `clip-studio/store/projects.rs` 1, `concierge.rs` 2, `faq.rs` 1, `dl-moderation/src/store.rs` 1. None exempt, none fixed here (the branch does not change `src`).
- All 12 read an unrestricted per-server reference. One of them, the `clip_studio.project_items` subquery in `set_items`, filters by a project id only; that table has no `guild_id` column.

## A value built from a guild column counts as a restriction

- Pattern: `guild_id = f(.. guild_id ..)` and the mirrored form, checked over the same literals.
- Members: 0 in `src`. The guard now rejects call, `CASE`, array and subquery forms, with cases.
