# Brief: account linking without a friend request (Deadlock-Steam-Bot)

Client: thread d9337aa7-6049-4e40-96af-51cf1c38814a (Discord redesign). Leaf worker: do the work yourself, start no further threads.
Worktree branch `account-link/no-friend-request` from fresh origin/main. Rules: `~/.claude/CLAUDE.md` and the repo's `AGENTS.md`.

## Owner decision (2026-12-22)

"Rang verknüpfen" becomes "Account verknüpfen". Linking is voluntary, sends no Steam friend request and hands out no rank role. Its purpose is estimating a member's MMR so the community can see where people fit.

## Goal

A member who links from now on

1. is verified by the sign-in alone, without any friendship,
2. causes no friend request, no "accept the request" text and no waiting state,
3. gets no rank role, but the rank or MMR estimate is still read and stored, so existing consumers (rank endpoint, player-mmr-trend, lobby placement) can use it.

## Findings to verify first

- Friend requests: `steam-flows/src/link.rs` `save_link_and_request_friend` (~847), `queue_friend_request` (~1706, ~1864); callers in `steam-web/src/routes/link.rs` (~258, ~558, ~576). Other friending paths: `friend_sync.rs` (~2193), `returner.rs` (~121), `admin.rs` (~459).
- `native_rank.rs` `fetch_latest_ranked_match_id` (~495) needs a confirmed friendship. `deadlock_api.rs` `fetch_ranked_badges` (174) reads the badge by account id without one and is already called from `rank.rs` (~655, ~812, ~836, ~1093) and `steam-web/src/routes/rank.rs` (~412). Use it for links without a friendship.
- Check where rank sync, presence, link selection (`select_preferred_link`) and purge depend on `is_steam_friend` or `verified`, and make links without a friendship work there.
- Rank roles are assigned in `rank.rs` (~1386, ~1599, ~1776).

## Boundaries

- Existing friendships, rank roles and linked members stay exactly as they are and keep syncing. Remove and unfriend nobody.
- The playtest invite (`invite.rs` ~218) needs a friendship and must keep working, also for someone who linked without one: the friend request then happens only there, when the member asks for an invite.
- Privacy opt-out is honoured before every fetch.
- The friend-code path does not prove account ownership without a friendship. Do not mark such a link verified. If no proof is possible there, point the member to the Steam sign-in and explain it in the report.
- User-facing text: natural German, real umlauts, friendly, never pushy, no em dashes, no promise of a rank role.
- No deploy, no restart, no live Discord or Steam action, no write to the live database, no secrets in output. Never edit an applied migration.

## Checks and handover

- Format, clippy, build and relevant tests of the repo are green. The machine is shared and busy: shared sccache, no release builds.
- Add a test only for the contract "a new link queues no friend request, is verified after sign-in and yields no rank role while its rank is stored".
- Commit, push the branch with a plain separate `git push`, worktree clean, no pull request, no merge.
- Report in the thread: result, proof, open points, the German texts a member sees after linking, changed JSON fields or button ids that Deadlock-Bots relies on. Last line: branch and head SHA. Then settle the thread.
