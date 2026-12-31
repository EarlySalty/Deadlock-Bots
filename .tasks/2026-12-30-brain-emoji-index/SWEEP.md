# Sweep: text transform against quoted stored data (gate round 1)

Calls (non-test):
- `brain_action_embed_body` -> `annotate_reply`: fixed.
- `direct_brain_text` -> `annotate_reply`: fixed; empty receipt still translates quoted names.
- `brain_answer_embed_body` -> `annotate`: exempt (plain answer, no stored data; names in quotes and blockquotes are meant to be translated).
- `annotate` and `annotate_reply` -> private `annotate_parts`: fixed (single place for protection).
- `brain_emoji_sync.rs`, `main.rs`, `dl-discord`: no annotate calls.

A confirmation cannot arrive with an empty receipt: `split_receipt` in `dl-brain/src/receipt.rs` returns either the whole text or a non-empty tail as receipt, and only `BrainOutcome::ActionAnswer` carries it.

Transforms before `find`:
- Soft hyphen strip in `annotate_parts`: fixed (`unhyphenate`, protected spans keep their bytes).
- `clean_brain_markdown` in the embed routes: exempt. Exists on `origin/main`, answer only, never the receipt.
- Soft hyphen strip and trim in `german_terms`: exempt, catalog keys, not user text.
- `split_receipt` in `dl-brain`: exempt, unchanged by this branch.

After annotation (`trim`, `truncate_above_graphics`): answer only, length handling, exempt.
