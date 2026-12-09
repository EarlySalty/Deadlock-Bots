# Worker brief DB-B: clip_studio domain crate, privacy, contract tests

Repo/worktree: /home/nathanael/.worktrees/Deadlock-Bots-ccs-rebuild, branch feat/ccs-rebuild. Read first in this folder: PLAN.md sections 3 and 8, DECISIONS-2026-12-09.md, WORKER-DB-A.md. Schema: rust/crates/dl-central-db/migrations/20261209120000_clip_studio_rebuild.sql (not applied anywhere yet; you may still change it, never older migrations).

## Goal
`rust/crates/dl-clip-studio` holds the whole domain and storage layer of the new studio (no HTTP, no Discord, no media tools): model, store, consent, voting, retention, privacy, export, description, per PLAN section 3 crate rows. DB-C will only wire it.

## Scope
1. `model.rs`, `store/*.rs` (one function per use case, keyset pagination 50, CAS on `revision`, settings read in one query), `consent.rs`, `voting.rs`, `retention.rs`, `export.rs` (streamed ZIP writer over an `AsyncWrite`, no stored file), `description.rs`, `privacy.rs`. Behaviour exactly per DECISIONS 3, 4, 9-12, 16-19 and the O-points cited in PLAN.
2. Seed the new license version (one checkbox incl. 18+ and rights wording, German, natural text) in the migration; settings.license_version points to it.
3. Privacy: export and erase for every user-id column in `clip_studio` (creator_discord_id, broadcaster_id, voter_id, actor_id incl. `audit.actor_id`, assignee_id, subject_id, connected_by if present). Register them where dl-community's privacy scanner expects (see `dl-community/src/invite_privacy.rs` HANDLED_COLUMNS and `privacy.rs:1898,4632`) so the scanner test fails if a column is missing. Erasure writes `erasures` + `import_blocks` with HMAC subject tags using the existing DM suppression key path (`CCS_DM_SUPPRESSION_KEYS`), no new key.
4. Retention sweep as a pure function plus store calls, returning what to delete; file deletion stays with DB-C.
5. Tests only for checkable contracts: voting (7 days, last ballot counts, Top 3 shared ranks, own clip allowed, tally only after own vote), retention dates and active-project rule, CAS conflict, export layout, privacy handled columns. DB tests on the repo's scratch-DB path.

## Not in scope
dl-bot routes, pages, jobs, Discord, media, Twitch-Bot, Website, deploy.

## Acceptance (prove each)
- check/fmt/clippy for the crate and dl-community clean (pre-existing `dl-discord/src/gateway.rs:852` clippy and dl-knowledge OpenSSL are known, not yours).
- New tests green on scratch DB; dl-community privacy scanner tests green; `fresh_migrations_schema` green.
- Crate size near PLAN budget (about 3.3k lines incl. tests); report actual.

## Report
WORKER-DB-B.md in this folder: public API list (functions DB-C calls), behaviour mapping to decisions, test proof, open points. Last line: branch, head SHA, checks state.
