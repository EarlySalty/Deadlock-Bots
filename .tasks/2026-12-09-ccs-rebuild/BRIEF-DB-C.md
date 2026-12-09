# Worker brief DB-C: dl-bot clip_studio module, pages, static, gateway chunking

Repo/worktree: /home/nathanael/.worktrees/Deadlock-Bots-ccs-rebuild, branch feat/ccs-rebuild. Read first in this folder: PLAN.md sections 1-4 and 8, DECISIONS-2026-12-09.md, WORKER-DB-A.md, WORKER-DB-B.md (public API of `dl-clip-studio`).

## Goal
dl-bot serves the new Clip Studio under https://deutsche-deadlock-community.de/community-clips on its own listener, using only `dl-clip-studio` for domain and storage. Pages per PLAN section 4, usable < 500 ms logged in (section 8), fluid at 390/1280/2560.

## Scope
1. `rust/bin/dl-bot/src/clip_studio/`: `auth.rs`, `pages/*.rs` (maud), `api.rs`, `upload.rs`, `media.rs`, `publish.rs`, `jobs.rs`, `discord.rs`, `events.rs` per PLAN section 3 bin rows; wiring in main.rs; listener port and config in the existing runtime config/settings catalog pattern. Secret for `ddc_session` via the dl-bot secret allowlist (name only, never the value).
2. Internal APIs per PLAN section 4 (dl-bot side, broker auth). The tb-bot side is a later package; define the JSON contract in `.tasks/2026-12-09-ccs-rebuild/CONTRACT-TB.md` so TB can build against it.
3. Gateway member chunking and `members_complete` per PLAN section 2 (dl-discord), REST fallback, never "not a member" from a miss; `guild_member_removal` calls `consent::member_left`.
4. Static `ccs.css`, `ccs.js` (hashed, immutable, < 25 KB gz), using `/brand/tokens.css` and `/brand/nav.css`. German UI text, natural, real umlauts. Use the ui-ux-design skill.
5. Close DB-B gaps: restore replay of `clip_studio.erasures` in the existing privacy replay path; check whether `core.privacy_field_registry` needs the new columns and add them if the existing pattern requires it.
6. clippy `-D warnings` clean on every crate this branch touched, including test code in `dl-community/src/scout_privacy.rs` (touched in DB-A). Leave untouched files (`team_applications.rs`, `dl-discord/src/gateway.rs:852` if you do not edit that function) alone.

## Not in scope
Twitch-Bot, Website repo, Caddy, deploy, live migration.

## Tests
User decision: no test-suite runs. Acceptance is `cargo check` + `cargo clippy -D warnings` on touched crates and `cargo fmt --check`. Behaviour is proven live after deploy. Keep new tests to a minimum (auth/role matrix incl. strict JWT only), compile them, do not run suites.

## Report
WORKER-DB-C.md in this folder: routes and ports, config keys added, contract file, what to prove live (checklist), open points. Last line: branch, head SHA, checks state.
