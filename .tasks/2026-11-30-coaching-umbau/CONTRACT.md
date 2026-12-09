# Contract: coaching rework (Bot <-> Website)

Fixed by the main orchestrator on 2026-11-30. Changes only via the main orchestrator. Spec: `SPEC.md`.

## 1. Launch switch

- Nothing of this package reaches `main` in Deadlock-Bots or Website before the launch go. Both areas work on
  `feat/coaching-umbau` and get gate ALLOW there; the merge happens in the launch sequence (AUFTRAG.md).
  The ABLAUF 3-hour merge rule is suspended for this order (decision 27: one package).
- The new bot is inert for legacy data on first start:
  - Deadline jobs (day 7, 14, 21, 30, 24 h assignment windows) only touch rows with `deadline_start_at IS NOT NULL`.
  - Onboarding welcome DMs fire only on a Coach role gain observed after launch (gateway event or reconciliation
    against `coaching.coach_onboarding`), never because a timestamp is empty. The 9 existing coaches are
    handled only by the launch step `welcome_existing_coaches`.
  - Legacy migration and collected DM run only through an explicit launch command (CLI subcommand or internal
    endpoint), never automatically at startup.
- Pre-launch live proofs on the guild must not contact anyone except the owner `662995601738170389`.
  Use a recipient allowlist override (config, default off) for those proofs.

## 2. Schema (one new additive migration, Bot area owns the file)

Migration lives in Deadlock-Bots `rust/crates/dl-central-db/migrations/`, timestamp name `20261130xxxxxx_coaching_rework.sql`.
No edit of applied migrations, no drops, no renames. Column names below are binding; types may be refined by the
Bot area only if the Website area is told in the same commit message and this file is updated.

`coaching.coaches` add:
- `main_heroes TEXT[] NOT NULL DEFAULT '{}'`, `wanted_heroes TEXT[] NOT NULL DEFAULT '{}'`: hero display names,
  same domain as `coaching.requests.hero` (`scripts/data/heroes.json` names, e.g. `Haze`).
- `rank_min TEXT`, `rank_max TEXT`: rank names, same domain as `coaching.requests.rank` (e.g. `Oracle`),
  ordered by the canonical rank list already used by the bot (`combine_rank` neighbourhood). NULL = not set.
- `coach_experience TEXT` (key, see 3), `time_keys TEXT[] NOT NULL DEFAULT '{}'` (keys, see 3).
- `vacation_from DATE`, `vacation_until DATE` (inclusive, Europe/Berlin). Only coach and owner may read them.
- Profile complete = main or wanted heroes non-empty AND rank_min and rank_max set AND coach_experience set AND time_keys non-empty.

`coaching.coach_onboarding` new: `coach_discord_id TEXT PRIMARY KEY`, `role_seen_at TIMESTAMPTZ NOT NULL`,
`welcome_sent_at TIMESTAMPTZ`, `welcome_channel TEXT` (`dm`|`mention`), `reminder_sent_at TIMESTAMPTZ`.

`coaching.requests` add:
- `experience_key TEXT`, `time_keys TEXT[]` (keys, see 3; legacy rows stay NULL and keep the free text columns).
- `card_channel_id TEXT`, `card_message_id TEXT`: the stored card location is the only source for edits/deletes.
- `thread_id TEXT`, `claimed_at TIMESTAMPTZ`, `first_claimed_at TIMESTAMPTZ` (day 30 counts from here, kept on handoff).
- `deadline_start_at TIMESTAMPTZ` (NULL = no deadline jobs), `reminder_14_sent_at`, `handoff_21_at`, `silent_closed_at TIMESTAMPTZ`.
- `legacy_migrated_at TIMESTAMPTZ`, `is_legacy BOOLEAN NOT NULL DEFAULT false` (excluded from the claim median).

`coaching.suggestion_log` new (source of all overview numbers):
- `id BIGSERIAL PK`, `bot_request_id` (same type as `coaching.request_opt_outs.bot_request_id`), `coach_discord_id TEXT NOT NULL`,
  `kind TEXT NOT NULL CHECK (kind IN ('suggestion','wish','assignment','handoff','owner_fallback'))`,
  `cycle INT NOT NULL DEFAULT 0` (incremented on each Freigabe, restarting deadlines),
  `sent_at TIMESTAMPTZ NOT NULL`, `channel TEXT NOT NULL CHECK (channel IN ('dm','mention'))`,
  `reason TEXT` (`hero`,`rank`,`hero_rank`,`empty_profile`,`wish`,`no_match`),
  `reaction TEXT CHECK (reaction IN ('claimed','no_time','released'))` (NULL = none),
  `reacted_at TIMESTAMPTZ`, `respond_by TIMESTAMPTZ` (24 h windows for assignment/handoff),
  `UNIQUE (bot_request_id, coach_discord_id, kind, cycle)`.
- Implemented in `20261130120000_coaching_rework.sql` (A1, 2026-11-30). Beyond the columns above: FK `suggestion_log.bot_request_id`
  -> `requests.bot_request_id` ON DELETE/UPDATE CASCADE (same as `request_opt_outs`), indexes on `requests.deadline_start_at` (partial),
  `suggestion_log (coach_discord_id, sent_at)` and open 24 h windows. CHECK only on `kind`, `channel`, `reaction`. Id columns are TEXT
  as contracted; joins to `coaches.discord_user_id` and `request_opt_outs.coach_discord_id` (BIGINT) need an explicit cast.
- `coaching.request_opt_outs` stays the store of "Keine Zeit" per request (both written on Keine Zeit).

