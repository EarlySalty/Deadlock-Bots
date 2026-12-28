# Decisions taken by the worker

1. **Other links on the conversation path stay.**
   - Question: should `project_conversation` also remove all other addresses, as `project_bounded` does?
   - Choice: no. Forum links are unmasked and wrapped there, everything else stays unchanged.
   - Reason: the Brain sends an intended `https://discord.com/channels/...` link on that path, and the brief says other links are treated as today.
   - Revert: use `only_forum_links` instead of `wrap_forum_links` in `project_conversation`.
2. **Uppercase spellings of the allowed host are not accepted.** The prefix is compared byte for byte, so `HTTPS://` or `FORUMS.` never pass, although they resolve to the same host.
3. **A masked link keeps its label as text.** `[Haze](URL)` becomes `Haze <URL>`. A label that is itself another address is removed on the bounded path.
4. **One cutting function.** `dl_brain::links::truncate_utf16` replaces the separate versions in `faq.rs`, `answer_support.rs` and `modglue.rs`.
