# Twin sweep before gate round 3

Classes of the round 2 findings, searched over the whole branch and the workspace (`rust/crates`, `rust/bin`).

## A test gate ends where the gated node ends and hides nothing behind it

- Pattern: every place the scanner decides test code (`tests/guild_scope_queries/source.rs`), checked by the cases in `GATES` (60) and `externe_testdateien`.
- Members fixed: struct field, enum variant, match arm, `let`, statement, block, control flow, macro call, expression, argument, parameter, item kinds, inner attribute, external files.
- Member exempt: a gate on a generic or closure parameter. The pattern `(<|\|)\s*#!?\[(cfg|test)` has 0 hits in the workspace, so no source file uses that position. The scanner does not handle it and would treat too much as test code there.

## Every gate spelling is decided from the predicate

- Pattern: `#[cfg(..test..)]` and attribute paths ending in `test` in `src`.
- Members: `cfg(test)` 385, `cfg(all(test, feature))` 48, `cfg(any(test, feature))` 8 (production), `cfg(not(test))` 5 (production), `tokio::test` 2183. All covered by the predicate or the path rule, each spelling has a case.

## A schema change is run against every crate that touches a changed table

- Pattern: `DROP`, `ALTER TABLE`, `TRUNCATE` on a changed table outside the migrations.
- Members: `dl-ai/src/usage.rs:818` fixed (`CASCADE`); `patchnotes_identity.rs:90-92` and `patchnotes_multiguild_schema.rs:2188` exempt, their tests pass.

## After the merge of main

- The guard reported 4 new and 3 stale lines in `coaching_requests.rs` (code from main, P10).
- Migration versions moved to `20261230130000` to `20261230130900`, above `20261230120000` on main. No rollback script names its own version; `guild_rollbacks.rs`, the rollback `README.md` and `TASK.md` follow.
