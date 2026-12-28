# Result: PR #481 (`fix/brain-discord-addressee-v2`)

## Status

- **Prerequisite Branch B (`fix/discord-direct-call-timeouts`):** gated to `ALLOW` (`HIGH: 0`, `MEDIUM: 0`) and merged onto `origin/main` as `ddc600c61` (deploy pending).
- **This branch (`fix/brain-discord-addressee-v2`):** rebased onto `origin/main` (`ddc600c61`, which also contains `earlysalty/brain-wp10-bot-actions` @ `1544497d0` and `fix/scam-revoke-button` @ `df8e7e7e6`), local `modglue.rs` timeout helpers replaced by `DiscordAdapter::rest` and `DiscordAdapter::rest_until`, and rebuilt for Gate-Manager findings #1–#4 plus all four LOW findings.
- **Gate / merge / deploy state:** awaiting final gate review on `fix/brain-discord-addressee-v2` (not yet gated to `ALLOW`, not merged to `main`, not deployed).

## 1. Proof against `origin/main`

The bug still existed on `origin/main` (including after `1544497d0`):
- `rust/bin/dl-bot/src/modglue.rs` (`BrainConversations::question`) used `implicit_brain_question` (syntax/prefix heuristic) plus sticky `implicit_closed_at`.
- Untagged questions addressed to another member before a non-question statement were still answered by Brain; any non-question statement permanently closed untagged follow-ups until an explicit mention or reply to Brain; untagged follow-ups were also allowed in private channels.

## 2. Privacy check

- **Already on `main`:** Anthropic via `dl-ai-gateway` receives public channel messages and recent messages of other members (`ModerationText` / `ModerationVerify`); Deadlock-Brain via `dl-ai-gateway` receives up to 6 recent messages of other members in the passive-help channel (`PassiveHelpResponder`), quoted messages on mention-replies, and public channels via Brain read tools. Fireworks AI received pseudonymized Scrim team-channel chat (`ScrimLagebild`) and single-member feature inputs, not general public channel history of bystanders.
- **Added by this branch:** `LlmUseCase::BrainFollowupAddressee` on the Fireworks provider, sending up to 8 recent public-channel messages (head+tail truncated to 600 chars for Brain replies and 300 chars for member lines/questions, role-only labels without usernames/IDs, mentions/URLs/16+-digit numbers/secrets redacted, excluded from the Discord transparency feed, usage tracking kept). Added requester opt-out fail-closed check (never calls classifier) plus opt-out redaction (`[entfernt]`) for bystanders in `recent_chat` and quoted third-party authors in `previous_question_to_brain`.
- **User decision:** Explained in full before building; user approved proceeding (`"Okay mach"` and `"Fix alles jag das durch das Review gate und wenn alles erledigt ist dann bist du fertig"`).

## 3. Changes and verification

