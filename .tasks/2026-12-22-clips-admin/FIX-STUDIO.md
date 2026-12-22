# Studio fix batch

Paths below are relative to `rust/bin/dl-bot/src/clip_studio/` or `rust/crates/dl-clip-studio/src/`.

## Review findings
- F1 high: rejection reasons survive erasure when the clip row is gone (`privacy.rs:145,286,515`, `store/retention.rs:94-147`). Remove `reason` from the clip's audit rows inside the `begin_clip_deletion` transaction. Export every stored reason regardless of clip state. Reclassify `audit.detail` and register it in a new migration. That migration also strips the reason from orphaned rows, nothing else is deleted.
- F2 high: the queue goes stale after actions and live events (`api.rs:412-421,460`, `static/ccs.js:358-366`, `pages/queue.rs:51,61`): a note on an archive card raises the revision, then "Freigeben" returns 409. Return the re-rendered queue with the card and refresh `#queue` on clip events, but never while a reason is being typed or the video plays.
- F3 medium: `api.rs:688` reads items twice for the export marker; use the clip ids from `bundle.clips`.
- F4 medium: `ccs.js:352-355` live refresh can wipe a typed rejection reason; skip while `.ccs-reject` is open or a field is changed.
- F5 medium: `pages/queue.rs:66`, `store/clips.rs:361-363`: the hint that the person sees the text in „Meine Clips“ is wrong without `creator_discord_id`. Show it only with a creator, otherwise say the reason stays internal.
- F6 low: `pages/steps.rs:99` step list stays old after the ZIP download; publish a project event after `record_export` and refresh `#project-steps`.
- F7 low: `store/clips.rs:157` bulk approve gives no reason for skipped clips.
- F8 low: index on `audit(target, id)` in the new migration.
- F9 low: empty queue offers the submit link while submissions are paused; check `settings.enabled`.

## Visual findings
- U1: waiting clips appear in the queue and again in the archive with the same gold buttons. The default archive excludes them; the filter "Wartet auf Moderation" still shows them for bulk work.
- U2: rows in "Offene Projekte" are about 145 px tall. Dense row on desktop: title and meta left, state badge, next step right.
- U3: clips without a poster or media show an empty black box (studio and „Meine Clips“, also when the poster request fails). Show an icon or short text such as „Kein Bild“.
- U4: the action column of archive cards is not right-aligned on desktop.
- U5: the mobile studio page is about 10,500 px tall for 25 clips. Compact mobile card: thumbnail, title, badge and meta together, "Original öffnen", actions and "Notiz und Tags" in one row where they fit. Touch targets stay at least 44 px.
- U6: „Meine Clips“ titles every row just "Twitch". Use the clip title, source in the meta line, falling back to the source without a title. On mobile put "Zurückziehen" in a compact place instead of its own tall row.
- U7: the terms box on /einreichen is 986 px tall at 390 px. Limit the height with its own scroll, keyboard reachable; keep the text and the consent wording unchanged.
- U8: internal version "ddc-v1" is shown on /einreichen, „Meine Clips“ and settings. Members read "Version 1".
- U9: unknown duration shows as "22.12.2026 · unbekannt"; leave it out.
- U10: mobile „Meine Clips“ stat tiles have numbers on different heights; the "Titel für ein neues Projekt" input is clipped at 390 px.
