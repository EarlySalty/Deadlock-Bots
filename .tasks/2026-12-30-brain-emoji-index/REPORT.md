# Brain emoji index: built, upload not run yet (2026-12-30)

## Result

- `dl-bot` copies the catalog emojis into its own application, stores the ids in `brain.application_emojis` under its own id and loads its index from there. It runs in the background after start and every 24 hours.
- Brain answers, build receipts and the direct reply path replace German game names with the English name and put the icon in front. Translation works without icons, too.
- No Discord write happened. The first upload starts when the integrator deploys and restarts `dl-bot`.

## Checked before building

| Question | Answer |
|---|---|
| dl-bot application | `1355078189894078597` "Deadlock Master Bot", 0 emojis (read-only API call, 2026-12-30) |
| Limit | 2000 application emojis, 256 KiB each; 592 are needed |
| DB rights | role `deadlock` owns `brain.application_catalog` and `brain.application_emojis`; no migration needed |
| Patchnotes reader of all applications | `brain_catalog.rs` self-check on a throwaway DB only; its other readers filter by application id |
| Catalog query on real data | 594 names, 548 with a German name, 592 with a source emoji |

## Behaviour after deploy

- About 592 uploads with a 1 s pause: more than 10 minutes. Translation is active at once, icons appear when the run has finished.
- A failed run is logged (`brain_emoji_sync_fehlgeschlagen` or `_unvollstaendig`) and retried after 10 minutes. It resumes from the Discord listing.
- Nothing is ever deleted on Discord. In the database only rows of the own application with catalog names are replaced.
- Live proof: log `brain_emoji_sync_fertig`, then `SELECT application_id, count(*) FROM brain.application_emojis GROUP BY 1`.

## Choices made by the worker, not by the user

- Words that are also normal language are not replaced (list `GENERIC` in `brain_names.rs`), for example `Nahkampf`, `Sprung`, `Widerstand`, `Combo`, `Laser`, `Patron`, `Melee`. Items with these German names stay German.
- The word list comes from reading the catalog names; the German names were also counted against FAQ and concierge texts, not against real Brain answers.
- User message of 2026-12-30 20:31 ("noch was was man da einfügen kann") read as: check what else can get an icon. Heroes, items and abilities are covered. The catalog has no other kinds (no ranks, souls or stat icons), so nothing else was added.
- Matching is case sensitive and needs word boundaries; a hyphen counts as a boundary. Inflected German forms are not translated.
- A German name that stands for two English names is not translated.
- Icons are dropped before an answer would exceed the Discord limit.
- Constants: 1 s upload pause, stop after 5 failures in a row, retry after 10 minutes, refresh every 24 hours.
- The 59 patch note thumbnails (`dlt_`) are not copied.
- Headings and the repeated question are not annotated.
- On action confirmations (receipt non-empty) quoted spans and blockquotes in receipt and answer stay byte-identical: no translation, no icon. This narrows "items in English" for quoted names on confirmations; the orchestrator accepted this reading. Plain answers translate names inside quotes and blockquotes.
- Receipt text outside quotes gets English names and icons, which narrows the old "receipts unchanged" contract.
- Quote pairs „…“ (also closing ”), “…”, "…", «…», »…«, greedy from first opening to last closing on the same line; an unclosed „ protects to the end of the line, so text between two quoted spans is protected too. Single quotes ‚…‘ are not protected.
- The two attachments of the user messages of 2026-12-30 20:35 and 20:38 were not forwarded to this worker.

## Open points

- `Toughness` and `Endless Magazine` have no source emoji and show without an icon.
- 46 catalog names have no German mapping (23 items, 23 abilities) and stay as the Brain wrote them.
- The German localization snapshot is from 2026-10-09; newer game content is not translated until the Brain imports it again.

## Checks (2026-12-31, branch merged with `origin/main`)

- `cargo fmt --check` for `dl-bot` and `dl-discord`: clean.
- Tests `dl-bot` 690 passed, `dl-discord` 112 and 5 passed. They need `--test-threads=4`; with default parallelism 42 database tests failed with `out of shared memory` on the test database (not compared against `origin/main`).
- `clippy --workspace --all-targets -D warnings`: fails only on two unused test functions in `crates/dl-community/src/faq.rs` (`panel_port`, `db_with_kv`). The file is identical to `origin/main`. Clippy for `dl-bot` and `dl-discord` was clean before the merge.
