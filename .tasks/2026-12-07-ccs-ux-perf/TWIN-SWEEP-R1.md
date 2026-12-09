# Twin sweep before gate round 2

Scope: `git diff origin/main...HEAD` plus call sites, after fixer commits 214272ec..3ea9bcf0.

## Class A: request member scope lost at blocking boundaries

Pattern: `spawn_blocking` in `rust/bin/dl-bot/src/community_clips_runtime/*.rs` and `rust/crates/dl-community-clips-media/src/*.rs`. 19 sites.

| Site | Status |
|---|---|
| media api.rs `run` | fixed, `spawn_blocking_scoped` |
| review.rs 174, 284, 295, 312 | fixed |
| delta_web_submission_binding.rs 425, 922, 972 | fixed |
| c_media_wiring.rs 107, team.rs 66 | fixed |
| delta_web_link_import.rs 147, 183 | fixed (183 acts for the lease actor, live check by design) |
| a_media_consumer.rs 14, fanout.rs 117, mod.rs 244, 451 | exempt, background jobs without a request |
| media delta_media_submission.rs 729 `run` | exempt, only reached through `SubmissionApi::router`, which production never mounts (dl-bot calls the api through the binding at 425); tests only |
| media pg.rs 64 | the helper itself |

## Class B: config key not registered in the typed section

Pattern: every `COMMUNITY_CLIPS_*` literal in `community_clips_runtime/`. 36 keys, 0 missing from `runtime_config.rs`.

## Class C: single-flight lock across remote call

Pattern: `tokio::sync::Mutex` or `.lock().await` held across a Discord call in `member_cache.rs` and `mod.rs`. 0 left: lookups share results through `watch`, the map uses a short std mutex.

# Twin sweep before gate round 3

Class: a caller arriving after an invalidation must never receive a lookup that started before it. Pattern: every read or write of `slot.flight`, `slot.generation` and `store()` in `member_cache.rs`, and the generation read in `Members::fresh` (`mod.rs`). 6 members: `plan()` join fixed (flight carries its generation), `invalidate()` and `invalidate_all()` fixed (detach flight), `land()` already guarded by flight id and generation, eviction safe through the process-wide counter, `fresh`/`store` guarded by generation.
