# Short-lived Clip Studio preview sessions

Goal: the Clip Studio preview accepts the per-run signing key of the visual runner and no longer the historical fixed key.

Out of scope: production session secrets, Git history, GitGuardian, pre-existing format and clippy failures on `origin/main`.

Acceptance: a running preview treats a cookie signed with the historical key as signed out and a cookie signed with the current `CCS_PREVIEW_SESSION_KEY` as signed in; without the variable every start uses a fresh key.

Causes:
- Mechanism: `clip_studio/preview.rs` signed sessions with a fixed literal; visual fixtures in claude-config committed cookies expiring in 2100.
- Why possible: the fixtures needed a stable key, so it was put into the source.
- Why unnoticed: no secret scan on staged changes then; the value was labelled as not being a secret.
- Same pattern: `tools/sichtpruefung/ziele.json` (targets `ccs-bots`, `website-mitglieder`) in claude-config, fixed in branch `fix/secret-preview-fixtures-final`.

Order: merge this branch and update the Deadlock-Bots main checkout first, then claude-config.