Touched files on `fix/brain-discord-addressee-v2` (relative to `origin/main` `ddc600c61`):
- `rust/crates/dl-discord/src/adapter.rs`: adds `DiscordAdapter::rest_until(deadline, call)` capped at `min(deadline, now + call_timeout)` plus timeout unit test.
- `rust/bin/dl-bot/src/brain_followup.rs` (new): Discord channel history extraction via `DiscordAdapter::rest_until` (accepting queued follow-ups whose `message_id` precedes Brain's reply ID and returning empty context instead of `None` on empty history), redaction, head+tail truncation preserving closing questions (`BRAIN_CONTEXT_TEXT_LIMIT = 600`, `CONTEXT_TEXT_LIMIT = 300`), and bounded `is_addressed_to_brain` classifier.
- `rust/bin/dl-bot/src/modglue.rs`: `BrainConversations::question` (`ConversationQuestion::Directed` / `Unaddressed`, reply check before `<@` check), bounded TTL `followup_decisions` cache keyed by `(message_id, last_brain_reply_id)` so queued follow-ups evaluate fresh after an in-flight Brain reply records without double-classifying the same turn, per-conversation `bare_mention_suppressed` (only suppressed in public channels with classifier enabled and cleared after chatter/non-Brain messages), `followup_is_for_brain` with configurable `followup_budget` and requester/bystander/quoted-author opt-out redaction, `BrainQuestion::quoted_author_id` preserving `BrainQuestion::origin`, `fetch_message`/`fetch_messages` using `DiscordAdapter::rest` / `rest_until`.
- `rust/bin/dl-bot/src/main.rs`: wires `privacy_gate`, `privacy_budget`, `followup_budget`, `followup_decisions`, and `followup_classifier` (`LlmUseCase::BrainFollowupAddressee`).
- `rust/crates/dl-ai/src/chat_provider.rs`: adds `LlmUseCase::BrainFollowupAddressee` (`max_retries: 0`, excluded from transparency wrapper, usage tracking kept).
- `rust/crates/dl-ai/src/transparency.rs`: adds label `"Adressat einer Brain-Folgenachricht"` and documents the `wraps_transparency` exclusion for internal routing classifiers in the module doc comment.
- `rust/crates/dl-core/src/bot_config.rs`, `rust/crates/dl-core/src/runtime_config.rs`, & `rust/crates/dl-core/src/settings_catalog.tsv`: adds `UseCase::BrainFollowupAddressee`, `"BRAIN_FOLLOWUP_ADDRESSEE"` runtime mapping, all 6 `llm.use_cases.brain_followup_addressee.*` catalog rows, and `runtime.ai.brain_followup_check_timeout_ms` (default 5000 ms, range 500..=15000 ms).

Verification (remote via `cargo-slot`, zero local Rust compilation):
- `rustfmt --edition 2021` on all touched Rust files: pass.
- `CARGO_SLOT_GCP_ENABLED=0 SQLX_OFFLINE=true cargo-slot clippy --manifest-path rust/Cargo.toml --no-deps -p dl-core -p dl-ai -p dl-community -p dl-discord -p dl-bot --all-targets -- -A clippy::double_must_use`: pass, 0 warnings in touched files.
- `dl-core --lib` (includes `admin_settings`, `bot_config`, and `runtime_config` tests): 65 passed, 0 failed, 2 ignored.
- `dl-ai --lib -- chat_provider:: transparency::`: 59 passed, 0 failed.
- `dl-community --lib -- brain_reply_owner::`: 0 passed, 0 failed (module compiles cleanly; ownership integration tested in `dl-bot`).
- `dl-bot --bin dl-bot -- modglue:: brain_followup::`: 121 passed, 0 failed, 1 ignored (including `recent_lines_accepts_queued_followup_before_brain_reply_id`, `context_text_preserves_closing_question_in_long_brain_answer_and_prompt`, `queued_followup_arriving_while_first_answer_is_in_flight_still_gets_answered`, `bare_mention_asks_again_in_private_channels_and_after_public_chatter`, `followup_addressee_is_decided_per_message_and_chatter_uses_no_quota`, `direct_reply_to_brain_with_member_mention_keeps_working_and_quoted_optout_is_redacted`, `stalled_followup_history_classifier_and_referenced_fetch_finish_within_budget`, `gespraech_nackte_erwaehnung_fragt_einmal_und_nimmt_folgefrage_an`, `empty_mentions_do_not_interrupt_a_lane_wave_conversation`, and `abgemeldete_mitglieder_bekommen_den_hinweis_nur_privat_und_folgefragen_bleiben_still`).
- `git diff --check` & `gitleaks git --staged --redact`: clean, 0 leaks.

## 4. Gate history (stops and releases)

1. **`fix/brain-discord-addressee-v2` (pre-rebase):**
   - Mechanical pre-gate (`e28321765`): blocked on hard-coded `HISTORY_FETCH_TIMEOUT`; fixed in `2c1ad70df`.
   - Round 1 (`2c1ad70df`): `BLOCK` (`HIGH: 4`, `MEDIUM: 6`); all 10 fixed in `87f4472f8`.
   - Round 2 (`87f4472f8`): `BLOCK` (`HIGH: 0`, `MEDIUM: 3`, `FIXED: #1..#10`); all 3 fixed in `2e488d507`.
   - Round 3 (`2e488d507`): `BLOCK` (`HIGH: 0`, `MEDIUM: 4`, `FIXED: #11..#13`). Gate-Manager stop #1 ordered split into Branch A + Branch B; released 1 round via `--nutzer-weiter` after `44d44ad69`.
   - Round 4 (`44d44ad69`): `BLOCK` (`HIGH: 0`, `MEDIUM: 10`). Gate-Manager stop #2 ordered Branch B to merge first, then rebase Branch A onto `origin/main` and release 1 round via `--nutzer-weiter`.
2. **Prerequisite Branch B (`fix/discord-rest-call-timeout` -> `fix/discord-direct-call-timeouts`):**
   - `fix/discord-rest-call-timeout` ran 4 rounds (`5f7bccdfb` -> `fe0cb0346` -> `271163c75` -> Fresh Fixer `1f24629d6`); Gate-Manager ordered a clean split into Part A (direct non-retrying calls, zero broker-write changes) and Part B (broker-supervised & retried writes tracked in `OFFENE-URSACHEN.md`).
   - `fix/discord-direct-call-timeouts` passed `gate-review` -> `ALLOW` (`ddc600c61`, `HIGH: 0`, `MEDIUM: 0`) and merged onto `origin/main`.
3. **`fix/brain-discord-addressee-v2` (rebased onto `ddc600c61`):**
   - Gate-Manager rebuild round fixed Findings #1–#4 (follow-up decision timing cache + `recent_lines` queued follow-up handling, head+tail context truncation, bare-mention suppression rule in private channels and after public chatter) and all 4 LOW findings (`UseCase::BrainFollowupAddressee`, 6 `settings_catalog.tsv` rows, `transparency.rs` doc comment, accurate `RESULT.md`).
   - Awaiting final gate review.

## 5. Open follow-up (Part B in `OFFENE-URSACHEN.md`)

- Tracked in `/home/nathanael/Documents/claude-config/orchestrierung/OFFENE-URSACHEN.md` (`a469e30`): broker-supervised writes (`send_raw`, `create_channel`, `create_role`, `create_invite`), auto-retrying / startup-retried non-idempotent POST writes (`send_raw_public`, `deliver_dm` final send, `CoachingReqGlue::create_thread`, `InviteGlue::create_permanent_invite`, `FaqGlue::post_rich`, `FeedbackGlue::post_rich`, `ConciergeGlue::send_channel_v2`), direct `twitch_invites_personal.rs` -> `create_invite` without `run_idempotent`, and HOOK-BACKLOG twins (`router.rs:769`, `handlers.rs:511`, `tempvoice/interface.rs:2290`, `stats.rs:470`). Needs user decision on broker/retried write timeout vs idempotency retry semantics before starting Task B.
