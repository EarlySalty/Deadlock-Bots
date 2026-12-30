# PR #481: Check who Discord follow-ups are addressed to

## Goal and boundaries

Brain answers an untagged follow-up in a public Discord channel only when the message is addressed to Brain, and stays silent when members talk to each other. Explicit mentions and direct replies to a Brain answer keep working in both public and private channels. Private channels require an explicit mention or reply.

Out of scope: game facts, guide channel proactive routing, the Deadlock-Brain answer service, and deploy/service restarts (Rust/deploy pause until 2027-01-04).

## Acceptance criterion

Replay the `#🌐allgemein` exchange in unit tests: Brain answers the initial wave question and an untagged wave follow-up, stays silent while the member exchanges messages and questions with another member (consuming no daily quota), and answers a later untagged wave follow-up without a new mention. Private channels reject untagged follow-ups and accept replies. Opted-out requesters never reach the classifier, and opted-out bystanders in channel history have their text redacted before classification.

## Proof against `origin/main` (`22f0b3b88`) and four cause layers

The problem still exists on `origin/main` (`22f0b3b88`):
1. **Mechanism:** `BrainConversations::question` in `rust/bin/dl-bot/src/modglue.rs:446-477` uses `implicit_brain_question` (ending with `?` or matching a German/English question prefix) and a one-shot `implicit_closed_at` flag. Any question directed at another member while `implicit_closed_at` is `None` is routed to Brain; conversely, any non-question message closes untagged follow-ups permanently until an explicit mention or reply to Brain. Untagged follow-ups are also not restricted to public channels.
2. **Why it was possible:** Candidate selection relied only on the single message's syntax and a sticky close flag instead of checking recent channel context and addressee.
3. **Why it went unnoticed:** The regression test `direct_brain_chat_stops_after_a_handoff_and_reopens_on_bot_reply` accepted an explicit reply to Brain to reopen the conversation instead of requiring a later untagged follow-up to work, and did not test an untagged question to another member before a non-question statement.
4. **Twins:** Both `MentionOwner::claims_message` (`will_answer`) and `handle_direct_message_event` call `conversation_question`. Keeping candidate selection side-effect-free and reusing the cached `BrainReplyOwners` decision ensures the classifier runs at most once per message. Guide proactive answers and `!brain` keep their own eligibility paths.

## Privacy check

- On `main`: Anthropic (`dl-ai-gateway`) already receives public channel messages and recent messages of other members for `ModerationText` / `ModerationVerify`; Deadlock-Brain (`dl-ai-gateway`) receives up to 6 recent messages of other members in the passive-help channel (`PassiveHelpResponder`) and single quoted messages on mention-replies. Fireworks AI receives pseudonymized Scrim team-channel messages (`ScrimLagebild`) and single-member inputs (`LfgFreitext`, `CoachingAnfrage`, `TurnierVorschlag`, `StreamerMatcher`, `Verbinder*`, `dev_access`).
- This change adds `LlmUseCase::BrainFollowupAddressee` on the standard Fireworks provider, sending up to 8 recent messages (300 chars max, role-labeled without usernames/IDs, mentions/URLs/16+-digit numbers/secrets stripped, opted-out bystanders redacted to `[entfernt]`) from public guild channels when a requester with an open conversation posts an untagged follow-up. Input and output are excluded from the Discord transparency feed while keeping usage tracking.
- Reported to the user before editing; user approved proceeding (`"Okay mach"`).
