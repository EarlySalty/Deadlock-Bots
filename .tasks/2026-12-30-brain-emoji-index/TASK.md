# Brain answers: English game names with application icons

Goal: Brain answers and build receipts in Discord show the English item, ability and hero name with its icon (user, 2026-12-30).

Out of scope: follow-ups without @, item choice in builds, the Deadlock-Brain repository, running the upload by hand.

Acceptance: after deploy, `brain.application_emojis` holds rows for the dl-bot application and a Brain answer naming an item in German shows the English name with its icon.

## Cause of the missing icons

- Mechanism: `dl-bot` wired an empty `BrainEmojiIndex::default()`. All stored emojis belong to the Patchnotes application 1330660877052936354, `dl-bot` runs as 1355078189894078597, and application emojis only work for their owner.
- Why it was possible: the loader was removed in 5d39c953 (2026-10-04) together with the JSON files and no replacement was wired.
- Why nobody noticed: an empty index is silent, the answer just has no icon. The new sync logs success and failure.
- Same pattern elsewhere: `brain.application_emojis` has no other reader for `dl-bot`; the Patchnotes bot reads its own application id.
