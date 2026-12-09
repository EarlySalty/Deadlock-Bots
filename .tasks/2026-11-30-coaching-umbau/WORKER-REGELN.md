# Rules for every area-A worker

- Read first: `SPEC.md`, `CONTRACT.md`, `HANDOVER.md` in this folder. Schema: `rust/crates/dl-central-db/migrations/20261130120000_coaching_rework.sql` (applied on throwaway only; never edit it, a change needs a new migration and the sub-orchestrator's ok).
- Work only in the worktree you are given, branch `feat/coaching-umbau`. Never touch `/home/nathanael/repos/Deadlock-Bots` (dirty foreign checkout). Stage only your own files, commit verified states, do not push (the sub-orchestrator pushes), no force, no hook bypass.
- Every shell: `export PATH=$HOME/.local/bin:$HOME/.cargo/bin:$PATH`. Cargo only via `cargo-slot` (e.g. `cargo-slot check -p dl-community`, `cargo-slot clippy -p dl-community --all-targets -- -D warnings`, `cargo-slot fmt`). No release builds.
- DB tests only through `/home/nathanael/Documents/claude-config/tools/test-db/test-db-run deadlock_test -- cargo-slot test -p <crate> --features testing ... -- --include-ignored` (they run on ionos; never start Postgres locally). Existing coaching pg tests live in `coaching_requests.rs` `mod pg_tests`.
- Code search: run `graphify query "<question>" --graph /home/nathanael/repos/Deadlock-Bots/graphify-out/graph.json` (from the worktree) before any grep; a hook blocks grep otherwise.
- Rust: no code comments, no `.unwrap()`/`.expect()` in production paths, small functions, no needless `unsafe`. No new SQLite, no AI calls, no new HTTP client without its own explicit timeout.
- DB ids: the new columns store Discord ids as TEXT; existing `coaches.discord_user_id`, `request_opt_outs.coach_discord_id`, `requests.discord_user_id` are BIGINT. Cast explicitly in SQL.
- Time: new deadline/assignment code takes `now` from the injectable clock and binds it into SQL; never `NOW()` in new deadline queries.
- User-facing text: natural German with real umlauts and ß, no em dashes, no dashes as sentence breaks, no AI filler. All links `https://deutsche-deadlock-community.de/coaching/...`, never the admin host. Launch texts come only from `LAUNCH-TEXTE.md` wording (do not reword; only placeholders get filled). Keep all new German strings of the rework in one module (`coaching_rework/texts.rs`).
- Never contact anyone on the live guild. No live Discord calls at all; the sub-orchestrator does owner-only proofs.
- Tests: no blanket duty. Add tests where they guard an AC or a contract (matching, ordering, deadlines, first-click-wins, idempotency). Existing tests must stay green.
- Report back in at most 15 lines: commits (SHA), what works, which AC you covered and how proven, open points, anything you could not decide.
