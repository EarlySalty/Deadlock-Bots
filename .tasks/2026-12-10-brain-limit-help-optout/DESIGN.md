# Brain daily limit by question kind, no Brain after opt-out

Branch `fix/brain-limit-help-optout`, based on `40605f763` (per-user Brain queue and Postgres daily limit, see `.tasks/2026-12-10-brain-queue-and-limits/DESIGN.md`).

## Change 1: free server help, counted everything else. STOPPED, not built

The brief says: if the dl-bot side contract has no reliable category signal, stop and report.

That signal does not exist. The pinned contract is `brain-contracts` rev `4d7a725da39ad9ba4d3c30a30ae06be5388355e3`. Its parts:

- `bot_conversation.rs:633` `BotReply::Answered { text, signals, citations, artifacts, actions }` (dl-brain maps it to its own `ConversationReply`). `ReplySignal` (`:626`) has only `PateRequest` and `PitchOccasion`.
- `public_api.rs:222` `PublicAnswerResponse { contract_version, request_id, knowledge_release, status, text, citations, artifacts, actions }`.
- Neither type has a domain, intent, topic or category field. Both are `deny_unknown_fields`, so the bot cannot read a field the Brain does not yet send.

Rejected stand-ins:

- **Citation labels.** Discord live data, server help and game data all come out as the generic "Beleg N". The docs URL label already drifted once: dl-bot `valid_docs_url` still expects `Deadlock-Docs/blob/.../public/`, but the Brain sends `Deadlock-Brain/blob/<rev>/knowledge/public/...`. Also, the dl-bot `BrainOutcome::Answer(String)` path drops citations entirely.
- **Text or keyword heuristics.** Ruled out by the brief.

What is needed, owned by the v2 Brain orchestrator:

1. An explicit field on both `BotReply::Answered` and `PublicAnswerResponse`, for example `topic: server_help | other` (default `other`), set by the Brain from the knowledge domain it actually used.
2. A dl-bot bump of the pinned `brain-contracts` rev.
3. `BrainDailyLimit::admit` then changes from "count before the call" to "reserve before, refund after". The category is only known after the answer, so a `server_help` reply would release the reserved count. The admission bound by the answer deadline stays as it is.

The Deadlock-Brain repo was not touched.

## Change 2: no Brain at all for opted-out or deleted members. BUILT

### Rule

A member is hidden when `dl_central_db::PRIVACY_HIDDEN_PREDICATE` is true (`opted_out = TRUE OR deleted_at IS NOT NULL`). A hidden member gets:

- no Brain call,
- no daily-limit count,
- no stored turn.

An addressed ask gets one short German notice, `dl_brain::BRAIN_OPTED_OUT_TEXT`: "Für dich ist der Datenschutz-Opt-out aktiv, deshalb beantwortet dir das Brain keine Fragen. Mit /datenschutz-optin kannst du das wieder ändern."

A non-addressed ask stays silent. The earlier rules still hold: addressed asks always get a visible reply, and admission stays bounded by the answer deadline.

### Mechanism (two layers, one predicate)

1. **Limit admission.**
   - `take_daily_use` returns `DailyUse::OptedOut` (renamed from `Uncounted`) under the privacy row lock. It now does so even when the limit is 0.
   - `BrainDailyLimit::admit` maps that to `DailyAdmission::OptedOut`.
   - The in-memory `UnstoredDailyUse` counter from `40605f763` is removed.
   - Modglue and concierge turn `OptedOut` into the notice, or into silence for non-addressed asks, before any Brain call.
2. **Answerer gate** `dl_community::brain_privacy::PrivacyGatedAnswerer`.
   - It wraps both Brain answerers in `main.rs`: `community_brain` (concierge, FAQ, passive help, voice hint, invite lounge) and the modglue `BrainHandler.answerer`.
   - Every `AiAnswerer` method that carries a user checks `brain_usage::brain_withheld` first and returns `BrainError::Withheld` without calling the Brain.
   - `dl_brain::answer_discord_query_with_history` maps `Withheld` to `BrainOutcome::OptedOut`.
   - This layer covers the paths without a limit check (concierge DM, Pate and onboarding, FAQ, passive help, voice hint, invite lounge), and the limit's fail-open path.
   - `BrainApiAnswerer::new` in `main.rs` is the only Brain client construction in the workspace, so no path bypasses the gate.

### Path sweep

| Path | Addressed? | Hidden member gets |
|---|---|---|
| `!brain` public (`handle_brain_question`) | yes | notice |
| `/brain` slash (`outcome_for_question`) | yes | notice, ephemeral (the only path where hiding it is possible) |
| Mention, reply to a bot turn, DM (modglue `answer_discord_event`, `BrainAsk::Addressed`) | yes | notice, no conversation record |
| Implicit follow-up (`BrainAsk::Implicit`) | no | silence |
| Proactive guide (`BrainAsk::Proactive`) | no | silence, pending slot cleared |
| Concierge public support | yes (by channel) | notice |
| Concierge DM, Pate, onboarding tour (`answer_bound_decision` through the stateless path) | yes | notice, outcome `privacy_stateless`, no ❌ reaction |
| FAQ chat (`lookup_bound`) | yes (by channel) | notice, unstored (`faq_turn_writable` rechecks privacy) |
| FAQ ticket shadow | no | silence (`Err` maps to `Transport`) |
| Passive help | no | silence, info log instead of warn |
| Voice change hint | no | silence |
| Invite lounge | no | already skipped before any Brain call via `store.opted_out`; the gate only catches races |

