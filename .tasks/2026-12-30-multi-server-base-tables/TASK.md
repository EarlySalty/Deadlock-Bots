# Base tables for several servers (package P1a)

## Goal

Additive tables and columns that later packages need. Behaviour on the home server stays unchanged.

## Boundaries

Only `rust/crates/dl-central-db/**` and `rust/crates/dl-community/src/privacy.rs`. No deploy, no migration on the live database.

## Acceptance

All migrations run on an empty database, every rollback script runs twice and the next migrator run applies nothing, every base table has a registry row.

## Built

- Migrations `20261230100000` to `20261230100500` and `20261230100900` in `rust/crates/dl-central-db/migrations`, each with `SET LOCAL lock_timeout`.
- One rollback script per migration in `rust/crates/dl-central-db/rollbacks`.
- Tests `guild_table_registry.rs`, `guild_scope_queries.rs` (with exceptions and baseline) and `guild_scope_rollbacks.rs`.
- Privacy entries for new tables that hold a person.

## New and changed columns, edge values and readers

Only the privacy export and erasure reads the new tables today (`grep -rlE "guild_config\.|core\.guild_|portal\." rust/crates rust/bin`). All person columns listed there are nullable, so erasure can clear them.

| Column | NULL or missing | Reader today |
|---|---|---|
| `patchnotes.guild_settings.sender` | default `patchnotes_bot` | patchnotes bot uses explicit column lists |
| `patchnotes.guild_settings.revision` | default 0, trigger counts updates | none |
| `patchnotes.guild_dispatch.sender` | trigger copies the setting, fallback `patchnotes_bot` | patchnotes bot uses explicit column lists |
| `public.llm_usage.guild_id`, `origin` | NULL means not attributed | view `core.foreign_ai_usage` only counts `*_guild_` purposes; a writer must set both |
| `public.llm_usage.cache_read_tokens`, `cache_write_tokens` | NULL counts as 0 in the view | writer contract: `tokens_in` includes cache tokens |
| `moderation.scam_image_hashes.case_id` | now nullable, no writer stores NULL | `load_active_scam_image_hashes` (`dl-moderation/src/store.rs`) drops rows with NULL; must change before anything writes NULL |
| `moderation.scam_image_hashes.origin_guild_id`, `disputed_at` | NULL means unknown or not disputed | none |
| `moderation.ai_moderation_cases` new columns | NULL on old and home rows | `dl-moderation` selects explicit columns |

## Open

- `dl-verbinder` queries on activity tables stay in the baseline: outside the files of this package.
- `bin/dl-bot/src/twitch_invite_sync.rs` reads join events across all servers: home filter belongs to its own package.
- The source test cannot see table names built with `format!`.
- `review_channel_id` is not backfilled.
- `brain.patch_events` and `brain.patch_event_enrichments` come from migrations but do not exist in the live catalog.
- Red on `origin/main` as well: two tests in `scrim_db_foundation` (see `OFFENE-URSACHEN.md`, 2026-12-29) and `clippy -D warnings` on `dl-discord/src/adapter.rs`.
