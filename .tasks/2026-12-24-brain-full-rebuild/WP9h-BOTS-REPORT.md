# WP9h Bots: unused answer crate removed, contract pin raised

## Result

- `rust/crates/dl-answer` is gone with its workspace and lock entries. No external dependency was used only by it.
- `brain-client` and `brain-contracts` are pinned to `62c65d199`, the revision `brain-serve` runs live. `publish_origin` is gone from `dl-brain`.
- `docs/onboarding-concierge.md` points to pages that exist on Deadlock-Brain origin/main.
- No behaviour change for users, no migration, no deploy, no gate run.

## Proof that nothing used the crate

- No manifest named `dl-answer` as a dependency; only the workspace lists and its own lock entry did. No code, binary, example, unit or script outside the crate named it, except one source assertion in `dl-bot`.
- That assertion (`dl_answer::AnswerEngine::new(` appears 0 times) has no purpose left: without the crate the call cannot compile. Removed, together with the list entry `game_http::HttpRetriever`, a former module of the crate. The rest of that test stays; it guards paths that can still come back.

## Config keys

| Key | Reader on main | Set live | Now |
|---|---|---|---|
| `runtime.ai.brain_bin` | none | no | retired |
| `runtime.ai.brain_open_test_mode` | none since `5d39c9532`, before that it switched `answer_open_test` of the crate | yes: `/etc/deadlock-svc/master/bot.toml`, `~/.config/deadlock-bots/bot.toml` and `web.toml` | retired |

Both are in `RETIRED_KEYS`, so a config that sets them loads, and the next save in the admin UI drops them. Both disappear from the settings page; the test mode switch there had no effect. The existing test for retired keys covers both. The logged config fingerprint changes once; it is only logged.

My own decision: `brain_open_test_mode` is not named in the brief. It falls under "every config key only it used". `rust/docs/specs/2026-09-22-brain-open-test-command.md` described only that mode and is deleted.

## Contract differences, old pin `de0b53eea` to `62c65d199`

`brain-client` is unchanged, and so are the dependency manifests of both crates.

| Where | Difference | Effect on the bot |
|---|---|---|
| Request `/v1/task`, `discord_concierge` | optional `publish_origin` and its types `DiscordBuildPublishOrigin`, `DiscordBuildPublishMode` removed; unknown fields are refused | the bot always had `None`, which was never serialized: same bytes as before |
| Request validation | binding check for `publish_origin` removed | none |
| Route | `/v1/retrieve` removed (`PublicRoute::Retrieve`, `PublicRetrievalResponse`, `PublicEvidence`, `MAX_QUERY_REQUEST_BYTES`) | the bot does not call it |
| Reply signal | `build_publication` (`BuildPublicationUpdate`) removed | the bot no longer read it |
| Error code | `invalid_retrieval_response` removed | not used by the bot |
| Evidence id | `brain.static.v1:action_report` added as a constant | none |

Not on the wire: `discord_build_publish` parser, `BUILD_PUBLICATION_STATUS_QUESTION`, `RetrievalPort`, `DiscordContextResolver`, `grounded_input_ceiling` (moved into tests), the new helper `without_mentions`, and the link search returning positions internally. Contract version and the size caps for `/v1/answer` and `/v1/task` are unchanged. The body of `/v1/answer` is not a contract type; the HTTP layer of the Brain (`brain-api/src/http.rs`) lost only the `/v1/retrieve` route between the pins, no header or field check was added.

## Remaining search hits

`git grep -E "dl[-_]answer|CliRetriever|brain_bin"` outside `.tasks/`: two lines in `rust/crates/dl-core/src/bot_config.rs`, the retired key and its test. Case-insensitive also `BRAIN_BIN` in `rust/docs/specs/2026-06-29-brain-command-design.md`, which is marked as historical and stays.

## Foreign branches

Neither needs the crate; both only edit files inside it, no manifest or code of theirs depends on it. Resolve the conflict by keeping the deletion.

- `origin/feat/ticket-scam-shadow-20261107`: changes `game.rs` (duplicate removal in `build_item` plus a test). Adds one modify/delete conflict; it already had 12 other conflicts with main.
- `origin/fix/workspace-lints`: lint and formatting edits in tests of `game.rs`, `game_http.rs`, `lib.rs`. Adds two modify/delete conflicts; it already had 7 with main, one of them for `game_http.rs`.

Also touching the crate, not examined further: `backup/ticket-scam-shadow-pre-retro`, `ci/pr-gate-completion-20260924`, `feat/brain-image-input-20260924`, `sicherung/Deadlock-Bots`, `sicherung/jev-wissensrouting-20260920`, `wip/bots-checkout-20260930`.

## Checks

Code state `66731865c`, base origin/main `9ce00cfd4`. Rust ran remotely through `cargo-slot`, the suites of dl-community and dl-bot through `test-db-run`.

| Check | Result |
|---|---|
| `cargo fmt --all -- --check` | clean |
| clippy, workspace, all targets, lints as warnings | base 45 findings, branch 43. The only difference is the crate's own `unwrap()` finding; no new one |
| the same with `-D warnings` | red in `dl-tierlist`, `dl-discord`, `dl-broker`, files this branch does not touch; the same findings are in the base run |
| dl-brain | 61 passed, 0 failed |
| dl-core | 65 unit and 22 integration tests passed, 0 failed, 2 ignored |
| dl-community (`--features testing`) | 728 passed, 0 failed, 40 ignored, one more ignored in its integration test |
| dl-bot | 630 passed, 0 failed, 11 ignored |
| `git diff --check`, secret scan at push | clean |

The counts equal those in `WP10h-BOTS-REPORT.md`, so no test disappeared outside the crate. `cargo build` is refused during the build pause; clippy over all targets stands in for it.

## Open points

- Not checked: a start with the live config file and a live question on Discord. Both need the deploy. The live key names are covered by the retired key test.
- After the deploy `brain_open_test_mode` can be deleted from the three live files; it does no harm there.
- Test fixtures in `dl-knowledge` and `dl-brain` and a label in `visual-brain.js` still name `deadlock-helden` pages. Left alone, they are not links to follow and `dl-knowledge` stays by order.

WIRKUNGSPRUEFUNG[WP-1]: 0 Befunde | Zwillingssuche: grep-belegt | Fremddienst-Pfade: 1/1 geprüft | Außenwirkung: 0 Sendestellen, 0 im Inventar, 0 fail-closed, 0/0 Jobs mit Launch-Anker