### Texts

These texts promised that direct questions are still answered "ohne Verlauf" after opt-out. They now say that das Brain answers no questions:

- concierge `T0_TEXT`,
- concierge `OPTOUT_TEXT`,
- concierge `FORGET_TEXT` (its en dashes were removed as well),
- FAQ `FAQ_PRIVACY_BLOCK_TEXT`.

No "der Brain" was found in user-facing Rust strings.

### Own choices (not decided by the user)

- **Notice wording.** The proposed text named `/datenschutz-optout`, which does not exist. The real commands are `/datenschutz` (sets the opt-out) and `/datenschutz-optin`. The notice therefore names only `/datenschutz-optin` and words the first half as "Für dich ist der Datenschutz-Opt-out aktiv".
- **Gate DB error.** If `brain_withheld` cannot be read, the gate fails open: it answers and logs a warn. This matches the daily limit's existing fail-open on counter errors. The alternative is fail-closed: `BRAIN_UNAVAILABLE_TEXT` for addressed asks and silence for ambient ones, so a DB hiccup would answer nobody but never reach a hidden member. This is a privacy trade-off the user has not decided.
- **Slash notice ephemeral.** `/brain` shows the notice only to the asker, because it reveals a privacy status. Mention and `!brain` replies cannot be ephemeral, so there the notice is public, as the daily-limit text is.
- **Deleted members.** `/datenschutz-optin` (`privacy::set_opt_in`) clears both `opted_out` and `deleted_at`, so the notice's instruction is true for deleted members too.
- **Race window.** A member who opts out while a Brain call is already in flight still gets that answer. Concierge and FAQ do not store it, because both recheck privacy under lock before writing.

## Tests (only for the new rule)

- `dl-central-db` `brain_usage::opted_out_and_deleted_members_are_withheld`: opted-out and deleted members are withheld; others are not.
- `dl-central-db` `brain_usage::opted_out_member_is_withheld_without_a_stored_count`: renamed; still asserts no count row.
- `dl-community` `brain_daily_limit::opted_out_members_are_withheld_without_a_count`: `OptedOut` at limit 0 and limit 2, three times.
- `dl-community` `faq::bestehender_faq_chat_bekommt_nach_optout_nur_den_hinweis_ohne_brain`: replaces the test that pinned the old stateless answer. It now asserts the notice, no Brain call and no stored messages.
- `dl-bot` `modglue::abgemeldete_mitglieder_bekommen_nur_den_hinweis_und_folgefragen_bleiben_still`:
  - The mention gets the notice, both from the limit layer and, with the counter failing open, from the gate layer.
  - The implicit follow-up stays silent.
  - No Brain call, and the conversation is not extended.
- `dl-community` `concierge::tour_frage_nach_optout_bekommt_nur_den_hinweis_ohne_brain`: replaces the test that pinned the old stateless tour answer. The gated brain gets zero calls, the notice is sent with the tour components, the outcome is `privacy_stateless`, and no conversation row is written.
- `dl-bot` `tests::direkte_discord_antworten_nutzen_den_eigenen_brain_consumer`: the source scan now asserts that both Brain answerers in `main.rs` are wrapped by `PrivacyGatedAnswerer::wrap(`, so a refactor cannot drop the gate silently.
- `dl-community` `concierge::sichtbare_texte_erklaeren_den_globalen_optout_vorher_und_nachher`: updated for the new text promise, now also covering `FORGET_TEXT`.

## Proof

All DB runs used `test-db-run` against a throwaway DB on ionos.

- `cargo-slot test -p dl-community -p dl-bot -p dl-brain --features dl-community/testing`: dl-brain 36 passed.
- After the follow-up commit, `cargo-slot test -p dl-community -p dl-bot --features dl-community/testing`:
  - dl-bot: 534 passed.
  - dl-community: 683 passed. The base had 684; two old opted-out limit tests were dropped and one new test added.
- `cargo-slot test -p dl-central-db --features testing --lib brain_usage`: 4 passed.
- `passive_help` re-run after its log arm change: 9 passed.
- `cargo fmt --check` is clean for dl-brain, dl-community, dl-central-db and dl-bot.
- `cargo-slot clippy`: no warning on a changed line. The `async_trait` `must_use` lint on the new trait is the same lint every existing `#[async_trait]` trait in the workspace carries.

## Open points

- Change 1 is blocked on the Brain contract field described above (v2 Brain orchestrator).
- The public notice on mention and `!brain` reveals in the channel that the asker has opted out. This follows the brief's rule that addressed asks always get a visible reply; slash is ephemeral.
- Brain knowledge pages (Deadlock-Brain `knowledge/public`) may still say that opted-out members get answers. That repo was off limits here; the v2 Brain owner should check.
- `origin/main` has moved past `40605f763`. Rebase only before merge.
