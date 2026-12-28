# Pre-flight before gate round 1 (studio branch)

Scope read: whole diff `origin/main...HEAD` for backend, crate, migration, `ccs.js` and pages.

| Field | Edge value | Reader and result |
|---|---|---|
| `Rejection` | none | "Zu dieser Ablehnung ist kein Grund gespeichert." |
| automatic reject code | all seven codes written by `media.rs`, unknown code | each has a German text, unknown falls back to a general sentence |
| `duration_ms` | null, 0, negative | null leaves the part out, others clamp to 0:00 |
| project length | some items without duration | "Gesamtlänge mindestens ..." |
| `title`, `note` | null, blank | source label, no note line |
| `media_path` | null, or state without media | no media link, placeholder instead |
| `creator_discord_id` | null | hint says the reason stays internal |
| `license_version` | null | "nicht gesetzt" |
| archive filter | unknown state | treated as "Alle außer wartenden" |
| publication | none, failed, cleaned | project step stays at upload |

## Finding and fix

Mechanism: the erasure cleaned rejection reasons out of `clip_studio.audit` before it locked and
erased the clips. A moderation that held the clip lock could commit its reason in between, so the
reason survived the erasure. Reproduced by `reason_saved_during_an_erasure_is_removed_contract`.

Class: every erase step that removes data derived from a clip while the clip can still change.
Fix: one shared `REMOVE_REASONS` step after the clips are erased, in the live erase and in the replay.

## Checks

`dl-clip-studio` on ionos: 6 unit and 10 database contract tests passed, 0 failed, including the race and the replay after a restored backup.
