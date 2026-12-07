# Repo-review backlog from the W2 twin sweep (2026-12-07)

Class: a lookup or DB error is read as a real negative. Twins outside the W2 branch diff, to be fixed in a follow-up branch.

| File | Site | Effect |
|---|---|---|
| rust/bin/dl-bot/src/community_clips_runtime/delta_web_privacy_binding.rs | `status`, `fresh_reimport_member = .. .fresh(..).await.is_ok()` | A Discord failure shows "no reimport member" in the privacy status instead of an error. |
| rust/bin/dl-bot/src/community_clips_runtime/admin.rs | `complete`: `allowed` lookup and session insert errors return `fail()` | A DB failure during login looks like a refused login. |
| rust/bin/dl-bot/src/community_clips_runtime/admin.rs | `historical_grant`: `fetch_one(..).await.unwrap_or(false)` | A DB failure reads as "no historical grant". |
| rust/bin/dl-bot/src/community_clips_runtime/admin.rs | self `withdraw`, `revoke`, `status`: `Err(_) => fail()` | A storage failure answers like a refusal. |
| rust/bin/dl-bot/src/community_clips_runtime/admin.rs | `logout`: delete error returns `fail()` | A DB failure looks like a refused logout. |
