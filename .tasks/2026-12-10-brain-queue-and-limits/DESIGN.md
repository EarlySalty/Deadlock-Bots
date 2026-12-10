# Brain queue, cooldown removal, daily limit, no silence

Source: `Deadlock-Brain/.tasks/2026-12-10-dm-test-failures/DIAGNOSE.md`, causes D and the dl-bot parts of B and E, plus the binding "User decisions (2026-12-10)".

## Cause layers

1. Mechanism (reproduced in DIAGNOSE.md run 54 and code reading):
   - `concierge.rs` `spawn_with_message_loop`, `faq.rs` `spawn` and `passive_help.rs` `spawn` await each handler inside the broadcast receive loop. One 65 s answer blocks every other user's message on that path.
   - `check_cooldown` (3 per 60 s) answers or swallows messages in the DM and public support paths.
   - `answer_dm_question_inner`, `send_stateless_reply_inner`, FAQ `answer_statefully` and the stateless FAQ branch return without a reply when the Brain is silent or fails. Modglue drops `NoAnswer`, `OutOfDomain`, `BackendError` (only a reaction) and `Suppressed` silently, and drops task 501 with only a log line.
   - The global stateful semaphore wait sits outside the 65 s Brain timeout, so the per-message bound starts late.
   - FAQ history selects only `role = 'user'`, so follow-ups lose the bot's side.
2. Why it was possible: each path was written as "answer or stay quiet" for ambient use and later reused for addressed questions; the receive loops were ported 1:1 from the serial Python cog loop; the daily limit is in-memory with notify-once.
3. Why nobody noticed: the release probe retries `unavailable` and grades only the final attempt; tests pin single messages, never two users at once; silent outcomes log only at info.
4. Same pattern elsewhere: modglue `!brain` loop (JoinSet with a 500 cap), passive help `try_acquire` busy gate, FAQ `Lagged(_) => continue` without a log. All three are in scope below. Ticket shadow (`handle_ticket_message`) already spawns per channel and is ambient; it stays.

## Target design

### Per-user ordered queue (`dl-community/src/user_queue.rs`)
- `UserQueue` keyed by author id. Each key has a FIFO lane; a lane worker is spawned on first push and exits when its lane is empty. Push and lane removal happen under one `std::sync::Mutex`, so no job is stranded.
- Each job runs in its own `tokio::spawn`; the worker awaits the handle, so a panic loses only that job and the lane continues.
- No bound, no drop, no merge. Different users run in parallel.
- Receive loops only enqueue. Owner checks (`may_reply`, `note_foreign_message`, modglue `answers_unprompted_path`) run inside the job, so per-user order holds for them too.
- Used by concierge, FAQ, passive help and modglue. Modglue proactive guide answers stay outside the queue (ambient, aborted when a newer guide question arrives).
- Passive help splits `observe` (age, owner, dedupe, context, prefilter, reply gap; in receive order) from `answer` (queued); the reply gap is checked again after the admission wait.

### Deadline from pickup
- `answer_timeout` = `runtime.ai.brain_api_timeout_ms` (named default constant `BRAIN_API_DEFAULT_TIMEOUT_MS = 65_000` in `runtime_config.rs`; main.rs uses it instead of the literal).
- The job computes `deadline = Instant::now() + answer_timeout` at first poll (pickup).
- `tokio::time::timeout_at(deadline, …)` wraps only the stateful semaphore acquire and `brain.converse`. No transaction or privacy lock is open during the Brain call (see "Privacy lock never spans the Brain call"); on Brain expiry the timeout text is recorded as the assistant turn and sent like an answer.
- Semaphore expiry in concierge and FAQ: the handler continues, the Brain pre-check sees the expired deadline, and the user turn plus the timeout text are stored and sent like any other answer.
- Modglue computes the deadline when the queued job starts and wraps only the Brain call; timeout gives `BRAIN_TIMEOUT_TEXT`, recorded in conversation memory.

### No silence (addressed paths)
German texts, short and not in brackets (the Brain treats bracketed assistant text as memory markers):
- no answer: "Dazu habe ich keine belastbare Antwort gefunden. Versuch es gern mit einer genaueren Frage."
- unavailable: "Ich komme gerade nicht an die Antwort. Frag bitte gleich noch einmal."
- timeout: "Das hat zu lange gedauert, deshalb habe ich abgebrochen. Frag bitte gleich noch einmal."
- Constants live in `dl-brain` (`BRAIN_NO_ANSWER_TEXT`, `BRAIN_UNAVAILABLE_TEXT`, `BRAIN_TIMEOUT_TEXT`) so concierge, FAQ and modglue share one wording.
- Concierge DM and Pate paths, concierge public support, FAQ stateful and stateless, modglue mention, conversation and `!brain`: every outcome gets a visible reply; failures are recorded as the bot's turn where a history exists (concierge conversations, FAQ messages, modglue conversation memory).
- Ambient paths stay silent on failure: passive help, proactive guide answers, ticket shadow, and implicit modglue follow-ups (a message in an open conversation that neither mentions nor replies to the bot). Modglue tags each ask as `BrainAsk::{Addressed, Implicit, Proactive}`; an implicit follow-up with no answer, a timeout or a backend error sends nothing, records no turn and only clears the private 👀 (plus ❌ on timeout or backend error, as before). Mention, reply to a bot turn, `!brain`, slash and DM are `Addressed` and always get a visible reply.