`coaching.sessions` add: `takeaway_link_sent_at TIMESTAMPTZ`, `takeaway_reminder_sent_at TIMESTAMPTZ`,
`end_reason TEXT` (`completed`,`released`,`silent_close`,`no_show`). Released sessions end as aborted (spec 9).

`coaching.launch_steps` new: `step TEXT PRIMARY KEY`, `started_at`, `done_at TIMESTAMPTZ`, `detail JSONB`.
Per-item idempotency for legacy work: `requests.legacy_migrated_at` plus stored card/thread ids. The collected DM is
tracked per coach as `launch_steps` row `collected_dm:<coach_id>`, the welcome DM per coach in `coach_onboarding`.
Every Discord create (card, thread, DM) writes its marker row before or atomically with the call and posts cards with
Discord `nonce` plus `enforce_nonce` (OFFENE-URSACHEN row of 2026-11-15), so a restart or timeout never duplicates.

Takeaways = rows in `coaching.session_notes` with `visibility = 'shared_with_user'` for the session. "Has takeaways" = at
least one such row. Readable only by that player, that session's coach and the owner.

## 3. Value domains (keys stored, German labels shown)

Player experience `experience_key`: `neu` "Neu (unter 50 Spiele)", `fortgeschritten` "Fortgeschritten (50 bis 300 Spiele)",
`erfahren` "Erfahren (300 bis 1000 Spiele)", `veteran` "Veteran (über 1000 Spiele)".

Coach experience `coach_experience`: `einsteiger` "Neu als Coach", `einige` "Einige Coachings gegeben", `erfahren` "Erfahrener Coach".

Times `time_keys` (both): `werktags_nachmittag` "Werktags nachmittags", `werktags_abend` "Werktags abends",
`wochenende_tagsueber` "Wochenende tagsüber", `wochenende_abend` "Wochenende abends", `flexibel` "Flexibel".

The Website owns the label table for the UI; the bot carries the same table for DMs. Unknown keys render as the key.

## 4. Request creation payload

The Website keeps inserting `coaching.requests` itself and also writes `experience_key`, `time_keys`, `preferred_coach_id`
(wish coach, optional). The existing free text columns are still filled (labels joined) so the old bot keeps working on rollback.
`notifications_due` item `request_created` gains `experience_key`, `time_keys`, `steam_linked BOOLEAN`.

## 5. Pre-check (single source: Website backend)

- Website backend computes it live from deadlock-api for the player's `core.steam_links` account. Nothing about matches is stored
  (no table, no cache row, no log of match ids). No AI.
- Endpoints: coach session `GET /api/coaching/platform/requests/{request_id}/precheck` (Coach role only) and the same data for the bot
  via bot token `GET /api/coaching/platform/internal/requests/{request_id}/precheck`. Response:
  `{ "available": bool, "summary": { "matches": n, "win_rate": f, "avg_kda": "..", "top_heroes": [..] }, "matches": [ {"hero","result","kda","duration_s","played_at"} ] }`;
  `available=false` when Steam is not linked. The bot puts only the summary numbers into the suggestion DM.

## 6. Routes (all under https://deutsche-deadlock-community.de/coaching/)

| Path | Group | Used by bot for |
|---|---|---|
| `/coaching/` | Coaching | |
| `/coaching/coaches`, `/coaching/coaches/:id` | Coaching | |
| `/coaching/anfrage` | Coaching | |
| `/coaching/so-laeufts` | Coaching | panel, docs |
| `/coaching/mein-coaching` | Mein Bereich | player dashboard link (DM and thread at completion) |
| `/coaching/coach` | Coach-Bereich Übersicht | welcome DM |
| `/coaching/coach/coachings`, `/coaching/coach/coachings/:sessionId` | Coach-Bereich | takeaway link after completion and reminder |
| `/coaching/coach/anfragen` (anchor `#anfrage-<bot_request_id>`) | Coach-Bereich | card link button, collected DM |
| `/coaching/coach/termine` | Coach-Bereich | |
| `/coaching/coach/profil` | Coach-Bereich | welcome DM, onboarding reminder |
| `/coaching/coach/hilfe` | Coach-Bereich | welcome DM, Coach-FAQ channel |
| `/coaching/leitung` | Leitung (owner) | |

Old paths (`dashboard`, `overview`, `me`, `coachees/:id`) redirect to the new ones so links in old DMs keep working.
Scrim paths unchanged. Never the admin host.

## 7. Website reads written by the bot

Card link in Discord: `https://discord.com/channels/1289721245281292288/<card_channel_id>/<card_message_id>`.
Thread link: `https://discord.com/channels/1289721245281292288/<thread_id>`.
"Keine Zeit" names: `coaching.request_opt_outs` joined to coaches. Overview numbers: `coaching.suggestion_log`,
`coaching.requests` (`claimed_at`, `is_legacy`), `coaching.sessions`, `coaching.session_notes`.

## DM and opt-out

Decided product rule, owner, 2026-12-02, verbatim: "Ja das ist egal das ist Staff die haben da kein opt out recht in dem Moment."
Coach-duty DMs (`DmIntent::CoachingDuty`) are staff duty. The DM opt-out does not apply to them and no notice is sent.
The opt-out confirmation text stays as on origin/main. `dm_gate.rs:10` stays unchanged on purpose; CoachingDuty is ungated
by design. Documented for coaches on the Coach-Hilfe page (Website main 658f9ea, `dl-coaching/src/content/coachHilfe.ts:35`,
https://deutsche-deadlock-community.de/coaching/coach/hilfe).
