# WORKER-DB-B | dl-clip-studio domain and storage crate

## Result

New crate `rust/crates/dl-clip-studio` (3436 lines incl. tests) with model, store, consent, voting, retention, privacy, export and description. License `ddc-v1` seeded in the clip_studio migration. Privacy erase and export wired into the dl-community privacy scanner. HMAC scoped tags added to `dl-central-db::dm_optout` (`scoped_tags`, `ScopedTags`).

## Public API

- `lib.rs`: `PAGE_SIZE = 50`, `Error` (NotFound, Conflict, Invalid, Duplicate, ImportBlocked, NoConsent, VotingClosed, Unusable(Vec<i64>), Keys, Db, Io, Json, Zip).
- `model`: `Role`, `Action` (`resolve`, `can`), text enums with `as_str`/`parse`, `EndReason`, `Settings`, `SettingsPatch`, `Clip`, `NewClip`, `MediaFacts`, `PoolFilter`, `Page<T>`, `Project`, `ProjectItem`, `Publication`, `PublicationItem`, `Consent`, `OutboxJob`, `subject_key`.
- `consent`: `Revocation`, `AutoOptIn`, `covers`, `grant_manual`, `grant_auto`, `revoke`, `opt_out_auto`, `member_left`, `active_auto`, `import_consent`, `for_subject`.
- `voting`: `VOTE_DAYS`, `TOP_RANKS`, `closes_at`, `ClipVotes`, `Ranked`, `Tally`, `top`, `cast`, `my_vote`, `tally_for`, `result`, `due_results`, `mark_result_posted`.
- `retention`: constants `USED_ORIGINAL_DAYS` 14, `UNUSED_ORIGINAL_DAYS` 90, `ACTIVE_PROJECT_DAYS` 30, `FINAL_VIDEO_DAYS` 30, `PROJECT_INFO_DAYS` 180, `EVIDENCE_MONTHS` 36; `used_original_due`, `final_video_due`, `evidence_until`, `ClipFacts`, `PublicationFacts`, `ProjectFacts`, `KeptRow`, `Snapshot`, `FileDue`, `Plan` (`is_empty`), pure `clip_due`, `final_video_due_for`, `publication_row_due`, `project_due`, `plan`.
- `privacy`: `SUBJECT_SCOPE`, `ERASURE_SCOPE`, `IMPORT_BLOCK_KIND`, `HANDLED_COLUMNS`, `PERSONAL_COLUMNS`, `NON_IDENTITY_COLUMNS`, `linked_twitch_ids`, `import_blocked`, `lift_import_block`, `erase`, `export`.
- `description`: `MAX_CHARS`, `VOTE_BASE_URL`, `Credit`, `vote_url`, `render`.
- `export`: `Bundle`, `BundleClip`, `slug`, `clip_file_name`, `credits_csv`, `manifest`, `cut_notes`, `description_template`, `CHECKLIST`, `write_zip` (streaming ZIP via `spawn_blocking` plus bounded channel).
- `store::settings`: `load`, `ensure`, `update`.
- `store::clips`: `MIN_SHORT_EDGE`, `meets_minimum`, `insert`, `set_media`, `moderate`, `update_notes`, `withdraw`, `get`, `list_pool`, `list_by_creator`.
- `store::projects`: `create`, `update`, `set_items`, `complete`, `get`, `list`, `load_export`.
- `store::publications`: `create`, `regate`, `set_uploaded`, `schedule`, `unschedule`, `mark_failed`, `mark_cleaned`, `mark_public`, `end`, `get`, `due_scheduled`, `list_public`.
- `store::outbox`: `enqueue`, `claim`, `complete`, `fail`.
- `store::audit`: `record`.
- `store::retention`: `load_snapshot`, `confirm_clip_deleted`, `confirm_final_deleted`, `Applied`, `apply_rows`.

## Decision mapping (DECISIONS-2026-12-09.md)

- D3, D16: one ballot per person per publication, recast is an upsert (`voting::cast`).
- D9: voting runs 7 days, Top 3 with shared ranks on ties (`VOTE_DAYS`, `TOP_RANKS`, `top`).
- D17: tally visible only after the own vote (`tally_for` returns None before).
- D18: voting for an own clip is allowed (no creator check in `cast`).
- D10: roles and permissions in `Role::resolve` / `Role::can`.
- D11, D19: retention windows and 36 month evidence in `retention` and `store::retention`.
- D12: auto opt-in per broadcaster with date range and opt-out (`grant_auto`, `covers`, `opt_out_auto`, `active_auto`).
- D4: one checkbox, license `ddc-v1` seeded in the migration and checked on grant.
- D21: settings carry-over per DB-A (channel ids only, disabled start) untouched.

## Proof

- `cargo check -p dl-clip-studio -p dl-community -p dl-central-db --all-targets --features dl-clip-studio/testing`: clean (only pre-existing manifest warnings and pre-existing test warnings in untouched `concierge.rs`).
- `cargo clippy -p dl-clip-studio -p dl-central-db --all-targets --features dl-clip-studio/testing -- -D warnings`: clean.
- `cargo clippy -p dl-community --lib -- -D warnings`: fails only on `team_applications.rs:985` and `:1163` (`result_large_err`), file untouched, pre-existing on clippy 1.100.
- `cargo fmt --check` for dl-clip-studio, dl-community, dl-central-db: clean.
- Tests: not run, user decision: live test instead. Before that decision, on the scratch DB: dl-clip-studio 6 unit plus 4 DB contract tests (voting, CAS conflict, export layout, erasure) passed; `fresh_migrations_schema` 4/4 passed; dl-community privacy filter 104 passed, 5 failed (see open points), the scanner tests `clip_studio_columns_are_fully_classified`, `alle_migration_user_id_spalten_sind_im_privacy_vertrag`, `legacy_actor_column_backlog_enthaelt_nur_ungeregelte_spalten` passed.

## Open points

- 5 dl-community lock-wait tests in `concierge.rs` and `faq.rs` failed ("DB-Lock-Wait ... nicht sichtbar", 5 s timeout) in one 285 s parallel run. Cause not established; the isolated rerun was cancelled by user decision. Not classified as flake.
- Pre-existing clippy failures in untouched `team_applications.rs` (result_large_err) and `scout_privacy.rs` test unwraps (all-targets).
- `core.privacy_field_registry` not touched.
- No `replay_erasures` path for clip_studio erasures.
- Consent license lookup assumes a single guild settings row.
- Scanner negative proof (removing a column entry and seeing the test fail) not done.
- Commit messages are English per CLAUDE.md, while the agent prompt asked for German.

Branch feat/ccs-rebuild, code head a4b037ee, checks: check clean, clippy clean on dl-clip-studio and dl-central-db, dl-community clippy only pre-existing errors, tests not run (user decision: live test instead).
