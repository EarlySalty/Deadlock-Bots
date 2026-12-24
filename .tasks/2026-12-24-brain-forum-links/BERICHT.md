# Report: forum links in the Brain's Discord answers

## Result
Links to `https://forums.playdeadlock.com/threads/...` stay in Brain answers and are written as `<https://...>`. A masked link becomes its label plus the visible address. Every limit keeps a link whole or drops it whole. The code is not merged and not deployed.

The rule lives in one place, `rust/crates/dl-brain/src/links.rs`:

| Function | Job |
|---|---|
| `only_forum_links` | keeps forum thread links, removes every other address, repeats until nothing changes |
| `wrap_forum_links` | same treatment of forum links, leaves other text unchanged |
| `truncate_utf16` | cuts by Discord units, never inside a wrapped link |
| `replace_outside_links` | replaces words, but not inside a wrapped link |

## Paths that show a Brain answer in Discord

| Path | Place | State |
|---|---|---|
| `/brain`, `!brain`, mention and direct question, ticket | `brain_api.rs` `project_bounded` | changed: filter and limit know forum links |
| Concierge, FAQ chat, passive help, voice hint, build publication | `brain_api.rs` `project_conversation` | changed: forum links unmasked and wrapped |
| Answer card | `modglue.rs` `truncate_brain_chars`, also used by `brain_v2_body` | changed: cuts through the shared function |
| Hero emojis in the card | `modglue.rs` `annotate_inline` | changed: an emoji was inserted into an address that contains a hero name |
| FAQ and ticket candidate | `faq.rs`, two cuts at 1900 | changed: shared function |
| Voice hint | `answer_support.rs` `discord_content` | changed: shared function; sends nothing when nothing is left |
| Card markdown | `modglue.rs` `clean_brain_markdown` | unchanged: only headings and blank lines |
| Passive help | `passive_help.rs` | unchanged: rejects answers over 650 characters, never cuts. A link counts towards the 650 |
| Concierge | `concierge.rs` `answer_bound_decision` | unchanged: no cut |
| Build receipt edits | `build_receipt.rs` | unchanged: fixed texts only |
| Message splitting | `dl_brain::chunk_message` | unchanged: only its own test calls it |
| Invite lounge | `invite_lounge.rs`, reply kind `Decided` | unchanged: text is sent as the Brain wrote it, a forum link there would not be wrapped |

Later filters: the gateway drops messages and edits written by bots (`dl-discord/src/gateway.rs`), so `dl-moderation` never checks a Brain answer. Its link rule only concerns Discord invites. `passive_help.rs`, `concierge.rs`, `faq.rs` and `voice_change_hint.rs` contain no check that rejects an answer because of a link. The sentence cut in `discord_content` only ends before whitespace, so it cannot split a link.

## Checks
| Check | Result |
|---|---|
| Tests `dl-brain` | 43 passed, 0 failed |
| Tests `dl-community`, with ignored tests against a throwaway database | 760 passed, 0 failed |
| Tests `dl-bot` | 623 passed, 0 failed |
| `cargo-slot build --workspace --exclude dl-knowledge` | green |
| Build of `dl-knowledge` | not possible on this host, OpenSSL headers are missing |
| Clippy 1.97.1 for the three changed crates, warnings as errors | **red**: 23 findings, all in the test code of `dl-community/src/scout_privacy.rs`, which this branch does not touch. None in the changed files |
| Clippy for the workspace | **red**: errors in `dl-broker` and `dl-verbinder`, with toolchain 1.100.0 also in `dl-changelog`. None of these crates is touched here |
| Format | changed files clean; the workspace check is **red** in files this branch does not touch |
| `git diff --check`, gitleaks | clean |

Without the feature `dl-community/testing`, clippy also reports four unused test helpers in `concierge.rs` and `faq.rs`. They are not part of this change. Nothing was checked against a live Brain answer.

## Deploy (integrator)
- **Service:** system unit `deadlock-bot-rust.service`, not the user unit of the same name.
- **Binary:** `dl-bot`. No migration, no config change. `dl-web`, `dl-insights-sync` and `dl-community-points-sync` link `dl-community` too, but do not send Brain answers and need no new build for this.

Steps, after the merge, from a clean checkout of `origin/main` at the merged commit:
1. `cd rust && CARGO_SLOT_DEPLOY=1 SQLX_OFFLINE=true cargo-slot build --release -p dl-bot`, then `sha256sum target/release/dl-bot`.
2. Copy the last install script, `/opt/deadlock/bots/.install-coachonboarding-20261222.sh` (root only), to a new name. Adjust `source`, the `coachonboarding` labels and `release_scope`.
3. `sudo -n <script> stage <new sha> <live sha> nostatic dl-bot=<sha256>`. The live sha is the target of `/opt/deadlock/bots/current`, on 2026-12-24 `5a08a3448f50ea9779169cd6e96d51c3fe83f708`.
4. `sudo -n <script> swap <new sha> <live sha> nostatic`
5. `sudo -n systemctl restart deadlock-bot-rust.service`

Back: `sudo -n <script> rollback <new sha> <live sha> nostatic`, then restart.

I read the script but did not run it.

## Binary proof
ASCII anchor: `https://forums.playdeadlock.com/threads/`

`LC_ALL=C grep -aoF 'https://forums.playdeadlock.com/threads/' /opt/deadlock/bots/current/dl-bot | wc -l`

The live binary of 2026-12-24 gives 0. The new one must give at least 1. A small optimized test program with the same comparison kept the text; a release build of `dl-bot` was not made.

## Live proof
1. The Brain with its forum tool must be live first (Deadlock-Brain branch `earlysalty/forum-brain-connection`, not on its main branch on 2026-12-24). Without it an answer normally names no forum thread.
2. Ask `/brain` in Discord: "Was schreiben Spieler im offiziellen Forum über Haze? Nenne den Link."
3. Expected: a clickable forum address with its post anchor, no preview below it, no masked link.
4. Ask the same through a mention of the bot, and in the concierge chat for the second path.

Line for the final proof:

`LIVEBEWEIS[DV-1]: PID <old>-><new> | exe ohne (deleted) | journal -p err leer | Anker "https://forums.playdeadlock.com/threads/" in Binary | Funktion: <answer with link> | Ort: Discord, /brain`

## Open points
1. **Brain side cut:** `prepare_with` in the Brain's `public_text.rs` cuts by bytes. An address cut there arrives here as a shorter but valid forum address and is kept. This needs a fix in Deadlock-Brain.
2. **Other links on the conversation path** are still shown as before, see `DECISIONS.md` point 1. That includes a label with a forum address and a different target: `[https://forums.playdeadlock.com/threads/a.1](https://other.example)` becomes `[<https://forums.playdeadlock.com/threads/a.1>](https://other.example)`. On the other path the foreign target is removed.
3. **Invite lounge** text is not touched, see the table.
4. The brief forbids subagents, so the `/code-review` run from `CODE-REVIEW.md` was not done. The merge gate is the first independent review.
