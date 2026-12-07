# Twin sweep before the main push gate (after merge with origin/main)

Scope: `git diff origin/main...HEAD` plus the session-guarded routes that origin/main brought in (P2 YouTube connect).

| Class | Search pattern | Members | Result |
|---|---|---|---|
| GET or HEAD routes that write, served by the method-keyed member cache | every `get(` route in community_clips_runtime and dl-community-clips behind the `session` middleware; handler bodies scanned for INSERT, UPDATE, DELETE and state changes | 24 GET routes | 1 writer: the YouTube OAuth callback (`CALLBACK_PATH`), now wrapped in `writes_on_get`, so `needs_live_member` forces a live lookup. Both preview streams (review.rs, delta_web_submission_binding.rs) and all list, status, page and script routes only read. |
| Owner checks that flatten a DB error into a denial | `safety_owner(`, `owner(` and `.ok()` / `.ok().flatten()` in owner.rs | 9 call sites plus `owner()` enabled query | `safety_owner` and `owner` return `Result<String, Response>`: 403 for a real denial, 503 for a DB error, including the `enabled` lookup. All 9 sites return the refusal unchanged. The remaining `.ok().flatten()` at the permissions FOR SHARE read already answers 503. |
| Tests that never call the function holding the rule they name | tests in member_cache.rs and the new admin tests | 2 | `Members::fresh` now delegates to `MemberCache::observe_live`, and `live_results_for_unknown_users_do_not_take_slots` runs it for an unknown and a known user. `get_routes_that_write_and_all_mutations_need_a_live_member` runs `needs_live_member` through the real `writes_on_get` layer. |