### Privacy lock never spans the Brain call
- FAQ `answer_statefully`: read transaction (privacy lock, session check, history) commits before the Brain call. After the Brain call a new transaction takes the lock again (`faq_turn_writable`), re-checks privacy and session state, inserts the user and assistant rows together and sends. Opted out, erased or session missing in the meantime: the already computed answer is sent unstored, the Brain is not asked again. Session closed: nothing is sent.
- Concierge `answer_dm_question_inner`: `dialog_for_answer` reads the dialog under the lock and commits; the Brain call runs without a transaction; `store_answer_turn_tx` stores the user and assistant turns in one new transaction. Privacy changed in between: the answer is sent unstored via `send_unstored_answer` (same path as the stateless reply).
- Daily-limit admission is capped at `ADMISSION_BUDGET` (2 s) inside the answer deadline, so a held counter can never eat the Brain call's time.

### Cooldown and busy gates removed
- Concierge: `check_cooldown`, `COOLDOWN_TEXT`, `cooldowns` map, `user_cooldown_hit` and the cooldown branch in the DM path.
- dl-brain: `BrainCooldowns`, `DiscordReservation`, `BrainConfig::cooldown_secs`, `BrainOutcome::Cooldown`, the dead `handle_*` helpers; runtime field `brain_cooldown_seconds` plus its catalog row.
- Modglue: the 500 task cap and the pending-token map in `BrainConversations::begin` are gone (the queue serialises per user). A bare mention without text while the user's implicit conversation is still open is still not answered (existing behaviour, see own choices).
- Passive help: `try_acquire` becomes a waiting acquire bounded by the deadline.
- Kept: `user_action_lock` (waits, never rejects), global stateful semaphore of 4 (waits inside the deadline), Brain client admission of 4, privacy advisory lock (only around reads and writes, never across the Brain call).

### Daily limit (modglue `!brain`, mention, conversation and slash paths)
- Table `bot.brain_daily_usage(scope TEXT, subject_id BIGINT, day DATE, used BIGINT, PRIMARY KEY(scope, subject_id, day))`, migration `20261210100000_brain_daily_usage.sql`, registered in `core.privacy_field_registry` (`delete_row_on_user_delete`); `privacy.rs` erases and exports rows with `scope = 'discord_user'` only.
- `dl_central_db::brain_usage::take_daily_use(pool, UsageSubject, day, limit)`: one transaction takes the privacy lock, returns `Uncounted` for opted-out or deleted members (nothing stored in the DB), prunes days before today and upserts `used = used + 1 WHERE used < limit RETURNING used`. No row returned means exhausted. Day = Europe/Berlin date.
- `dl_community::brain_daily_limit::BrainDailyLimit` wraps counter and role source; used by modglue (`!brain`, mention, conversation, slash, proactive guide) and the concierge public support path.
- Scope `discord_user` now. A later per-streamer budget adds scope `streamer` and a second check; schema and API need no rewrite.
- Policy `BrainDailyLimits { default_limit, role_limits }`: the limit is the highest of the default and every matching role override. Config: `runtime.ai.brain_daily_user_limit` (default 500, was 50) and new `runtime.ai.brain_daily_role_limits: Vec<String>` with `"<role_id>:<limit>"` entries, validated.
- Roles come from the guild member cache, else one `get_member` within `discord_scope_fetch_timeout_ms` (`asker_scope::MemberRoles`, main guild for every path). Roles are only looked up when role limits are configured. Unknown roles use the default.
- `Uncounted` members are counted in a process-local per-day map (`UnstoredDailyUse` in `BrainDailyLimit`, reset when the Berlin day changes), so the limit holds for them without storing anything.
- Every over-limit message gets `BRAIN_DAILY_LIMIT_TEXT` (no notify-once, no suppression). Proactive guide answers stay silent when the limit is reached.
- DB error: answer anyway and log a warning (fail-open, never silent).
- `admit(user_id, deadline)` is bounded by `min(deadline, now + 2 s)`. Since no path holds the privacy lock across a Brain call, the only waits are other short read or write transactions. On expiry it answers (fail-open) and logs `brain_daily_limit_unavailable_answering_anyway`.

