# WP10h Bots: typed build publish command removed

## Result

- Every addressed Discord message, including "veröffentliche den Build", takes the one normal path to `/v1/answer` with its message and user headers. The detection, the publish call to `/v1/task`, all `BRAIN_PUBLISH_*` texts and their English variants, the receipt polling and its restart recovery are gone.
- Kept unchanged: `with_one_repeat` with the same request, the `MessagePlace::asked_by` identity, follow-ups, FAQ and concierge delivery. `PublishFailure` became `outcome_unknown`; the status codes that allow the repeat are the same.
- The contract pin is unchanged.
- `/brain` takes the same path and sends its own message identity (the interaction id). Its usage hint and command description no longer promise marked review builds; they say that a build can be built and published in the game.
- The description of `runtime.ai.brain_voice` no longer lists build publications as always serious: they are normal answers now.
- An attachment or a private channel no longer ends such a message early: it is answered like any other question.

## Receipts still open at the switch

- They are no longer polled. Their acknowledgement message stays as posted; the member can ask the Brain for the state.
- Rows live at most about ten minutes. A small retention task beside the existing privacy ones (`spawn_build_receipt_retention`) deletes expired rows, at start and every 24 hours, so a row open at the switch can stay up to a day (or until the next restart).
- User erasure still deletes the rows. No DROP, migration untouched. Dropping the table needs the user's go; the purge and the privacy table entry leave together with it.

## Config

`runtime.ai.brain_discord_build_publish_enabled` is on the retired key list. A live config that still sets it loads; the value has no effect.

## Remaining grep hits

- Migration `20261219180000_brain_build_receipt_followup.sql`
- `dl-community/src/privacy.rs`: erasure entry, expiry purge and its test
- `dl-brain/src/brain_api.rs`: `publish_origin: None`, a mandatory field of the pinned contract type, and the older test asserting that it never reaches the wire. Both go once the Brain removes the field and the pin moves.
- Dated reports under `.tasks/` are left as history.

## Proof

- New wire test `frueherer_veroeffentlichungsbefehl_geht_als_normale_frage_mit_nachricht_ans_brain`: six former command messages (German, polite, English, `<@!id>`, with attachment, private channel) against a local HTTP server. One `/v1/answer` request each with unchanged text, `x-discord-message` and `x-discord-user-id`, none to `/v1/task`, answer delivered unchanged. The same test sends the command text through `/brain` and checks both headers there.
- New DB test `build_belege_verschwinden_nach_ablauf_und_bei_der_nutzerloeschung`: expiry and erasure.
- Suites with throwaway database, all green: dl-bot 630 passed, 11 ignored; dl-brain 61 passed; dl-community 728 passed, 40 ignored (one more ignored in its integration test); dl-core 65 unit and 22 integration tests passed, 2 ignored.
- State checked: this branch with origin/main `559b8b7b9` merged in, no conflicts.
- Clippy, whole workspace, all targets: 64 warning lines on the base commit and the same 64 after the change. It was run without `-D warnings`, because the foreign lints on main would stop it early; with that flag main stays red.
- `cargo fmt --check` for the four crates, `git diff --check`, gitleaks: clean.
- Not checked: a live question on Discord. That needs the deploy.

WIRKUNGSPRUEFUNG[WP-1]: 0 Befunde | Zwillingssuche: grep-belegt | Fremddienst-Pfade: 1/1 geprüft | Außenwirkung: 0 Sendestellen, 0 im Inventar, 0 fail-closed, 0/0 Jobs mit Launch-Anker

The new retention task only deletes expired rows and sends nothing.
No sending place was added. One was removed, the periodic edit of old acknowledgements.

## Own choices

- A periodic expiry purge instead of a one-off delete.
- Removed the test-only helper `format_review_build_receipt` with its types and test: no production caller, and it matched the grep criterion.
