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

The notice is only ever shown privately (integrator decision, gate round 1):

- `/brain`: ephemeral reply.
- Bot DM, onboarding tour DM, the member's own fallback channel (owner-only overwrites) and the member's private FAQ chat: direct reply in that channel.
- Every guild channel that others can read (public channels, non-public guild channels, #server-bot-fragen, the Pate request channel, Patenschaft channels): nothing is posted in the channel, the 👀 reaction is removed, no ❌ is added, and the notice goes out as a DM instead. If the DM fails, nothing else happens. The DM goes out at most once per member per Berlin day (`brain_privacy::PrivacyNotices`, in memory, nothing stored, one instance shared by modglue and concierge).

A non-addressed ask stays silent. The earlier rules still hold: admission stays bounded by the answer deadline.

The opt-out check fails closed (user decision, gate round 1). If `brain_withheld` errors or takes longer than its 2 s budget, the gate returns `BrainError::Backend` and the Brain is not called. Addressed asks get the existing `BRAIN_UNAVAILABLE_TEXT` (it discloses nothing, so it may appear in a public channel); non-addressed asks stay silent. The daily limit stays fail-open for its own errors when the effective limit is above zero, because every Brain call still has to pass the gate, which only proceeds on a positive "not withheld" result. With an effective limit of zero it fails closed (see gate round 8).

### Mechanism (two layers, one predicate)

1. **Limit admission.**
   - `take_daily_use` returns `DailyUse::OptedOut` (renamed from `Uncounted`) under the privacy row lock. It now does so even when the limit is 0.
   - `BrainDailyLimit::admit` maps that to `DailyAdmission::OptedOut`.
   - The in-memory `UnstoredDailyUse` counter from `40605f763` is removed.
   - Modglue and concierge turn `OptedOut` into the notice, or into silence for non-addressed asks, before any Brain call.
2. **Answerer gate** `dl_community::brain_privacy::PrivacyGatedAnswerer`.
   - It wraps both Brain answerers in `main.rs`: `community_brain` (concierge, FAQ, passive help, voice hint, invite lounge) and the modglue `BrainHandler.answerer`.
   - Every `AiAnswerer` method that carries a user checks `brain_usage::brain_withheld` first and returns `BrainError::Withheld` without calling the Brain. A DB error or a check slower than `PRIVACY_CHECK_BUDGET` (2 s) returns `BrainError::Backend`, also without calling the Brain. The only ungated method, `answer(question)`, carries no user; its callers are the synthetic probe in `main.rs` and the `qa_probe` example.
   - `dl_brain::answer_discord_query_with_history` maps `Withheld` to `BrainOutcome::OptedOut`.
   - This layer covers the paths without a limit check (concierge DM, Pate and onboarding, FAQ, passive help, voice hint, invite lounge), and the limit's fail-open path.
   - `BrainApiAnswerer::new` in `main.rs` is the only Brain client construction in the workspace, so no path bypasses the gate.

### Path sweep

| Path | Addressed? | Hidden member gets |
|---|---|---|
| `!brain` public (`handle_brain_question`), limit layer and gate layer | yes | nothing in the channel, notice by DM (once a day) |
| `/brain` slash (`outcome_for_question`) | yes | notice, ephemeral |
| Mention or reply to a bot turn in any guild channel (modglue `answer_discord_event`, `BrainAsk::Addressed`), limit layer and gate layer | yes | nothing in the channel, 👀 removed, no ❌, notice by DM (once a day), no conversation record |
| Bot DM (modglue `answer_discord_event`, `guild_id = None`) | yes | notice as a direct reply |
| Implicit follow-up (`BrainAsk::Implicit`) | no | silence |
| Proactive guide (`BrainAsk::Proactive`) | no | silence, pending slot cleared |
| Concierge #server-bot-fragen, limit layer (`refusal`) and gate layer (`deliver_withheld`) | yes (by channel) | nothing in the channel, notice by DM (once a day) |
| Concierge Pate request channel and Patenschaft channels (`shared_channel: true`) | yes | nothing in the channel, 👀 removed, notice by DM (once a day) |
| Concierge DM, own fallback channel, onboarding tour (`shared_channel: false`) | yes | notice in that private channel, outcome `privacy_stateless`, no ❌ reaction |
| FAQ chat (`lookup_bound`, owner-checked private channel) | yes (by channel) | notice, unstored (`faq_turn_writable` rechecks privacy) |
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
- **DM intent for the notice.** See "Gate round 3" below: the notice is a reply DM (`DmIntent::Reply`) behind a DM-only opt-out check, not a proactive DM. It carries no "Keine Bot-Nachrichten mehr" button.
- **Which channels count as private.** Only a bot DM, the member's own fallback channel (`verified_private_fallback`, owner-only overwrites) and the member's own FAQ chat (`private_faq_channel_owned_by_user`). Every other guild channel, including non-public ones, counts as shared.
- **Day limit scope.** The once-per-day limit applies only to the DM sent instead of a channel post. Ephemeral and private-channel replies answer every ask, because each is a direct answer to the asker. A failed DM still uses up the day, so a member with closed DMs is not retried on every message.
- **Privacy check budget.** The gate bounds its own check by `runtime.ai.brain_privacy_check_timeout_ms` (default 2 s, same as the daily-limit admission budget `brain_daily_admission_timeout_ms`), because FAQ ticket shadow, passive help, voice hint and invite lounge do not all wrap the Brain call in the answer deadline. Callers with a deadline bound it further.
- **Deleted members.** `/datenschutz-optin` (`privacy::set_opt_in`) clears both `opted_out` and `deleted_at`, so the notice's instruction is true for deleted members too.
- **Race window.** A member who opts out while a Brain call is already in flight still gets that answer. Concierge and FAQ do not store it, because both recheck privacy under lock before writing.

## Gate round 1 twin sweep

Class 1, "a privacy-status notice reaches a channel others can read". Search: `BRAIN_OPTED_OUT`, `BrainOutcome::OptedOut`, `DailyAdmission::OptedOut`, `BrainError::Withheld` over the branch diff and the files it touches. 14 members:

| Member | State |
|---|---|
| modglue `public_bodies_for_outcome` OptedOut arm | fixed: returns no body |
| modglue `handle_brain_question` limit layer | fixed: DM |
| modglue `handle_brain_question` gate layer | fixed: DM |
| modglue `answer_discord_event` limit layer, guild channel | fixed: DM, no 👀 |
| modglue `answer_discord_event` gate layer, guild channel | fixed: DM, 👀 removed |
| modglue `answer_discord_event` OptedOut text arm | exempt: reached only for `guild_id = None` (bot DM) |
| modglue slash `outcome_for_question` | exempt: ephemeral |
| concierge `refused_text` in #server-bot-fragen | fixed: replaced by `refusal` enum, Withheld goes to DM |
| concierge `answer_bound_decision` Withheld | fixed: returns `withheld: true`; both senders route through `deliver_withheld` |
| concierge `answer_dm_question_inner` (Pate, Patenschaft, DM, fallback, tour) | fixed: `deliver_withheld` before any store or send |
| concierge `send_stateless_reply_inner` (#server-bot-fragen, Pate fallback) | fixed: `deliver_withheld` |
| FAQ `lookup_bound` Withheld | exempt: owner-checked private FAQ channel |
| passive help Withheld | exempt: silent |
| `dl_brain::answer_discord_query_with_history` Withheld mapping | exempt: maps only; the senders above decide the surface |

Class 2, "an unreadable privacy state reaches the Brain". Search: every `Err(` arm in `brain_privacy.rs` and `brain_daily_limit.rs`, plus every consumer of the gated answerers. 9 members:

| Member | State |
|---|---|
| `PrivacyGatedAnswerer::admit` error arm | fixed: `BrainError::Backend`, no Brain call |
| `PrivacyGatedAnswerer::admit` held check | fixed: configured budget (default 2 s), then `BrainError::Backend` |
| `BrainDailyLimit::admit` error arm | fail-open only when the effective limit is above zero; zero (including a timed-out role lookup with default 0) stays closed since gate round 8 |
| modglue mention/DM `BackendError` | unavailable text for addressed asks, silence otherwise |
| modglue `!brain` and `/brain` `BackendError` | unavailable text |
| concierge `answer_bound_decision` `Err(_)` | unavailable text |
| FAQ `lookup_bound` / `lookup_ticket` `Err(_)` | unavailable text / `Transport` |
| passive help, voice hint | silence |
| invite lounge `converse` error | `None`: silent or retried later, each retry passes the gate again |

## Gate round 2: configurable timeouts

Class "a timeout or time budget written as a literal". Members in the branch files, now `runtime.ai` internal settings in dl-core `runtime_config.rs` with today's values as defaults, range-checked and listed in `settings_catalog.tsv`:

| Member | Setting | Default | Range |
|---|---|---|---|
| modglue `send_privacy_notice_dm` (was `BRAIN_NOTICE_DM_TIMEOUT`) | `brain_notice_dm_timeout_ms` via `PrivacyNotices::dm_timeout` | 3000 | 500..=15000 |
| concierge `dm_privacy_notice` (was `CONCIERGE_DISCORD_IO_TIMEOUT`, same 3 s) | same `PrivacyNotices::dm_timeout` | 3000 | 500..=15000 |
| `PrivacyGatedAnswerer::admit` (was `PRIVACY_CHECK_BUDGET`) | `brain_privacy_check_timeout_ms` via `privacy_check_budget` | 2000 | 100..=10000 |
| `BrainDailyLimit::admit` (was `ADMISSION_BUDGET`) | `brain_daily_admission_timeout_ms` via `BrainDailyLimit::from_options` | 2000 | 100..=10000 |

Wiring in `main.rs` follows `AskerScopeLimits::from_options(&operating.runtime.ai)`. Left alone: `CONCIERGE_DISCORD_IO_TIMEOUT` and `BRAIN_CONVERSATION_TTL` are on `origin/main` unchanged and not touched by this branch.

## Tests (only for the new rule)

- `dl-central-db` `brain_usage::opted_out_and_deleted_members_are_withheld`: opted-out and deleted members are withheld; others are not.
- `dl-central-db` `brain_usage::opted_out_member_is_withheld_without_a_stored_count`: renamed; still asserts no count row.
- `dl-community` `brain_daily_limit::opted_out_members_are_withheld_without_a_count`: `OptedOut` at limit 0 and limit 2, three times.
- `dl-community` `faq::bestehender_faq_chat_bekommt_nach_optout_nur_den_hinweis_ohne_brain`: replaces the test that pinned the old stateless answer. It now asserts the notice, no Brain call and no stored messages.
- `dl-bot` `modglue::abgemeldete_mitglieder_bekommen_den_hinweis_nur_privat_und_folgefragen_bleiben_still` (replaces the test that pinned the public reply):
  - Mention and `!brain` in a guild channel, from the limit layer and, with the counter failing open, from the gate layer: nothing in the channel, exactly one notice DM for all four asks.
  - In a non-public guild channel, 👀 is added and removed, no ❌, no second DM the same day.
  - A bot DM gets the notice as a direct reply.
  - The implicit follow-up stays silent, no Brain call, the conversation is not extended.
- `dl-bot` `modglue::ein_gesperrter_hinweis_dm_bleibt_still`: a failed DM leaves the channel empty and adds no reaction.
- `dl-bot` `modglue::ohne_lesbaren_datenschutzstatus_fragt_niemand_das_brain`: counter and gate both failing, mention and `!brain` get the unavailable text, zero Brain calls.
- `dl-community` `brain_privacy::tests`: gate error and held gate never reach the Brain; only `Ok(false)` does; the notice limit allows one per member and day.
- `dl-community` `concierge::optout_hinweis_in_geteilten_kanaelen_nur_einmal_am_tag_per_dm`: #server-bot-fragen and the Pate request channel post nothing, one DM in total, zero Brain calls.
- `dl-community` `concierge::optout_aus_der_tageszaehlung_postet_nichts_in_serverfragen`: limit-layer opt-out in #server-bot-fragen, DM failing, two asks: nothing posted, one DM attempt.
- `dl-community` `concierge::unlesbarer_datenschutzstatus_fragt_das_brain_nicht`: gate error gives the unavailable text and zero Brain calls.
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
- Gate round 1 fix, `test-db-run dlcentral_test_optout_r1 -- cargo-slot test -p dl-community -p dl-bot -p dl-brain --features dl-community/testing`: dl-bot 536 passed, dl-community 690 passed, dl-brain 36 passed. dl-central-db `brain_usage`: 4 passed.
- `passive_help` re-run after its log arm change: 9 passed.
- Gate round 2 fix, `cargo-slot test -p dl-core`: all green (settings catalog and range tests included). `test-db-run dlcentral_test_optout_r2 -- cargo-slot test -p dl-community -p dl-bot -p dl-brain --features dl-community/testing`: dl-bot 536 passed, dl-community 692 passed, dl-brain 36 passed.
- `cargo fmt --check` is clean for dl-brain, dl-community, dl-central-db and dl-bot.
- `cargo-slot clippy`: no warning on a changed line. The `async_trait` `must_use` lint on the new trait is the same lint every existing `#[async_trait]` trait in the workspace carries.

## Gate round 3: the notice DM was suppressed by the DM gate

Finding: both notice senders used a proactive intent (modglue `DmIntent::Proactive("brain_privacy_notice")`, concierge `send_dm_v2` = `Proactive("concierge")`). The proactive DM gate (`core.dm_suppression_lookup`, migration `20261206103000`) also suppresses every member with `core.user_privacy.opted_out` or `deleted_at`, so the notice could never reach the members it is for. The tests passed because the mocks accepted every DM.

Rules found:

- `DmIntent::Reply` exists for answers to the member's own action and is not gated (`dm_gate.rs`, contract test `dm_gate_contract.rs`, used by reaction roles). `DM_OPTOUT_CONFIRMATION` promises that answers to the member's own commands still arrive.
- The `/datenschutz` texts (`privacy_ui.rs`) are about storage and promise nothing about DMs. The concierge `OPTOUT_TEXT` promises "melde mich nicht mehr von selbst", which rules out proactive messages, not answers to the member's own ask. In practice the concierge opt-out also sets `bot.concierge_profiles.opted_out`, which is a DM opt-out source, so these members get no notice DM at all (see open points).
- The brief requires that a member with the global DM opt-out still gets no notice DM, which is stricter than plain `Reply`.

Fix:

- New migration `20261210110000_dm_optout_lookup_without_privacy.sql`: `core.dm_optout_lookup` holds every DM opt-out term of the old lookup (pending raw rows during the contract, active opt-out sources, raw row before the contract, keyed suppression tags, fail-closed raise). `core.dm_suppression_lookup` now calls it and adds the privacy term, so both share one definition and the proactive semantics are unchanged.
- `dl_central_db::dm_optout::claim_requested_dm_send`: the same advisory lock and transaction as `claim_dm_send`, with the DM-only lookup. Nothing new is stored.
- `dl_discord::dm_gate::claim_requested_reply` and `DiscordAdapter::deliver_requested_reply_dm`: open the DM channel with `DmIntent::Reply`, hold the DM-only claim across the send. No database means `GateUnavailable`, no DM.
- modglue `privacy_notice_dm` and the new concierge port method `send_privacy_notice_dm` both use `deliver_requested_reply_dm`. `send_dm_v2` stays proactive for its other callers. The once-a-day limit (`PrivacyNotices`) is unchanged.

Twin sweep, pattern: every `Proactive`, `send_dm_v2`, `deliver_dm`, `open_dm_channel`, `claim_dm_dispatch` added in `git diff origin/main...HEAD`. Members: modglue `privacy_notice_dm` (fixed) and concierge `dm_privacy_notice` (fixed). Exempt: the daily-limit refusal, the bot-DM notice, the concierge private-channel notice and the FAQ notice are channel replies (`reply`, `send_unstored_answer`), not gated DMs. No other DM send in the branch.

Tests:

- `dl-discord` `dm_gate_contract::db::privacy_hidden_members_get_requested_replies_unless_they_stopped_dms` (real DB, runs with `--features dl-discord/testing` and a test DSN): opted-out and deleted members are blocked for proactive DMs but pass the requested-reply claim; a button DM opt-out and a feature DM opt-out (kv) block it; no database means `GateUnavailable`.
- `dl-community` concierge mock now models the DM gate: `send_dm_v2` returns `OptedOut` for privacy-hidden and DM-opted-out members, `send_privacy_notice_dm` only for DM-opted-out members. The notice tests mark the asker as privacy-hidden, so a notice sent through a proactive path fails them. New `optout_hinweis_respektiert_den_globalen_dm_optout`.
- `dl-community` `concierge::echte_optout_wege_entscheiden_ueber_den_hinweis_dm` (real DB, real flows): after `ConciergeStore::set_opted_out` with a profile the member is hidden, blocked for proactive DMs and also blocked for the notice DM; after `privacy::delete_user_data` (`/datenschutz`) the member is hidden, blocked for proactive DMs and gets the notice DM.
- `dl-bot` `modglue::optout_hinweise_laufen_ueber_den_antwort_dm_und_nicht_proaktiv`: source guard that both production notice senders call `deliver_requested_reply_dm` and contain no `Proactive`.

## Open points

- Change 1 is blocked on the Brain contract field described above (v2 Brain orchestrator).
- Resolved (decision changed after gate round 6, see "Gate round 6" below): an opted-out member whose notice DM cannot go out gets nothing in the channel, no text and no reaction.
- Brain knowledge pages (Deadlock-Brain `knowledge/public`) may still say that opted-out members get answers. That repo was off limits here; the v2 Brain owner should check.
- The DM-only lookup (`core.dm_optout_lookup`) is my own choice to meet the brief's "no DM after the global DM opt-out". Plain `DmIntent::Reply` would also reach DM-opted-out members, as `DM_OPTOUT_CONFIRMATION` allows.
- Resolved (decision changed after gate round 6, see "Gate round 6" below): a member who used the concierge opt-out button or the global DM opt-out gets nothing in the channel; their notice DM is blocked by the DM opt-out.
- `deliver_requested_reply_dm` opens the DM channel before the claim, like `deliver_dm`, so a DM-opted-out member gets a DM channel opened but no message.
- `core.dm_suppression_lookup` was replaced with the same semantics (it now calls `core.dm_optout_lookup`); the Twitch bot calls it too. `delta_privacy_cutover` 5/5 and `dm_suppression_startup` 1/1 pass with `--include-ignored`.
- `origin/main` has moved past `40605f763`. Rebase only before merge.

## Neutral fallback reply (user decision after gate round 3, superseded after gate round 6)

Superseded on 2026-12-10 by silence, see "Gate round 6" below. Kept as history; the code, constant and tests named here are gone.

Decision record: [DECISION-optout-neutral-reply.md](DECISION-optout-neutral-reply.md) (question, answer, date, why it discloses nothing).

When the notice DM cannot go out (DM opt-out from the concierge button or the global DM opt-out, closed DMs, gate unavailable, a failed send), the bot posts one neutral reply in the channel of the ask: "Dazu kann ich dir hier nicht antworten. Schau mal in /datenschutz." (`dl_brain::BRAIN_WITHHELD_NEUTRAL_TEXT`; `/datenschutz` is the registered command in `privacy_ui.rs`). The text does not reveal the privacy or opt-out status.

- One slot per member and Berlin day (`PrivacyNotices::claim_today`, in memory). The DM and the neutral reply share it: the reply is sent only after the DM attempt of the same claim failed, so a member gets one of the two per day, never both.
- Covered: modglue mention and reply to the bot (limit and gate layer), `!brain` in public and non-public channels, concierge #server-bot-fragen, Pate request and Patenschaft channels (`deliver_withheld` and the #server-bot-fragen limit layer). Non-addressed asks stay silent; they return before the notice.
- No Brain call and nothing stored on this path. The 👀 reaction in non-public channels is removed before the notice, as before; public paths never add it.
- Code: modglue `send_privacy_notice` (was `send_privacy_notice_dm`), concierge `privacy_notice` (was `dm_privacy_notice`).

Tests:

- `dl-bot` `modglue::gesperrter_hinweis_dm_wird_einmal_am_tag_zur_neutralen_antwort` (replaces `ein_gesperrter_hinweis_dm_bleibt_still`): notice DM blocked; an implicit follow-up stays silent and claims nothing; mention, `!brain` and a second mention on the same day give one DM attempt and exactly one neutral reply, no opt-out wording, no Brain call.
- `dl-bot` `modglue::neutrale_antwort_nach_gesperrter_hinweis_dm_raeumt_die_augen_ab`: gate layer, mention and `!brain` in public and non-public channels: one neutral reply each, 👀 added and removed in non-public channels, none in public ones.
- `dl-community` `concierge::optout_hinweis_respektiert_den_globalen_dm_optout`: DM opt-out, asks in #server-bot-fragen, Pate request and again #server-bot-fragen: one notice DM attempt, no DM delivered, one neutral reply in #server-bot-fragen only, no opt-out wording.
- `dl-community` `concierge::optout_aus_der_tageszaehlung_bekommt_bei_dm_fehler_eine_neutrale_antwort` (was `..._postet_nichts_in_serverfragen`): limit-layer opt-out, DM failing, two asks: one neutral reply.

Proof: `test-db-run dlcentral_test_optout_r4b -- cargo-slot test -p dl-community -p dl-bot -p dl-brain -p dl-discord --features dl-community/testing --features dl-discord/testing`: dl-bot 538 passed, dl-community 694 passed, dl-brain 36 passed, dl-discord 81 passed, `dm_gate_contract` 5 passed. `cargo fmt --check -p dl-bot -p dl-community -p dl-brain` clean.

## Gate round 5

Findings 1 to 3 (neutral channel reply instead of silence): `false`. They contradict the recorded user decision, see [DECISION-optout-neutral-reply.md](DECISION-optout-neutral-reply.md). No code change.

Finding 4, class "the neutral text is not a reply to the asker's message". Search: every send of `BRAIN_WITHHELD_NEUTRAL_TEXT` in `git diff origin/main...HEAD`. Members:

| Member | State |
|---|---|
| modglue `send_privacy_notice` (all four callers: `!brain` limit and gate layer, mention/reply limit and gate layer) | fixed: `direct_brain_reply_body(event, ...)`, `message_reference` to the ask |
| concierge `privacy_notice` from `deliver_withheld` (Pate request, Patenschaft, #server-bot-fragen gate layer) | fixed: `ConciergePort::reply_to_message(channel, ask message, text, None)` |
| concierge `privacy_notice` from the #server-bot-fragen limit layer | fixed: same, the ask comes from the routed message (`BrainFeedback`) |

The concierge has no ask message only on `handle_user_message` without a message id (tests); then the neutral reply is skipped and logged, never sent free-standing. The concierge neutral reply goes out as plain `content` through the existing reply-capable port method `reply_to_message` (no mentions allowed), while modglue sends it as the usual v2 body with `message_reference`.

Neighbours checked and exempt: the concierge #server-bot-fragen daily-limit text (`send_channel_v2` with `BRAIN_DAILY_LIMIT_TEXT`) and the modglue `!brain` bodies (`send_public_bodies`, no reference) are sent the same way on `origin/main`; this branch only moved them behind the new `refusal` / `refused_outcome` enums. They are not the neutral opt-out text and stay out of scope.

LOW items:

- 5 and 7 (DM send timed out, then the neutral reply followed): left. Treating a timeout as "delivered" would also silence a slow claim or a slow DM channel open and leave the member with nothing for the day, which contradicts the user decision; the rare double delivery is the smaller harm.
- 6 (limit 0 not enforced when the counter fails): fixed. `BrainDailyLimit::admit` now resolves the limit in its own step, then runs the counter. When the counter errors or times out and the limit is 0, it returns `Exhausted`. Only a role lookup that times out still fails open. Tests `brain_daily_limit::a_broken_counter_keeps_a_zero_limit_closed` and `a_held_counter_keeps_a_zero_limit_closed`; `opted_out_members_are_withheld_without_a_count` still proves `OptedOut` at limit 0 on a healthy counter.
- 8 (👀 and typing start in a Pate channel before the gate runs inside `converse`): left. It needs a privacy check before the feedback starts, an extra DB read on every Pate ask. No content is shown.

Tests changed: `assert_one_neutral_reply` in modglue now asserts the `message_reference` to the ask; the concierge neutral-reply tests use routed messages and assert `reply_to_message` to the ask message and no free-standing `send_channel_v2`.

Proof: `test-db-run dlcentral_test_optout_r5b -- cargo-slot test -p dl-community -p dl-bot -p dl-brain -p dl-discord --features dl-community/testing --features dl-discord/testing`: dl-bot 538 passed, dl-community 696 passed (two new daily-limit tests), dl-brain 36 passed, dl-discord 81 passed, `dm_gate_contract` 5 passed. `cargo fmt --check -p dl-bot -p dl-community -p dl-brain -p dl-discord` clean.

## Gate round 6: the neutral reply is replaced by silence

Decision changed on 2026-12-10 after gate round 6: findings 1 to 3 stood again, and the neutral channel reply was withdrawn. When the notice DM cannot go out (DM opt-out, closed DMs, gate unavailable, timeout, any other failure), the bot stays silent in the channel: no text and no reaction. Opted-out members get no Brain answer on any path; the notice DM still goes out once per Berlin day when it can be delivered. The neutral reply may return later only through the gate's user-approval path. Record: [DECISION-optout-neutral-reply.md](DECISION-optout-neutral-reply.md).

Causes: findings 1 to 3 `instance` (one class, two senders), finding 4 obsolete with the removal.

Class "an opted-out or withheld Brain answer produces a channel post". Search over `git diff origin/main...HEAD` and the touched senders: every `BrainOutcome::OptedOut`, `BrainError::Withheld`, `BrainRefusal::Withheld`, `DailyAdmission::OptedOut`, `BRAIN_OPTED_OUT_TEXT`, `privacy_notice` and `deliver_withheld`. Members:

| Member | State |
|---|---|
| modglue `send_privacy_notice` (`!brain` limit and gate layer, mention/reply limit and gate layer) | fixed: only the notice DM, no channel reply after a failed DM |
| concierge `privacy_notice` from `deliver_withheld` (Pate request, Patenschaft, #server-bot-fragen gate layer) and from the #server-bot-fragen limit layer | fixed: only the notice DM; the `ask` parameter is gone |
| modglue `answer_discord_event` non-addressed asks with a refusal or `OptedOut` | exempt: already silent, they return before the notice |
| modglue `answer_discord_event` `OptedOut` in a bot DM (`event.guild_id` is `None`) | exempt: the notice goes to the asker's own DM channel |
| modglue slash command `/brain` (`brain_ephemeral_reply(BRAIN_OPTED_OUT)`) | exempt: ephemeral, only the asker sees it |
| concierge `deliver_withheld` with `shared_channel: false` (bot DM, own fallback channel, onboarding tour) | exempt: private to the asker |
| faq `FaqChat` `BrainError::Withheld` | exempt: the member's own private FAQ chat channel |
| faq ticket lookup `OptedOut` (`KnowledgeLookup::Unanswerable`) | exempt: unchanged from `origin/main`, private ticket channel, no opt-out text |
| passive_help `BrainError::Withheld` | exempt: already silent, log only |

Removed remnants: `dl_brain::BRAIN_WITHHELD_NEUTRAL_TEXT`, the log events `brain_privacy_neutral_reply` and `brain_privacy_neutral_reply_without_ask`, the test helpers `assert_one_neutral_reply` and `assert_neutral_withheld_reply`, and the mock field `replied_contents` that only recorded the neutral text.

👀 reaction: on the normal path it never appears for opted-out askers. modglue checks the daily limit (which returns `OptedOut`) before it adds 👀, and adds 👀 only in non-public channels. 👀 shows briefly and is removed only when the daily counter fails or times out and the privacy gate inside the Brain call catches the opt-out, and on concierge Pate request and Patenschaft channels, where no limit check runs before the Brain call. Removing those would need an extra privacy DB read before every question, so they stay; no text appears and no ❌ is added.

Tests changed to assert silence:

- `dl-bot` `modglue::gesperrte_hinweis_dm_bleibt_im_kanal_still_und_kommt_einmal_am_tag` (was `gesperrter_hinweis_dm_wird_einmal_am_tag_zur_neutralen_antwort`): notice DM blocked; mention, `!brain` and a second mention the same day: one DM attempt, nothing sent to the channel after opt-out, no reaction, no Brain call.
- `dl-bot` `modglue::gesperrte_hinweis_dm_bleibt_still_und_raeumt_die_augen_ab` (was `neutrale_antwort_nach_gesperrter_hinweis_dm_raeumt_die_augen_ab`): gate layer, public and non-public channels: no channel send, 👀 added and removed only in non-public channels.
- `dl-community` `concierge::optout_hinweis_respektiert_den_globalen_dm_optout`: no `send_channel_v2`, no `reply_to_message`.
- `dl-community` `concierge::optout_aus_der_tageszaehlung_bleibt_bei_dm_fehler_still` (was `optout_aus_der_tageszaehlung_bekommt_bei_dm_fehler_eine_neutrale_antwort`): no `send_channel_v2`, no `reply_to_message`.


Proof: `test-db-run dlcentral_test_optout_r6 -- cargo-slot test -p dl-community -p dl-bot -p dl-brain -p dl-discord --features dl-community/testing --features dl-discord/testing`: dl-bot 538 passed, dl-community 696 passed, dl-brain 36 passed, dl-discord 81 passed, `dm_gate_contract` 5 passed. The concierge reaction assertion was rerun on its own (`test-db-run dlcentral_test_optout_r6c ... --lib concierge::tests::optout_`): 41 passed. `cargo fmt --check -p dl-bot -p dl-community -p dl-brain -p dl-discord` clean.

## Gate round 8

Causes: finding 1 `instance` (the zero-limit closure from the commit "neutral opt-out reply answers the asker's message" covered the counter error, not its sibling, the role-lookup timeout), finding 2 `regression` (text rewrite in this branch widened the `/datenschutz-optin` promise).

1. `brain_daily_limit.rs` `admit`: the closed check is now `limit.unwrap_or(self.default_limit) == 0`. A role lookup that misses the admission deadline resolves to `default_limit`, the same rule as a role source that returns `None`. With `default_limit = 0` the question stays closed (`Exhausted`); with `default_limit > 0` the behaviour is unchanged (answer without count). Also covers LOW 3. Tests: `a_held_role_lookup_keeps_a_zero_default_closed`, `a_held_role_lookup_answers_with_a_positive_default`.
   - Class sweep (pattern: every arm that answers when a limit is unknown): `git diff origin/main...HEAD` has one such arm, `BrainDailyLimit::admit`. Fixed.
2. Concierge texts. How a member lifts the "stopp" DM opt-out, from the code: `/datenschutz-optin` (`privacy.rs` `set_opt_in`) only clears `core.user_privacy`. Nothing in the repo resets `bot.concierge_profiles.opted_out` to FALSE. The "Doch wieder Nachrichten erhalten" button (`dm_gate.rs`, `core.dm_suppression_confirm`) refuses while `core.dm_optout_active_source` is non-null, which the concierge row keeps true, so it only yields `DM_OPTIN_STALE`. There is no self-service way. `T0_TEXT` and `OPTOUT_TEXT` now say: `/datenschutz-optin` allows storage again and das Brain answers again; that the bot does not write on its own is a separate setting and stays after that. The list item now says "der Bot schreibt dir nicht mehr von selbst", because the concierge source suppresses every gated proactive bot DM, not only the concierge.
   - Text sweep (pattern: every user-facing text in the branch with `/datenschutz-optin`, "hebst du", "aufheben"): `T0_TEXT`, `OPTOUT_TEXT` fixed. Exempt, they promise only storage or Brain answers: `FORGET_TEXT`, `STECKBRIEF_PRIVACY_TEXT`, `PATE_REQUEST_PRIVACY_TEXT`, `FAQ_PRIVACY_BLOCK_TEXT` (faq.rs), `BRAIN_OPTED_OUT_TEXT` (dl-brain). `privacy_ui.rs` `DELETE_SUCCESS_TAIL` is not in the branch diff.
   - Test `sichtbare_texte_erklaeren_den_globalen_optout_vorher_und_nachher` now also rejects "hebst du das" and requires the separate-setting sentence in both texts.
3. LOW 6: `unlesbarer_datenschutzstatus_fragt_das_brain_nicht` now asserts on `dm_attempts` and `notice_dm_attempts`, which count before any early return.

Left: LOW 4, 7, 8, 9 (no user meets a wrong outcome); LOW 5 speculative.

Checked for the new promise: after `/datenschutz-optin` the concierge row keeps `opted_out = TRUE` and `funnel_status = 'opted_out'`. No reader of the funnel status exists; `profile.opted_out` is read only by `cadence_due` (proactive cadence, covered by the separate-setting sentence) and `pending_steckbriefe` (presence-gated posting of an approved Steckbrief). Storage and Brain answers depend only on `core.user_privacy`, so the text holds. Catalog entries for the limit and admission timeout make no answer-on-timeout claim.

Open point: a member who wrote "stopp" has no self-service way to get proactive bot DMs back. That is an existing gap, not built here (no new feature in a fix round). The same stale row also keeps `pending_steckbriefe` from posting an approved Steckbrief for that member after `/datenschutz-optin`; pre-existing, not promised by the new text.

Proof: `test-db-run dlcentral_test_optout_r8 -- cargo-slot test -p dl-community -p dl-bot -p dl-brain -p dl-discord --features dl-community/testing,dl-discord/testing` all green (dl-community 698 passed); `cargo fmt --check -p dl-community` clean.

## Gate round 9

Cause: `regression` (the round 8 text fix added the sentence "Dass der Bot dir nicht von selbst schreibt, ist eine eigene Einstellung und bleibt auch danach bestehen"). On the path "vergiss mich" (profile deleted) then "stopp", `set_opted_out` updates no `bot.concierge_profiles` row, so no DM opt-out source exists and the sentence is false after `/datenschutz-optin`.

Class: every user-facing sentence in the branch about what `/datenschutz-optin` does or does not do. Rule: claim only what it does on every path, which is clearing `core.user_privacy`, so storage is allowed again and das Brain answers again. No claim that the DM setting stays or ends.

1. `T0_TEXT`, `OPTOUT_TEXT`: the separate-setting sentence is removed. The stop list keeps "der Bot schreibt dir nicht mehr von selbst": `OPTOUT_TEXT` is sent only when `set_opted_out` stored `core.user_privacy.opted_out = TRUE`, and `core.dm_suppression_lookup` (used by `claim_dm_send`/`check_dm_allowed` for every gated proactive DM) suppresses on that flag, so the item is true when the text is sent on every path, with or without a concierge profile. `T0_TEXT` describes the effect of "stopp", which is the same.
2. Sweep (pattern: `/datenschutz-optin`, "von selbst", "eigene Einstellung", "aufheben"/"heb" in `git diff origin/main...HEAD -- rust`): `T0_TEXT`, `OPTOUT_TEXT` fixed. Exempt, true on every path because they promise only storage or Brain answers: `FORGET_TEXT`, `STECKBRIEF_PRIVACY_TEXT`, `PATE_REQUEST_PRIVACY_TEXT`, `FAQ_PRIVACY_BLOCK_TEXT` (it lifts the Datenschutz-Opt-out, which is exactly what the command clears), `BRAIN_OPTED_OUT_TEXT`.
3. Test `sichtbare_texte_erklaeren_den_globalen_optout_vorher_und_nachher` pins the stop-list item and, for the text after `/datenschutz-optin`, requires "die Speicherung" and "das Brain antwortet dir wieder" and rejects both over-promises ("eigene Einstellung", "bleibt auch danach", "bleibt bestehen", "von selbst", "schreibt dir wieder", "alles wieder", "hebst du", "aufheben").

Proof: `cargo fmt --check -p dl-community` clean; `test-db-run dlcentral_test_optout_r9 -- cargo-slot test -p dl-community -p dl-bot -p dl-brain -p dl-discord --features dl-community/testing,dl-discord/testing` all green (dl-community 698 passed).