## Own choices (not decided by the user)
- Failure wording above.
- Ambient paths (passive help, proactive guide, ticket shadow) stay silent on failure; passive help pacing (90 s reply gap, 30 per hour, repeat dedupe) stays because it is ambient anti-spam, not a busy gate.
- Concierge DMs are not counted against the daily limit; the concierge public support path is (it is a public Brain path).
- A bare mention without text during an open implicit conversation stays unanswered, as before (product test `empty_mentions_do_not_interrupt_a_lane_wave_conversation`); it is not a question.
- Highest role limit wins; limit fails open on DB or role lookup errors and when admission does not finish before the answer deadline.
- FAQ history: last 12 rows of both roles (including the current question, which is then dropped from the dialog), matching the concierge `recent_dialog_tx(…, 12)`.
- `brain_api_timeout_ms` doubles as the per-answer bound; no second timeout setting.
- Admission budget of 2 s for the daily-limit check.
- Opted-out or deleted members: the in-process count resets on bot restart, and a member who opts out mid-day starts at 0 in that map (the DB row was erased).
- Privacy ordering changed: opt-out and erasure no longer wait for a running Brain answer. The answer computed for the old state is still delivered once, but stored nowhere; the Brain is not asked twice.
- Implicit modglue follow-ups stay silent on failure; at the daily limit they still get the visible limit text (unchanged from main, pinned by `mehrere_erwaehnungen_bleiben_eine_anfrage_und_folgefragen_erreichen_dasselbe_tageslimit`).

## Open points
- Decision needed (integrator or user): the user decision says the bound is 65 s from pickup, but the live config `/etc/deadlock-svc/master/bot.toml` (and repo `config/bot.toml`) sets `brain_api_timeout_ms = 120000`, so live it is 120 s. Either set the live value to 65000 or accept 120 s. `/opt/deadlock/bots/current/config/bot.toml` says 65000 but the unit does not read it. Not changed here.
- No config under `/etc/deadlock-svc/` or `/etc/deadlock-turniere/` contains `brain_cooldown_seconds` (removed; `AiOptions` has `deny_unknown_fields`, a leftover would break the start) or `brain_daily_user_limit`, so the 500 default applies after deploy and no deploy config step is needed.
- The Discord send (3 s timeout) still runs inside the FAQ and concierge write transactions, so a privacy action can wait up to 3 s for it. Exempt: it keeps store and send atomic and is bounded.
- `clippy -D warnings` fails workspace-wide on `clippy::double_must_use` from `#[async_trait]` (clippy 1.99 on the build host); pre-existing on main, the new traits here add instances of the same lint. Other clippy warnings in the touched crates are pre-existing (same call counts as origin/main).
- `dl-central-db` test `role_deadlock_is_named_only_inside_the_role_guard` fails on main for `20261209120000_clip_studio_rebuild.sql`; not touched here. The test lists every offender; `20261210100000_brain_daily_usage.sql` is not among them.
- No listener-level test through `spawn_brain_command_with_replies` (user A hangs, user B answered meanwhile); ordering and no-drop are covered at `UserQueue` level and by the modglue timeout test.

## Gate round 1 twin sweep
- Class "privacy lock or transaction alive across a Brain `.await`" (pattern: `lock_user_privacy` / `begin_privacy_action` / `pool.begin` followed by `converse`, `lookup_bound`, `answer_bound_decision` before commit): FAQ `answer_statefully` fixed; concierge `answer_dm_question_inner` fixed; concierge sites 3737, 4171, 6154, 6365, 6611 and the other FAQ lock sites wrap no Brain call (exempt); `brain_usage::take_daily_use` holds the lock only for its own upsert.
- Class "ambient ask answered visibly on failure" (pattern: `answer_discord_event` callers and their `proactive` flag): mention, reply, `!brain`, slash, DM addressed; implicit follow-up fixed; proactive guide already silent.
- Class "subject with no limit" (pattern: every `DailyUse::Uncounted` producer and consumer): `take_daily_use` for opted-out and deleted members, consumed only in `BrainDailyLimit::admit`, fixed with the in-process count.

## Proof
- `dl-community` lib tests with DB (`--features testing`): 684 passed (incl. `user_queue` order/no-drop/panic tests, `brain_daily_limit` tests incl. held counter answers at the deadline, concierge and FAQ no-silence tests).
- `dl-bot` tests with DB: 533 passed (incl. `a_brain_timeout_is_answered_and_the_next_question_still_runs`, repeated daily-limit replies, failure replies recorded as the bot's turn).
- `dl-central-db` `brain_usage` DB tests: limit per user and day, 20 parallel takes never pass the limit, opted-out member uncounted.
- `dl-core` tests: all green, incl. `katalogtexte_nennen_grenzen_nur_als_platzhalter` (catalog help text for role limits no longer carries digits).
