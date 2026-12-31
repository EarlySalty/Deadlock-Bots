# Sweep

## 1. Person columns that a check calls handled without code behind it

Class: a column of this branch that can hold data about a person must be exported and erased by code, or a check must report it as open.

Search rule: every column that a migration of this branch adds (`20261231120000` to `20261231120700`), read by hand. The name filter of the guard only finds `discord_id`, so it is not enough. Second rule: every `out.insert` in `privacy_user_table_columns()` of `dl-community/src/privacy.rs`, checked for an erase and an export statement.

Four person columns, all fixed the same way: listed in `PERSONAL_COLUMNS_WITHOUT_WRITER`, no longer called handled, and `dl-clip-studio/tests/person_columns.rs` turns red when a program or migration writes one of them.

| Member | Result |
|---|---|
| `clip_studio.person_requests.discord_id` | fixed, this was the finding |
| `clip_studio.person_requests.twitch_ids` | fixed; the name filter does not see it |
| `clip_studio.license_versions.rights_holder` | fixed; same |
| `clip_studio.license_versions.rights_contact` | fixed; same |

Exempt: `clip_studio.twitch_state.channel_name` is the public name of the channel a server connected and leaves with the server. The other new columns hold servers, channels, states, counters and times.

Nine hand-written entries of the guard besides the removed one:

| Entry | Code |
|---|---|
| `scrim.replacement_needs`, `replacement_candidates` (2), `replacement_requests` (2) | erase and export in `dl-community/src/privacy.rs` |
| `scrim` audit actor pseudonyms, `actor_ref` | erase and export in the same file |
| `activity.user_co_players`, `activity.guild_co_players` | erase by both person columns, export through `redact_co_players` |
| `community.scout_privacy_outbox.discord_id` | erase and export in `scout_privacy.rs` |

Limits of the source search: it knows INSERT, MERGE, UPDATE and COPY in string literals, also when table and column names are passed on as whole literals. It misses names built from parts at run time, an INSERT without a column list, and a column that is only named in another file than the write.

## 2. Copied columns that the new table refuses to leave empty

Class: an old table allows null, its per-server twin does not, and values are copied one to one.

Search rule: live catalog, every pair of old table and `guild_*` twin (20 pairs, plus three added later), columns of the same name, old nullable and new NOT NULL. Three members.

| Member | Result |
|---|---|
| `core.user_tags.set_at` | fixed by `20261231120700`; 2 live rows without a time |
| `core.user_mod_tags.set_at` | fixed by the same migration; 0 live rows |
| `voice.deadlock_voice_watch.guild_id` | exempt: it is the server key of the new table, and the old table is empty live |

## 3. Tables created on main since `f7687abe1`

Search rule: `CREATE TABLE` in `git diff f7687abe1..origin/main -- rust/crates/dl-central-db/migrations`, and live tables missing from `core.guild_table_registry`. One member; the only live tables without a row belong to the TimescaleDB extension.

| Member | Result |
|---|---|
| `coaching.discord_erasure_queue` | nothing to do, see TASK.md |

## 4. New clip studio code on main against the new schema

Search rule: `git diff f7687abe1..origin/main -- rust/crates/dl-clip-studio rust/bin/dl-bot/src/clip_studio`, every SQL statement. Six files, one new statement.

| Member | Result |
|---|---|
| `store/outbox.rs`, `wait` | fits: updates attempts, error and due time by `id`; no key, no server column |
| `clip_studio/jobs.rs`, `media.rs`, `mod.rs`, `upload.rs` | no new SQL outside tests; files and disk space only |
| `clip_studio/preview.rs` | tests, use the home server and pass on the new schema |

## 5. Server ids that `test-home` changes while the keys still check at once

Class: an UPDATE of a server id in `dl-guild-admin/src/test_home.rs` that runs before the keys are deferred.

Search rule: every UPDATE in that file, and in the live catalog every foreign key to `core.guild_installs` plus every foreign key to a server key whose own columns hold no `guild_id` (the command would not find it). One UPDATE, one key, no key of the second kind.

| Member | Result |
|---|---|
| `UPDATE core.guild_installs`, refused by `feature_guild_id_fkey` | fixed: keys are deferred before any server id changes; test `takes_the_features_of_the_home_server_along`, which fails with the old order |
| `UPDATE` of all server columns | already ran after the deferral |

## 6. Main checks that this branch narrowed

Class: a test of main that skips more than before.

Search rule: `git diff origin/main...HEAD -- rust/crates/dl-central-db/tests`, every changed schema filter; take each one back and run the test. Two members.

| Member | Result |
|---|---|
| `index_definitions` in `guild_rollbacks.rs` skipped `clip_studio` | fixed: the list is again the one of main |
| dropped value checks in `guild_modules.rs` also cover `clip_studio` | exempt: the edge test now covers the two clip studio edges and writes placeholder rows. With main's list it fails at `clips_source_kind_check`. No check of coaching, scrim or turnier is affected |

## 7. Text columns that accept an empty text

Class: a new text column of this branch where an empty text would count as a value.

Search rule: `git diff origin/main -- rust/crates/dl-central-db/migrations | grep -nE '^\+.*\btext\b'`. Eight columns, one member.

| Member | Result |
|---|---|
| `clip_studio.person_requests.twitch_ids` | fixed in `20261231120500`, which is not applied anywhere; three refused cases in the test |
| `language`, `rights_holder`, `rights_contact`, `channel_name` | exempt: a check refuses the empty text |
| `scope`, `presence`, `youtube_state` | exempt: value lists |
