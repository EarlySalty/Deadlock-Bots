# Forum links survive in the Brain's Discord answers

## Goal
Links to threads of the official Deadlock forum reach Discord when the Brain names them. All other addresses are handled as before.

## Boundaries
No other link hosts, no prompt, layout or config change, no deploy, no merge.

## Acceptance
A Brain answer containing `https://forums.playdeadlock.com/threads/haze.1/post-2` appears in Discord as `<https://forums.playdeadlock.com/threads/haze.1/post-2>`. Lookalikes stay removed, and a link at the length limit is kept or dropped whole.

## Cause layers
1. **Mechanism:** `project_bounded` in `dl-brain/src/brain_api.rs` ran `without_links` over the whole answer. That deletes every http(s) address. The Brain puts the forum link into `text` (Deadlock-Brain branch `earlysalty/forum-brain-connection`, `engine_tests.rs`, `a_forum_link_from_a_tool_result_stays_in_the_answer`).
2. **Why it was possible:** the filter had no allowed host.
3. **Why nobody noticed:** a removal only writes the general log warning `Links aus Brain-Antwort entfernt`, and the Brain's forum tool is not on its main branch yet.
4. **Where else:** the conversation path had no link handling at all, so masked links and embeds were possible there. Other places cut answer text without knowing links, and one replaced hero names inside addresses. All are listed in `BERICHT.md`.
