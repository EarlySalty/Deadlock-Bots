# Contract dl-bot Clip Studio and Twitch bot (TB)

Both directions use loopback HTTP with JSON and the header `X-Internal-Token: <broker token>` (the same token chain as the master broker, `BROKER_TOKEN_NAMES` in `rust/bin/dl-bot/src/main.rs`). Compare it in constant time. Reject requests without the header or with a wrong one with 401. Never log the token.

## A. dl-bot serves the TB (routes on the master broker port)

Prefix `/internal/master/v1/ccs`. These routes are merged into the broker listener (`MASTER_BROKER_HOST:ports.master_broker`, default 127.0.0.1). They are not on the public Clip Studio listener. The peer must be a loopback address (`403 {"ok":false,"error":"loopback_only"}`).

Error body is always `{"ok": false, "error": "<code>"}`.

### GET /opt-ins

The TB uses this list to decide which streamers it auto-imports clips for.

```json
{
  "ok": true,
  "enabled": true,
  "opt_ins": [
    {"broadcaster_id": "12345", "granted_at": "2026-12-09T10:00:00Z", "range_from": null, "range_to": null}
  ],
  "license": {"version": "2026-12", "text": "…", "checkbox": "…"}
}
```

`license` fields can be `null` while the team has not set them up. The TB must not offer opt-ins then.

### POST /consents

```json
{"broadcaster_id": "12345", "action": "grant", "license_version": "2026-12", "range_from": null, "range_to": null}
{"broadcaster_id": "12345", "action": "opt_out"}
```

- `grant`: `200 {"ok":true,"consent_id":17}`. `license_version` is required (`400 license_version`).
- `opt_out`: `200 {"ok":true,"ended":true|false}`.
- `broadcaster_id` must be digits only (`400 broadcaster_id`).

### POST /clips

Imports one Twitch clip of an opted-in streamer.

```json
{"broadcaster_id": "12345", "url": "https://clips.twitch.tv/Slug", "created_at": "2026-12-09T18:01:00Z", "credit_name": "Streamername", "profile_url": "https://www.twitch.tv/streamername"}
```

- `200 {"ok":true,"clip_id":42}`. The media pipeline then runs as a job.
- `409 duplicate`: the clip already exists. Treat this as done.
- `403 no_consent`: there is no active auto consent covering `created_at`.
- `403 import_blocked`: the streamer opted out or was erased.
- `503 disabled`: the Clip Studio kill switch is on. Retry later.
- `400 not_a_twitch_clip`, `400 broadcaster_id`, `400 credit_name`.
- `profile_url` is kept only for `https://www.twitch.tv/…` or `https://twitch.tv/…`.

### GET /media/{publication_id}

Streams the final video for a YouTube upload, with range support (`ServeFile`). It is served only while the publication is in state `uploading` or `private`, otherwise `404 not_found`.

## B. TB serves dl-bot (`CLIP_STUDIO_TB_API_BASE`, e.g. `http://127.0.0.1:<tb port>`)

dl-bot calls these routes from the publish jobs. The upload id is the publication id, so every call is idempotent.

### POST /internal/ccs/youtube/uploads

```json
{
  "publication_id": 7,
  "media_url": "http://127.0.0.1:<broker port>/internal/master/v1/ccs/media/7",
  "size_bytes": 734003200,
  "title": "Community-Clips Dezember",
  "description": "…",
  "tags": ["deadlock"],
  "category_id": "20",
  "privacy": "private",
  "made_for_kids": false
}
```

- Any 2xx means "accepted". The TB fetches `media_url` with the same `X-Internal-Token` header and uploads the video as **private**.
- A second POST for a `publication_id` it already knows must not start a second upload.

### GET /internal/ccs/youtube/uploads/{publication_id}

- `404` means unknown: dl-bot then sends the POST above.
- `200 {"state": "pending" | "uploading" | "done" | "failed", "video_id": "abc" | null, "error": "…" | null}`.
- `done` requires a `video_id`. dl-bot polls with backoff and stores `video_id` as soon as any answer carries one, also before `done`.
- Give-up is time-based: when the upload job has been due for longer than `CLIP_STUDIO_PUBLISH_TIMEOUT_SECONDS` (default 24 h) dl-bot marks the publication failed with `upload_timeout`. Time while the studio is disabled does not count for this or any other job bound. Independently every outbox job ends terminally (`failed_at` set, shown to the owner in the studio settings) after `CLIP_STUDIO_JOB_MAX_ATTEMPTS` attempts (default 1000) or `CLIP_STUDIO_JOB_MAX_AGE_SECONDS` since it first became due (default 7 days); an upload or visibility job that ends this way also marks the publication failed.

### DELETE /internal/ccs/youtube/uploads/{publication_id}

