# Twin sweep before gate round 4

Classes of the round 3 findings, searched over every SQL literal in `rust/crates` and `rust/bin` that names a per-server table.

## A restriction anywhere accepts the whole statement

- Pattern: literals the old rule accepted and the per-reference rule reports, taken from the guard itself.
- Members: 12. The guard is fixed. No query is changed because this branch does not change `src`, so every member is exempt as a baseline line under its package.

| Member (file, hash) | Package | Exempt because |
|---|---|---|
| `dl-bot/src/vanity.rs` `700aaee1af49242b` | offen | `UPDATE` target is tied to the restricted CTE by `id` only |
| `dl-verbinder/src/main.rs` `3bb58bb8b97277a4` | P1 | restricted only through the view `activity.at_risk_members`; retention subquery filtered by user only; two tables without a `guild_id` column |
| `dl-verbinder/src/main.rs` `847f16b2b5cde07c` | P1 | two subqueries without a server restriction |
| `dl-verbinder/src/main.rs` `cd87dd9b80d61abf` | P1 | `activity.user_co_players` has no `guild_id` column |
| `dl-activity/src/lfg_freetext.rs` `2080aaaa501348e9` | P7 | `activity.user_activity_patterns` has no `guild_id` column |
| `dl-activity/src/survey_pulse.rs` `4d159b6f77fa3df5` | P7 | `bot.action_outbox` subquery filtered by user only; patterns table without the column |
| `dl-activity/src/survey_pulse.rs` `bb77e8afa0d6b07b` | P7 | `activity.user_activity_patterns` has no `guild_id` column |
| `dl-clip-studio/src/store/projects.rs` `4845ea999f7cca2b` | P22 | `clip_studio.project_items` has no `guild_id` column |
| `dl-community/src/concierge.rs` `6e2607acbc9b4dc6` | P10 | `UNION` branches are filtered outside the branch |
| `dl-community/src/concierge.rs` `889a1ae58870c991` | P10 | `EXISTS` subquery filtered by user only |
| `dl-community/src/faq.rs` `0d5261093a2a2a83` | P8 | `EXISTS` subquery filtered by user only |
| `dl-moderation/src/store.rs` `91b46146344ac632` | P9 | `activity.text_stats` and `voice.voice_stats` have no `guild_id` column |

## A value built from a guild column counts as a restriction

- Pattern: `guild_id = f(.. guild_id ..)` and the mirrored form, checked over the same literals.
- Members: 0 in `src`. The guard now rejects call, `CASE`, array and subquery forms, with cases.
