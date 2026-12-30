# Twin sweep before gate round 2

Scope: `git diff origin/main...HEAD`, after merging `main` on 2026-12-30.

| Class | Search pattern | Members | Result |
|---|---|---|---|
| A value needed again stored plain | added lines in `migrations` with a `text`, `bytea`, `uuid` or `varchar` column named like `token`, `secret`, `verifier`, `nonce`, `cookie`, `session`, `state`, `code`, `key`, `hash` | 17 lines | Fixed: `verifier_enc`. Exempt: lookup hashes `state_hash`, `context_hash`, `session_hash`, `csrf_hash`, `plan_hash`; `avatar_hash` is a public Discord value; `feature_key`, `slot_key`, `item_key`, `code`, `error_code`, `state` are names and status values |
| Guard reads one hard-coded source | `include_str!`, `migrations/2026`, version constants in changed test files | own code: 7 rollback includes, `EXCEPTIONS`, `BASELINE`, `LAST_BEFORE_REGISTRY`, `LAST_BEFORE` | Exempt: the rollback includes are the scripts of this package, the two constants are cut points so later migrations are covered. The table list itself is read from every registry migration (fixed). Older `include_str!` lines in `fresh_migrations_schema.rs` are not from this branch |
| A mention counts as enforcement | `.contains(`, `has_word(`, `.find(` in changed test files | guard code | Fixed: `restricts_guild` judges the clause. The other hits find table names, clause starts and owner labels |
| Ignored test that no script runs | `#[ignore` added in `*.rs` | 4 | Fixed: all 4 are modules of the target `fresh_migrations_schema`, run by `rust/scripts/central_fresh_schema.sh` |
