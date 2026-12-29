# Report: account-link merged with main, static FAQ panel removed

Branch `discord-neukonzept/account-link`. Brief: `BRIEF-account-link-main-and-faq.md`.

## Merge of origin/main (`ba9e0c4fa`, main at `3d0047339`)

- Support panel: main's text-hash comparison and this branch's one-message layout (format "4") are both in.
- Behaviour change for this branch: a deployed but unpublished banner now goes out with the next amount change, as on main. The branch rule "a new banner is never published by the funding refresh" is gone. Unpublished text still blocks the full rewrite, and then only the amount is patched and the published banner stays. The branch test now covers that second case (`service_support_unveroeffentlichter_text_haelt_das_veroeffentlichte_banner`).
- Banner PNGs, `generate.py`, plates, serverguide and onboarding builders: main's version. `rang-guide-schritt-1..4.png` and `rang-guide-hilfe.png` are deleted and nothing references them.
- `FAQ_ANSWER` f15/f7 and `assets/faq_texts.toml`: moot, both answers were only used by the removed panel.

## Second merge of origin/main (`25ac13b92`, main at `64299a8af`)

Main gained six commits (workspace lint fixes, clip legal links) during the run. Two conflicts, both lint changes on code this branch had rebuilt:

- `rang_guide_publish.rs`: main only reshaped a loop in a test that this branch removed. Branch version kept.
- `tempvoice/interface.rs`: the LFG publish button keeps the branch rule that any lane member may use it. The new boxed reply type is applied to the branch's mode switch button.

## FAQ panel

Removed: `serversync/faq_publish.rs`, `POST /serversync/faq-apply`, the `faq:show` handler, `assets/faq_texts.toml`, `faq-hero.png` and its generator entry, the FAQ source in the MCP facts.

Stays: the concierge panel with "Frage stellen" (`faq_chat:start`) and the server guide entry for `server-faq`.

Stored KV rows `faq_v2_*` are no longer read by any code path.

Consumers of the FAQ texts: only the removed publisher, its tests, the dash test over shipped text assets and the MCP source that read the published Discord message.

### 404 on registered messages

`facts_for` now skips a registered message that Discord answers with 404 and logs a warning with channel and message id. Every other error still fails the call. Test: `geloeschte_registrierte_nachricht_faellt_weg_jeder_andere_fehler_bleibt`.

Other readers of stored message ids: none of them lets one 404 abort a collected result. The serversync edit, delete and cleanup paths and `pinned_message` handle 404 themselves. `pin_voice_ux_message_best_effort`, changelog `fetch_message`, the reaction fetch and the bridge review finalisation return an error for that single action only.

## German texts

No German text had to be changed. The remaining mentions of `server-faq` ("Fragen über Server, Bots und Concierge", the concierge room tour) already fit the button. Removed: the whole FAQ panel text with its 15 answers.

Added a test instead: the rules signpost names the invite lounge (`wegweiser_nennt_die_invite_lounge`).

## Checks

All through `cargo-slot` on the build machines, database tests through `test-db-run deadlock_test`, on the state after the second merge.

| Check | Result |
|---|---|
| `test -p dl-bot` | 618 passed, 0 failed, 11 ignored |
| `test -p dl-voice` | 517 passed, 0 failed, 2 ignored |
| `test -p dl-community --features testing -- --include-ignored` | 770 passed (+1 in a second target), 0 failed |
| `clippy -p dl-bot -p dl-community -p dl-voice --all-targets -- -D warnings` | clean |
| `cargo fmt --all -- --check`, `git diff --check` | clean |

One `dl-bot` test from main, `every_route_gives_the_general_notice_when_no_answer_arrives`, failed once before the second merge (route `brain_private`, 2 requests instead of 1 against the hanging server, 500 ms budget) and passed in the runs before and after. This branch does not touch that path. It looks timing-sensitive under load and was not changed here.

## Open points

- `origin/main` moved on again during the last test run (18 commits up to `f64b56c94`, streamer linking in `dl-bridges`). A trial merge has no conflicts; it is not merged and not tested on this branch.
- After the deploy, the integrator deletes Discord message `1523251449411403786` (server-faq).
- The 15 written answers no longer exist as bot-readable text. Whether the concierge answers all of them from its other knowledge was not checked.
- Nothing was run against Discord: no deploy, no apply call, no Discord write.
- `docs/onboarding-redesign/2026-07-05-server-faq-v2-texte.md` and `WORKFLOW.md` still describe the old panel as history and were left as they are.

## Merge of voice-panel-split (77391161a)

- The reviewed voice panel replaces the older copy from `umbau`. In `dl-voice` only the linking texts, the teammates link and the removed unreachable ranked check differ from it. `f64b56c94` came in with this merge, so the first open point above is settled.
- The merge `88ac95757` had dropped the guide link to `1376335502919335936`; it is restored in both guide variants. The words "im Info-Post dort" went with it, because that post exists only in the archived forum.
- The coaching panel is created without `content` and `embeds`; only the edit empties them.
- `docs/scrims.html` describes the voluntary link.
- Checks on `e6656b218`: dl-voice 550 passed, 2 ignored; dl-bot 619 passed, 11 ignored; dl-community 732 passed, 40 ignored; 0 failed. Clippy for the five crates with `-D warnings` is clean.
- Open: `docs/steam-integration.md`, `haeufige-probleme.md`, `rules-und-channels.md`, `onboarding-und-invites.md` and `voice-features.md` still describe the old linking with friendship and rank role.
- Open: searches are still posted to the forum set in `DL_LFG_FORUM_CHANNEL_ID`, and the voice publisher still targets forum `1522769149208821881`, while the guide now names the teammates channel.
