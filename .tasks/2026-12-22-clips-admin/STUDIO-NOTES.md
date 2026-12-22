# Package B: decisions and state

## Decisions
- Rejection reason lives in `clip_studio.audit.detail.reason` (`clip_moderated` free text, `clip_rejected` code). No migration. The store refuses a rejection without a reason. The reason is scrubbed on erase and part of the member export.
- "Waiting" is state `quarantine`. Twitch links and clean files go straight to `ready` (`media.rs` `verdict_state`), so the queue is empty more often than the mockup suggests. Not changed here.
- The upload form needs a completed project, so the step list on the project page is: order, package, cut, complete, upload.

## State
- [x] reason (store, api, erase, export, member page)
- [x] /studio queue, archive, preview scenarios
- [x] /einreichen, /meine-clips, /abstimmung, landing
- [x] project and publish page
- [x] phone header, touch targets
- [x] browser pass at 390 and 1440, all roles
