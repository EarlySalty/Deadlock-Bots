# Finish account linking without a friend request (Deadlock-Steam-Bot)

You are a leaf worker in Deadlock-Steam-Bot: do the work yourself, start no agents.

## State
Branch `origin/account-link/no-friend-request` @ 77209b8be holds finished work, 3 commits, never merged. Its report is `.tasks/2026-12-22-account-link-no-friend/REPORT.md` on that branch: read it first, with everything else in that folder. `origin/main` has moved 24 commits since; `rank.rs` (steam-flows), `routes/link.rs` and `routes/rank.rs` (steam-web) conflict.

## Goal
One branch on top of current `origin/main` that is ready for the merge gate, with the original goal intact: linking is voluntary, a Steam sign-in is enough, no friend request, no rank role. Purpose for the member: we can estimate their MMR and where they fit.

## Work
1. New branch `account-link/no-friend-request-2` from `origin/main`, take over the content of the three commits. Keep every fix main got since, above all the state binding of the Steam OpenID answer (42439da), the read-only rank checks (d936e95), the counting and dating of rank writes (9014b98, 5f66863), the sign-in error pages (9ed7d66) and the brand styles (bf994a5). Read those commits before resolving.
2. Open point 1 of the report: a member who linked by sign-in and later becomes a friend through a playtest invite must get no rank role from that link and must not lose `verified` when the friendship ends. Store the link origin with a new migration and use it at every automatic role, unverify and unfollow path. Links that already exist keep today's behaviour exactly; nobody loses a role or a link. Check which repository owns the schema of the links table and who else writes it (Deadlock-Bots, Deadlock-Twitch-Bot) before choosing the place of the migration, and make it safe in both deploy orders.
3. Open point 2: replace the wrong claims "nichts geht an Dritte" and "Keine Daten an Dritte weitergeben" everywhere they appear with "Deinen Rang fragen wir bei der Deadlock-API ab. Dafür geht nur deine Steam-Kontonummer dorthin." Check in code that only the account number is sent; if more is sent, say so in the report and word it truthfully.
4. Self-check the whole diff for other places of the same patterns before you report.

## Constraints
- Button ids and JSON field names stay as they are.
- German texts for members: natural German, real umlauts, no internal terms, no dashes as sentence breaks.
- No live action: no Discord, no live database, no deploy, no merge, no gate run.
- Rust compiles only through `cargo-slot`; database tests through `/home/nathanael/Documents/claude-config/tools/test-db/test-db-run` (see the README there). Format your own files with `~/.cargo/bin/rustfmt <file>`, never the whole workspace.

## Handover
Commit small verified steps, push the new branch, leave the old one. Update the report in the task folder: result, proof with commands and exit codes, own decisions, open points, deploy order. Reply with those points in short form, plus branch and SHA.
