# Brain emoji index: stopped at the first step (2026-12-30)

Goal: Discord Brain answers and build receipts show application emojis next to English item, ability and hero names.

Result: stopped by the brief's stop rule. dl-bot runs as a different Discord application than the one owning the emojis. No code changed, so no checks and no gate run.

## Evidence

| Fact | Proof |
|---|---|
| dl-bot is `deadlock-bot-rust.service`, gateway user "Deutsche Deadlock Community Bot" | unit file, journal `Gateway READY` of 2026-12-30 |
| That bot user belongs to app 1355078189894078597 "Deadlock Master Bot" | `.tasks/2026-12-29-multi-server-bot/FAKTEN.md` line 146 and BESTAND.md (live `GET /applications/@me`, 2026-12-29, not repeated today) |
| App 1330660877052936354 is "DL-Patchnotes", a separate bot member of the guild | public `GET /applications/{id}/rpc`, `activity.guild_member_directory`, 2026-12-30 |
| All 656 rows of `brain.application_emojis` belong to 1330660877052936354 | `SELECT application_id, count(*)`, 2026-12-30 |
| Application emojis only work for the owning application | Discord docs as recorded in BESTAND.md line 17, not re-read today |

## Confirmed cause of the missing icons

- `rust/bin/dl-bot/src/main.rs:1395` wires `BrainEmojiIndex::default()`, which is empty.
- Commit 5d39c953 (2026-10-04) removed `BrainEmojiIndex::load` and the paths to `deadlock_catalog.json` and `emoji_map.json`.
- Restoring the old loader or reading the Patchnotes rows is not enough: the ids are not usable by dl-bot.

## Needed for a follow-up

1. Emoji sync to app 1355078189894078597 (outward change on Discord, needs a go). Check the per-app emoji limit first.
2. The Patchnotes uploader (`patchnotes-bot/src/catalog.rs`, `existing` and `upload`) posts with the Patchnotes token, so it cannot fill the master app as it stands.
3. No schema change needed: `brain.application_emojis` has primary key `(application_id, name)`; `store_emojis` deletes and reinserts per application. Check that `patchnotes-bot/src/brain_catalog.rs` around line 249, which reads all applications, tolerates a second app.
4. The dl-bot loader must filter by its own application id (fetched at `main.rs:801`, `init_application_id`).
5. Not checked: whether the master app already holds emojis, and whether the dl-bot DB role may write to schema `brain`.

Recommendation: let dl-bot sync its own application emojis (source: the public Discord CDN images of the existing rows, target rows under its own id), then load that index. No new secret needed.
