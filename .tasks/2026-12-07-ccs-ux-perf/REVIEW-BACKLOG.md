# Repo-review backlog from the W2 twin sweep (2026-12-07)

Class: a lookup or DB error is read as a real negative, or a member-error map covers only `Provider`. Twins in files the W2 branch does not touch, for a follow-up branch. Also listed in claude-config `orchestrierung/OFFENE-URSACHEN.md`.

| File | Site | Effect |
|---|---|---|
| rust/bin/dl-bot/src/community_clips_runtime/delta_web_privacy_binding.rs | `status`: `fresh_reimport_member = .. .fresh(..).await.is_ok()` | A Discord failure shows "no reimport member" in the privacy status instead of an error. |
| rust/bin/dl-bot/src/community_clips_runtime/delta_web_privacy_binding.rs | two `fresh` maps with `e::Error::Provider => Error::Storage, _ => Forbidden` | Complete today (the only `Members` impl returns `Forbidden` or `Provider`), but a future `Storage` or `Busy` would read as a denial. |
| rust/bin/dl-bot/src/community_clips_runtime/delta_web_publication_binding.rs | `fresh` map with `e::Error::Provider => Error::Storage, _ => Forbidden` | Same as above. |
