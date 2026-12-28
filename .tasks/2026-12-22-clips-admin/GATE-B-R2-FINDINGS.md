# Gate round 2, package B: BLOCK (2 open, 5 of 6 earlier findings FIXED)

1. `rust/bin/dl-bot/src/clip_studio/pages/steps.rs:182`, BLOCKING, cause `regression`. The step "Clips entfernen" is a
   dead end when a project holds two or more blocked clips. The page removes one clip per click and posts the remaining
   ids (`static/ccs.js`, `data-move` handler). `projects::set_items`
   (`rust/crates/dl-clip-studio/src/store/projects.rs:74`) rejects the whole list if any remaining clip is unusable.
   Reordering and adding clips fail the same way; `complete` refuses too, so the project is stuck.
   Scenario: a member revokes consent while two of their clips are in one open project.
2. Round 1 finding 4, still open, BLOCKING medium, cause `spec`. `rust/bin/dl-bot/src/clip_studio/media.rs:310` looks for
   a line starting with `[download] File is larger than max-filesize`. yt-dlp prints a carriage return first
   (`yt_dlp/downloader/http.py:226`), and `str::lines` does not split there. The unit test uses hand-written bytes
   without it, so it is green while the live path still says "nicht vollständig angekommen".