Called during cleanup of a failed publication that has no `video_id` yet. The TB cancels a pending or running upload for that publication and deletes the private video if the upload already produced one. A 2xx or 404 counts as done; anything else is retried within the outbox bounds above. Added in gate round 3 (finding 33) because section B had no cancel call.

### POST /internal/ccs/youtube/videos/{video_id}/visibility

Request `{"privacy": "public"}`, response `200 {"video_id": "abc", "privacy": "public"}`. dl-bot sets the publication public only when both fields match.

### DELETE /internal/ccs/youtube/videos/{video_id}

Called for failed publications that have a `video_id`. A 2xx or 404 counts as done; anything else is retried within the outbox bounds above.

## C. Additions (orchestrator, 2026-12-09; built in DB-D and TB-B)

### GET /internal/master/v1/ccs/clips?broadcaster_id=12345&before=<cursor>

Own clips of one streamer for the Social Media Studio list, newest first (`created_at desc, id desc`), keyset pages of 50.

```json
{"ok": true, "clips": [{"clip_id": 42, "url": "https://clips.twitch.tv/Slug", "created_at": "…", "imported_at": "…", "state": "processing|ready|rejected|quarantined|withdrawn", "state_reason": null, "has_poster": true, "usages": [{"publication_id": 7, "title": "…", "state": "private|public|failed", "youtube_url": "https://www.youtube.com/watch?v=abc"}]}], "next": "<cursor>|null"}
```

States are the real `dl-clip-studio` states, named as they are in the crate; the list above is illustrative.

### GET /internal/master/v1/ccs/clips/{clip_id}/poster?broadcaster_id=12345

Poster image (`image/webp` or `image/jpeg`), only when the clip belongs to that broadcaster, else `404 not_found`. The TB proxies it to the dashboard with a short private cache.

### POST /internal/master/v1/ccs/clips/{clip_id}/withdraw

Request `{"broadcaster_id": "12345"}`. Same rules as the member withdraw in `store::clips::withdraw`, keyed by broadcaster instead of creator. `200 {"ok":true,"state":"withdrawn"}`, `404 not_found` for a foreign or unknown clip, `409 <code>` where the crate refuses.

### Thumbnail for YouTube uploads

`POST /internal/ccs/youtube/uploads` gets an optional `thumbnail_url` (`http://127.0.0.1:<broker port>/internal/master/v1/ccs/media/{publication_id}/thumbnail`, same token, served under the same state rule as the video). When present, the TB sets it as the video thumbnail after the upload and before reporting `done`; a thumbnail failure is reported as `failed` with `error: "thumbnail"`. The owner uploads the thumbnail with the final MP4 in the Clip Studio (PLAN section 3 `upload.rs`).

### C. Implementation notes from DB-D (binding for TB-B)

- Clip list:
  - `created_at` is the Twitch clip creation time sent with `POST /clips` (new column `clips.source_created_at`). For clips imported before that column existed it falls back to the import time.
  - `imported_at` is the import time.
  - Real clip states: `processing`, `quarantine`, `ready`, `blocked`, `withdrawn`, `published`. Erased clips are not listed.
  - `state_reason` is set only for `blocked` clips the pipeline rejected: `download_failed`, `file_missing`, `probe_failed`, `below_720p`, `malware`, `malware_reputation`, `processing_failed` (the media job hit its outbox bound). Otherwise it is `null`, including for clips a moderator blocked.
  - `url` can be `null`.
- `next` is an opaque string (`<micros>_<id>`). Pass it back unchanged as `before`. A malformed `before` gets `400 before`. A missing or non-digit `broadcaster_id` gets `400 broadcaster_id`.
- Usages:
  - Real publication states: `uploading`, `private`, `scheduled`, `going_public`, `public`, `failed`, `cleaned`.
  - `title` is the project title and is `null` once the project row is gone.
  - `youtube_url` is set only for `public` usages, otherwise `null`.
  - Usages are ordered newest publication first.
- Poster: always `image/jpeg`, `Cache-Control: private, max-age=300`. `404 not_found` when the clip is foreign, unknown or erased, or no poster file exists.
- Withdraw:
  - Allowed from `processing`, `quarantine`, `ready` and `blocked`.
  - An already withdrawn clip of that broadcaster answers `200 {"ok":true,"state":"withdrawn"}` (idempotent).
  - A `published` clip answers `409 not_withdrawable`.
- None of the three routes are gated by the kill switch.
- Thumbnail:
  - `thumbnail_url` is present only when the owner uploaded one (JPEG or PNG, at most 2 MB, magic bytes checked).
  - The route serves `image/jpeg` or `image/png` and answers `404 not_found` outside `uploading` and `private`.
  - The thumbnail is deleted together with the final MP4 by the retention sweep.
