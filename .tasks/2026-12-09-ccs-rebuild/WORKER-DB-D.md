# WORKER DB-D report

Package: contract section C on the dl-bot side, plus the legacy deep-link redirects (coordinator addition).

## Routes

Internal broker routes need loopback and `X-Internal-Token`. Errors always come back as `{"ok":false,"error":...}`.

- **`GET /internal/master/v1/ccs/clips?broadcaster_id=&before=`**
  - Keyset pages of 50, ordered `created_at desc, id desc`.
  - Usages are joined from `publication_items`, `publications` and `projects`.
  - `has_poster` comes from the poster file on disk.
- **`GET /internal/master/v1/ccs/clips/{clip_id}/poster?broadcaster_id=`**
  - Serves JPEG with `Cache-Control: private, max-age=300`.
  - Answers `404 not_found` for a foreign, unknown or erased clip, or when the poster file is missing.
- **`POST /internal/master/v1/ccs/clips/{clip_id}/withdraw`** with body `{"broadcaster_id"}`
  - Answers `200 {"ok":true,"state":"withdrawn"}`. A repeat on an already withdrawn clip gives the same answer.
  - `404 not_found` for a foreign or unknown clip.
  - `409 not_withdrawable` for a published clip.
  - Publishes the `clip` SSE event, as the member withdraw does.
- **`GET /internal/master/v1/ccs/media/{publication_id}/thumbnail`**
  - Same state rule as the video: only `uploading` or `private`.
  - Answers a JSON `404` when no thumbnail exists. The video route also answers a JSON `404` now when the file is missing.
- **Publish job.** The `POST /internal/ccs/youtube/uploads` body carries `thumbnail_url` only when a thumbnail file exists (`skip_serializing_if`).
- **Thumbnail upload**
  - It uses the new `UploadKind::Thumbnail` in the resumable upload, accepting `.jpg`, `.jpeg` or `.png` of at most 2 MB.
  - At finish, the magic bytes must be JPEG or PNG. The stored file extension follows the magic bytes.
  - The publish page form has an optional "Vorschaubild" field. The JS uploads it before the MP4 and sends `thumbnail_upload_id`.
  - The thumbnail is finished and checked before the MP4. A bad image therefore does not use up the final upload.
- **Legacy redirects** (308, public listener, from the old Website `dl-landing` pages and the old Caddy routes in Website git history):

  | Old path | New path |
  |---|---|
  | `submit` | `einreichen` |
  | `vote`, `vote/*` | `abstimmung` |
  | `privacy`, `self`, `self/*` | `meine-clips` |
  | `login`, `oauth-complete` | the start page |
  | `review*`, `team*`, `studio/`, `{guild}/`, `{guild}/ops.html` | `studio` |
  | `owner*` | `studio/einstellungen` |

  - Each path also has its trailing-slash variant.
  - Router insertion and matching were checked against matchit 0.8.4 in a scratch program. Static routes win over `{guild}`.

## Files

- `rust/crates/dl-central-db/migrations/20261209140000_clip_studio_source_created_at.sql` (new): `clips.source_created_at`.
- `rust/crates/dl-clip-studio/src/model.rs`: `ClipCursor`, `ClipUsage`, `BroadcasterClip`, `BroadcasterPage`, and `NewClip.source_created_at`.
- `rust/crates/dl-clip-studio/src/store/clips.rs`: `list_by_broadcaster`, `withdraw_by_broadcaster`, and the insert stores `source_created_at`.
- `rust/crates/dl-clip-studio/src/privacy.rs`: the new column is classified as non-identity.
- `rust/crates/dl-clip-studio/tests/contracts.rs`: the `NewClip` literal.
- `rust/bin/dl-bot/src/clip_studio/`:
  - `internal.rs`: routes, the `Conflict` arm in `store_error`, the shared state check for video and thumbnail.
  - `upload.rs`: thumbnail kind, size cap, magic bytes, sibling path helpers.
  - `api.rs`: `create_publication` takes `thumbnail_upload_id` and cleans up on error.
  - `publish.rs`: `thumbnail_url`.
  - `jobs.rs`: the retention sweep deletes thumbnails before the final MP4 and confirms only when both are gone.
  - `pages/studio.rs`: thumbnail field.
  - `pages/mod.rs`: redirects.
  - `static/ccs.js`: the extra upload.

## Deviations and my own decisions

These are written into CONTRACT-TB.md under "C. Implementation notes from DB-D":

- **Clip list fields**
  - `created_at` needed a new column. Older rows fall back to the import time.
  - `state_reason` comes from the audit row `clip_rejected` and is filled only for pipeline rejections.
  - `title` is the project title and can be `null`.
  - `youtube_url` is set only for `public` usages.
  - The cursor format is `<micros>_<id>`; a malformed one gets `400 before`.
- **Withdraw.** A repeat on an already withdrawn clip is idempotent (200) instead of 404, so TB retries are safe.
- **Thumbnail storage.** No new column: the thumbnail is a sibling file `finals/<upload>.thumb.jpg|png`. It is removed by the same retention sweep as the MP4. Erasure leaves final videos and thumbnails alone, as before; both are team products under the same final-video retention.
- **Thumbnail limits.** The 2 MB cap and JPEG/PNG only follow YouTube `thumbnails.set`, from memory and not re-verified. This is my choice.
- **Kill switch.** It does not gate the list, poster or withdraw routes.
- **Commit language.** Commit messages are in English per CLAUDE.md and the branch convention, although the agent prompt says German.

## What to prove live

1. Run the migration `20261209140000` on dl-bot start, then `\d clip_studio.clips` shows `source_created_at`.
2. Import a clip via `POST /clips` with `created_at`, then `GET /clips?broadcaster_id=` shows it with the right `created_at`. Check `next` paging with more than 50 clips.
3. Check the poster route for the own broadcaster (200 JPEG) and for a foreign one (404).
4. Withdraw: own clip gives 200, a repeat gives 200, a foreign clip gives 404, a published clip gives 409.
5. On the publish page, upload a JPG under 2 MB and an MP4. Then:
   - `finals/<id>.thumb.jpg` exists;
   - the TB POST contains `thumbnail_url`;
   - the TB fetches it with the token;
   - the YouTube video shows the thumbnail.
   Negative cases: a PNG renamed to `.jpg` is accepted; a text file renamed to `.jpg` is refused; a file over 2 MB is refused at start.
6. After retention is due (or via a forced `final_delete_after`), both the MP4 and the thumbnail are gone and `final_path` is NULL.
7. Old Discord links `/community-clips/submit`, `/vote`, `/vote/5` and `/privacy` answer 308 to the new pages, once the Caddy route to 8809 is live.

## Open points

- Nothing has been run live and no tests were run (user decision).
- `clippy -- -D warnings` on dl-bot fails only on pre-existing findings in untouched crates (`dl-changelog`, `dl-brain`, `dl-broker`, `dl-voice`, `dl-community`, `serversync.rs`, `modglue.rs`, mostly `double_must_use`). There are no findings in `clip_studio` or `dl-clip-studio`.
- The scanner test `clip_studio_columns_are_fully_classified` was not run for the new column. It is classified in `NON_IDENTITY_COLUMNS`.

Branch `feat/ccs-rebuild`, head SHA: see the commit "feat(ccs): broadcaster clip list, poster, withdraw, publish thumbnail, legacy redirects". Checks: `cargo check` (dl-bot, dl-clip-studio, all targets) green. clippy: no findings in the touched code, only the baseline. `cargo fmt --check` green.
