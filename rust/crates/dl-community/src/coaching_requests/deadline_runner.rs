use super::claim::thread_panel_components;
use super::coach_followups::new_flow_sql;
use super::effect_attempts::{
    cycle_subject, effect_open_sql, effects_waiting_sql, Attempt, CLOSE_EFFECTS, CYCLE_SUBJECT_SQL,
    EFFECT_ASSIGNMENT_CHAIN, EFFECT_CLAIMED_THREAD, EFFECT_HANDOFF_CHAIN, EFFECT_REMINDER_14,
};
use super::flow::{dm_buttons, text_body};
use super::*;
use crate::coaching_rework::assignment::{next_assignee, Candidate, Next};
use crate::coaching_rework::deadlines::{self, Action, DeadlineSnapshot, OpenWindow, RequestPhase};
use crate::coaching_rework::matching::on_vacation;
use crate::coaching_rework::suggestion_log::{self, LogKind};
use crate::coaching_rework::{cycle, texts};
use chrono::{DateTime, Utc};

const RECONCILE_LIMIT: i64 = 50;

fn db_err(err: impl std::fmt::Display) -> String {
    err.to_string()
}

fn chain_attempt(end: ChainEnd) -> Result<Attempt, String> {
    match end {
        ChainEnd::Failed => Err("kein Angebot der Kette zugestellt".to_string()),
        ChainEnd::Delivered | ChainEnd::Exhausted => Ok(Attempt::Done),
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Chain {
    Assignment,
    Handoff,
}

impl Chain {
    fn coach_kind(self) -> LogKind {
        match self {
            Chain::Assignment => LogKind::Assignment,
            Chain::Handoff => LogKind::Handoff,
        }
    }

    fn owner_kind(self) -> LogKind {
        match self {
            Chain::Assignment => LogKind::OwnerFallback,
            Chain::Handoff => LogKind::Handoff,
        }
    }

    fn kinds(self) -> &'static [&'static str] {
        match self {
            Chain::Assignment => &["assignment", "owner_fallback"],
            Chain::Handoff => &["handoff"],
        }
    }

    fn guard_sql(self) -> &'static str {
        match self {
            Chain::Assignment => "status = 'analyzed'",
            Chain::Handoff => {
                "status = 'matched' AND handoff_21_at IS NOT NULL AND (claimed_at IS NULL OR claimed_at < handoff_21_at)"
            }
        }
    }

    fn for_phase(phase: RequestPhase) -> Option<Self> {
        match phase {
            RequestPhase::Open => Some(Chain::Assignment),
            RequestPhase::Claimed => Some(Chain::Handoff),
            RequestPhase::Other => None,
        }
    }
}

enum Offer {
    Delivered,
    Stale,
    Failed,
}

enum ChainEnd {
    Delivered,
    Exhausted,
    Failed,
}

struct ChainTail {
    coach_discord_id: Option<u64>,
    reaction: Option<String>,
    respond_by: Option<DateTime<Utc>>,
    reacted_at: Option<DateTime<Utc>>,
}

impl ChainTail {
    fn window(&self) -> Option<OpenWindow> {
        let coach_discord_id = self.coach_discord_id?;
        let respond_by = match self.reaction.as_deref() {
            None => self.respond_by?,
            Some("no_time") => self.reacted_at.or(self.respond_by)?,
            Some(_) => return None,
        };
        Some(OpenWindow {
            coach_discord_id,
            respond_by,
        })
    }
}

pub(super) fn handoff_buttons(request_id: i32) -> Value {
    json!([{ "type": 1, "components": [
        { "type": 2, "style": 3, "label": texts::BUTTON_CLAIM,
          "custom_id": format!("coach_handoff_claim_{request_id}") },
        { "type": 2, "style": 2, "label": texts::BUTTON_NO_TIME, "emoji": { "name": "⏸️" },
          "custom_id": format!("coach_handoff_notime_{request_id}") },
    ]}])
}

impl CoachingRequests {
    pub async fn run_coaching_tick(&self) {
        self.run_deadline_tick().await;
        self.run_followups().await;
        self.expire_roles().await;
        self.process_discord_erasure_queue().await;
    }

    pub async fn run_deadline_tick(&self) {
        self.redraw_legacy_running_cards().await;
        self.retry_failed_closes().await;
        self.reconcile_claimed_threads().await;
        self.reconcile_cards().await;
        self.reconcile_suggestions().await;
        self.reconcile_active_roles().await;
        self.reconcile_completion_rewards().await;
        let snapshots = match self.load_deadline_snapshots().await {
            Ok(snapshots) => snapshots,
            Err(err) => {
                tracing::warn!(%err, "Coaching-Fristen konnten nicht geladen werden");
                return;
            }
        };
        let now = self.now();
        for (request_id, snapshot) in snapshots {
            for action in deadlines::plan(&snapshot, now) {
                if let Err(err) = self.execute_action(request_id, &snapshot, action).await {
                    tracing::warn!(%err, request_id, ?action, "Coaching-Frist fehlgeschlagen");
                }
            }
        }
    }

    async fn load_deadline_snapshots(&self) -> Result<Vec<(i32, DeadlineSnapshot)>, String> {
        let rows = sqlx::query(&format!(
            r#"
            SELECT r.bot_request_id, r.status, r.deadline_start_at, r.claimed_at,
                   r.first_claimed_at, r.reminder_14_sent_at, r.handoff_21_at,
                   r.silent_closed_at, r.cycle,
                   (SELECT s.voice_started_at
                      FROM coaching.sessions s
                     WHERE s.bot_request_id = r.bot_request_id AND s.status = 'active'
                     ORDER BY s.created_at DESC
                     LIMIT 1) AS voice_started_at
              FROM coaching.requests r
             WHERE {}
               AND r.bot_request_id IS NOT NULL
               AND r.silent_closed_at IS NULL
               AND r.status IN ('analyzed', 'matched')
             ORDER BY r.bot_request_id
            "#,
            new_flow_sql("r.deadline_start_at")
        ))
        .fetch_all(&self.pool)
        .await
        .map_err(db_err)?;
        let mut snapshots = Vec::with_capacity(rows.len());
        for row in rows {
            let request_id: i32 = row.try_get("bot_request_id").map_err(db_err)?;
            let status: Option<String> = row.try_get("status").map_err(db_err)?;
            let phase = RequestPhase::from_status(status.as_deref());
            let cycle: i32 = row.try_get("cycle").map_err(db_err)?;
            let tail = match Chain::for_phase(phase) {
                Some(chain) => self.chain_tail(request_id, cycle, chain).await?,
                None => None,
            };
            snapshots.push((
                request_id,
                DeadlineSnapshot {
                    phase,
                    deadline_start_at: row.try_get("deadline_start_at").map_err(db_err)?,
                    claimed_at: row.try_get("claimed_at").map_err(db_err)?,
                    first_claimed_at: row.try_get("first_claimed_at").map_err(db_err)?,
                    reminder_14_sent_at: row.try_get("reminder_14_sent_at").map_err(db_err)?,
                    handoff_21_at: row.try_get("handoff_21_at").map_err(db_err)?,
                    silent_closed_at: row.try_get("silent_closed_at").map_err(db_err)?,
                    voice_started_at: row.try_get("voice_started_at").map_err(db_err)?,
                    cycle,
                    assignment_started: phase == RequestPhase::Open && tail.is_some(),
                    open_window: tail.as_ref().and_then(ChainTail::window),
                },
            ));
        }
        Ok(snapshots)
    }

    async fn chain_tail(
        &self,
        request_id: i32,
        cycle: i32,
        chain: Chain,
    ) -> Result<Option<ChainTail>, String> {
        let kinds: Vec<String> = chain.kinds().iter().map(|kind| kind.to_string()).collect();
        let row = sqlx::query(
            r#"
            SELECT coach_discord_id, reaction, respond_by, reacted_at
              FROM coaching.suggestion_log
             WHERE bot_request_id = $1 AND cycle = $2 AND kind = ANY($3)
             ORDER BY sent_at DESC, id DESC
             LIMIT 1
            "#,
        )
        .bind(request_id)
        .bind(cycle)
        .bind(&kinds)
        .fetch_optional(&self.pool)
        .await
        .map_err(db_err)?;
        let Some(row) = row else {
            return Ok(None);
        };
        let coach: String = row.try_get("coach_discord_id").map_err(db_err)?;
        Ok(Some(ChainTail {
            coach_discord_id: coach.trim().parse::<u64>().ok(),
            reaction: row.try_get("reaction").map_err(db_err)?,
            respond_by: row.try_get("respond_by").map_err(db_err)?,
            reacted_at: row.try_get("reacted_at").map_err(db_err)?,
        }))
    }

    async fn execute_action(
        &self,
        request_id: i32,
        snapshot: &DeadlineSnapshot,
        action: Action,
    ) -> Result<(), String> {
        match action {
            Action::StartAssignment => self.start_assignment(request_id, snapshot.cycle).await,
            Action::AdvanceChain { .. } => match Chain::for_phase(snapshot.phase) {
                Some(chain) => self
                    .run_chain(request_id, snapshot.cycle, chain)
                    .await
                    .map(|_| ()),
                None => Ok(()),
            },
            Action::Reminder14 => self.send_reminder_14(request_id, snapshot.cycle).await,
            Action::StartHandoff21 => {
                self.attempt_effect(
                    EFFECT_HANDOFF_CHAIN,
                    &cycle_subject(request_id, snapshot.cycle),
                    self.start_handoff(request_id, snapshot.cycle),
                )
                .await
            }
            Action::SilentClose30 => self.close_after_30_days(request_id).await,
        }
    }

    async fn start_assignment(&self, request_id: i32, cycle: i32) -> Result<(), String> {
        let run =
            async { chain_attempt(self.run_chain(request_id, cycle, Chain::Assignment).await?) };
        self.attempt_effect(
            EFFECT_ASSIGNMENT_CHAIN,
            &cycle_subject(request_id, cycle),
            run,
        )
        .await
    }

    async fn run_chain(
        &self,
        request_id: i32,
        cycle: i32,
        chain: Chain,
    ) -> Result<ChainEnd, String> {
        let current_coach = match chain {
            Chain::Assignment => None,
            Chain::Handoff => self
                .active_session(request_id)
                .await?
                .and_then(|session| session.coach_id),
        };
        let mut skipped: Vec<u64> = Vec::new();
        let mut failed = false;
        loop {
            let next = self
                .pick_next(request_id, cycle, chain, current_coach, &skipped)
                .await?;
            let (coach_id, kind) = match next {
                Next::Coach(coach_id) => (coach_id, chain.coach_kind()),
                Next::Owner => (OWNER_EXCLUDE_ID, chain.owner_kind()),
                Next::Done if failed => return Ok(ChainEnd::Failed),
                Next::Done => return Ok(ChainEnd::Exhausted),
            };
            match self.offer(request_id, cycle, chain, coach_id, kind).await? {
                Offer::Delivered | Offer::Stale => return Ok(ChainEnd::Delivered),
                Offer::Failed => {
                    failed = true;
                    skipped.push(coach_id);
                }
            }
        }
    }

    async fn pick_next(
        &self,
        request_id: i32,
        cycle: i32,
        chain: Chain,
        current_coach: Option<u64>,
        skipped: &[u64],
    ) -> Result<Next, String> {
        let profiles = suggestion_log::load_coach_profiles(&self.pool)
            .await
            .map_err(db_err)?;
        let running = suggestion_log::running_coachings(&self.pool)
            .await
            .map_err(db_err)?;
        let no_time = suggestion_log::no_time_coaches(&self.pool, request_id)
            .await
            .map_err(db_err)?;
        let tried =
            suggestion_log::tried_coaches(&self.pool, request_id, cycle, chain.coach_kind())
                .await
                .map_err(db_err)?;
        let owner_tried = skipped.contains(&OWNER_EXCLUDE_ID)
            || current_coach == Some(OWNER_EXCLUDE_ID)
            || match chain {
                Chain::Assignment => suggestion_log::owner_tried(&self.pool, request_id, cycle)
                    .await
                    .map_err(db_err)?,
                Chain::Handoff => tried.contains(&OWNER_EXCLUDE_ID),
            };
        let today = self.now().with_timezone(&Berlin).date_naive();
        let candidates: Vec<Candidate> = profiles
            .iter()
            .map(|profile| Candidate {
                discord_id: profile.discord_id,
                running_coachings: running.get(&profile.discord_id).copied().unwrap_or(0),
                on_vacation: on_vacation(profile, today),
                no_time_for_request: no_time.contains(&profile.discord_id),
                already_tried_this_cycle: tried.contains(&profile.discord_id)
                    || skipped.contains(&profile.discord_id)
                    || current_coach == Some(profile.discord_id),
            })
            .collect();
        Ok(next_assignee(
            &candidates,
            OWNER_EXCLUDE_ID,
            owner_tried,
            &mut rand::thread_rng(),
        ))
    }

    async fn insert_chain_entry(
        &self,
        request_id: i32,
        cycle: i32,
        chain: Chain,
        coach_id: u64,
        kind: LogKind,
        respond_by: DateTime<Utc>,
    ) -> Result<bool, String> {
        let inserted = sqlx::query(&format!(
            r#"
            INSERT INTO coaching.suggestion_log(
                bot_request_id, coach_discord_id, kind, cycle, sent_at, channel, reason, respond_by
            )
            SELECT $1, $2, $3, $4, $5, 'dm', NULL, $6
             WHERE EXISTS (
                SELECT 1 FROM coaching.requests
                 WHERE bot_request_id = $1 AND cycle = $4 AND {}
             )
            ON CONFLICT (bot_request_id, coach_discord_id, kind, cycle) DO NOTHING
            RETURNING id
            "#,
            chain.guard_sql()
        ))
        .bind(request_id)
        .bind(coach_id.to_string())
        .bind(kind.as_str())
        .bind(cycle)
        .bind(self.now())
        .bind(respond_by)
        .fetch_optional(&self.pool)
        .await
        .map_err(db_err)?;
        Ok(inserted.is_some())
    }

    async fn chain_dm(
        &self,
        request_id: i32,
        chain: Chain,
        kind: LogKind,
        respond_by: DateTime<Utc>,
    ) -> Result<Map<String, Value>, String> {
        let facts = self.suggestion_facts(request_id).await?;
        let details = texts::RequestDetails {
            bot_request_id: request_id,
            player: &facts.player,
            hero: facts.hero.as_deref(),
            rank: &facts.rank,
            experience_key: facts.experience_key.as_deref(),
            time_keys: &facts.time_keys,
        };
        let content = match kind {
            LogKind::OwnerFallback => texts::owner_fallback_dm(&details),
            LogKind::Handoff => texts::handoff_dm(&details, respond_by.timestamp()),
            _ => texts::assignment_dm(&details, respond_by.timestamp()),
        };
        let buttons = match chain {
            Chain::Assignment => dm_buttons(i64::from(request_id)),
            Chain::Handoff => handoff_buttons(request_id),
        };
        Ok(text_body(content, Some(buttons)))
    }

    async fn offer(
        &self,
        request_id: i32,
        cycle: i32,
        chain: Chain,
        coach_id: u64,
        kind: LogKind,
    ) -> Result<Offer, String> {
        if !self.request_delivery_allowed(i64::from(request_id)).await? {
            return Ok(Offer::Stale);
        }
        let respond_by = deadlines::respond_by(self.now());
        if !self
            .insert_chain_entry(request_id, cycle, chain, coach_id, kind, respond_by)
            .await?
        {
            return Ok(Offer::Stale);
        }
        let body = match self.chain_dm(request_id, chain, kind, respond_by).await {
            Ok(body) => body,
            Err(err) => {
                suggestion_log::delete_entry(&self.pool, request_id, coach_id, kind, cycle)
                    .await
                    .map_err(db_err)?;
                return Err(err);
            }
        };
        match self.send_coach_duty_dm(coach_id, body).await {
            Ok(DmOutcome::Sent) => Ok(Offer::Delivered),
            Ok(DmOutcome::Uncertain) => {
                tracing::warn!(
                    request_id,
                    coach_id,
                    "Coaching-Zuweisung: Zustellung unklar, Frist läuft ohne Neuversuch"
                );
                Ok(Offer::Delivered)
            }
            Ok(DmOutcome::Closed) => {
                suggestion_log::mark_mention(&self.pool, request_id, coach_id, kind, cycle)
                    .await
                    .map_err(db_err)?;
                Ok(Offer::Delivered)
            }
            Ok(DmOutcome::OptedOut | DmOutcome::Suppressed) => {
                suggestion_log::delete_entry(&self.pool, request_id, coach_id, kind, cycle)
                    .await
                    .map_err(db_err)?;
                Ok(Offer::Failed)
            }
            Err(err) => {
                tracing::warn!(%err, request_id, coach_id, "Coaching-Zuweisung nicht zugestellt");
                suggestion_log::delete_entry(&self.pool, request_id, coach_id, kind, cycle)
                    .await
                    .map_err(db_err)?;
                Ok(Offer::Failed)
            }
        }
    }

    async fn send_reminder_14(&self, request_id: i32, cycle: i32) -> Result<(), String> {
        self.attempt_effect(
            EFFECT_REMINDER_14,
            &cycle_subject(request_id, cycle),
            self.send_reminder_14_once(request_id, cycle),
        )
        .await
    }

    async fn send_reminder_14_once(&self, request_id: i32, cycle: i32) -> Result<Attempt, String> {
        let now = self.now();
        let marked = sqlx::query_scalar::<_, i64>(
            r#"
            UPDATE coaching.requests
               SET reminder_14_sent_at = $1
             WHERE bot_request_id = $2
               AND cycle = $3
               AND status = 'matched'
               AND reminder_14_sent_at IS NULL
            RETURNING discord_user_id
            "#,
        )
        .bind(now)
        .bind(request_id)
        .bind(cycle)
        .fetch_optional(&self.pool)
        .await
        .map_err(db_err)?;
        let Some(player_raw) = marked else {
            return Ok(Attempt::Done);
        };
        match self.post_reminder_14(request_id, player_raw).await {
            Ok(ChannelTextOutcome::Sent) => Ok(Attempt::Done),
            Ok(ChannelTextOutcome::Uncertain) => {
                tracing::warn!(
                    request_id,
                    "Coaching-Erinnerung Tag 14: Zustellung unklar, wird nicht wiederholt"
                );
                Ok(Attempt::Done)
            }
            Err(err) => {
                sqlx::query(
                    r#"
                    UPDATE coaching.requests
                       SET reminder_14_sent_at = NULL
                     WHERE bot_request_id = $1 AND reminder_14_sent_at = $2
                    "#,
                )
                .bind(request_id)
                .bind(now)
                .execute(&self.pool)
                .await
                .map_err(db_err)?;
                Err(err)
            }
        }
    }

    async fn post_reminder_14(
        &self,
        request_id: i32,
        player_raw: i64,
    ) -> Result<ChannelTextOutcome, String> {
        let player_id = pg_i64_to_u64(player_raw, "discord_user_id").map_err(db_err)?;
        let session = self
            .active_session(request_id)
            .await?
            .ok_or_else(|| format!("Keine aktive Session für Anfrage {request_id}"))?;
        let coach_id = session
            .coach_id
            .ok_or_else(|| format!("Kein Coach für Anfrage {request_id}"))?;
        let thread_id = self
            .ensure_thread_for_claimed(request_id)
            .await?
            .ok_or_else(|| format!("Kein Thread für Anfrage {request_id}"))?;
        let body = thread_card::notice_card(
            COACHING_ACCENT_ACTIVE,
            texts::reminder_14(&format!("<@{coach_id}>"), &format!("<@{player_id}>")),
            Some(thread_panel_components(
                &session.id,
                i64::from(request_id),
                player_id,
            )),
        );
        self.post_thread_card(thread_id, body, vec![coach_id, player_id])
            .await
    }

    async fn start_handoff(&self, request_id: i32, cycle: i32) -> Result<Attempt, String> {
        let _guard = self.handoff_lock.lock().await;
        let now = self.now();
        let marked = sqlx::query(
            r#"
            UPDATE coaching.requests
               SET handoff_21_at = $1
             WHERE bot_request_id = $2
               AND cycle = $3
               AND status = 'matched'
               AND handoff_21_at IS NULL
            "#,
        )
        .bind(now)
        .bind(request_id)
        .bind(cycle)
        .execute(&self.pool)
        .await
        .map_err(db_err)?
        .rows_affected();
        if marked == 0 {
            return Ok(Attempt::Done);
        }
        let result = self.run_chain(request_id, cycle, Chain::Handoff).await;
        let rolled_back = self
            .roll_back_offerless_handoff(request_id, cycle, now)
            .await;
        let end = result?;
        rolled_back?;
        chain_attempt(end)
    }

    async fn roll_back_offerless_handoff(
        &self,
        request_id: i32,
        cycle: i32,
        marked_at: DateTime<Utc>,
    ) -> Result<(), String> {
        sqlx::query(
            r#"
            UPDATE coaching.requests r
               SET handoff_21_at = NULL
             WHERE r.bot_request_id = $1
               AND r.cycle = $2
               AND r.handoff_21_at = $3
               AND NOT EXISTS (
                   SELECT 1 FROM coaching.suggestion_log l
                    WHERE l.bot_request_id = r.bot_request_id
                      AND l.kind = 'handoff'
                      AND l.cycle = r.cycle
               )
            "#,
        )
        .bind(request_id)
        .bind(cycle)
        .bind(marked_at)
        .execute(&self.pool)
        .await
        .map_err(db_err)?;
        Ok(())
    }

    async fn close_after_30_days(&self, request_id: i32) -> Result<(), String> {
        self.silent_close(request_id).await.map(|_| ())
    }

    async fn reconcile_claimed_threads(&self) {
        let pending = sqlx::query_as::<_, (i32, i32)>(&format!(
            r#"
            SELECT DISTINCT r.bot_request_id, r.cycle
              FROM coaching.requests r
              JOIN coaching.sessions s ON s.bot_request_id = r.bot_request_id
              LEFT JOIN coaching.coaches c ON c.id = s.coach_id
             WHERE r.status = 'matched'
               AND {}
               AND s.status = 'active'
               AND {} IS NOT NULL
               AND (
                    r.thread_id IS NULL
                    OR s.discord_thread_id IS NULL
                    OR s.discord_thread_id::text <> r.thread_id
               )
               AND {}
             ORDER BY r.bot_request_id
             LIMIT $2
            "#,
            new_flow_sql("r.deadline_start_at"),
            suggestion_log::COACH_DISCORD_ID_SQL,
            effect_open_sql(EFFECT_CLAIMED_THREAD, CYCLE_SUBJECT_SQL, "$1")
        ))
        .bind(self.now())
        .bind(RECONCILE_LIMIT)
        .fetch_all(&self.pool)
        .await;
        let pending = match pending {
            Ok(pending) => pending,
            Err(err) => {
                tracing::warn!(%err, "Coaching-Threads ohne Panel nicht lesbar");
                return;
            }
        };
        for (request_id, cycle) in pending {
            let created = self
                .attempt_effect(
                    EFFECT_CLAIMED_THREAD,
                    &cycle_subject(request_id, cycle),
                    async {
                        self.ensure_thread_for_claimed(request_id)
                            .await
                            .map(|_| Attempt::Done)
                    },
                )
                .await;
            if let Err(err) = created {
                tracing::warn!(%err, request_id, "Coaching-Thread weiter nicht angelegt");
            }
        }
    }

    async fn retry_failed_closes(&self) {
        let pending = sqlx::query_as::<_, (i32, i64, bool)>(&format!(
            r#"
            SELECT bot_request_id, discord_user_id, silent_closed_at IS NOT NULL
              FROM coaching.requests
             WHERE close_cleanup_done_at IS NULL
               AND bot_request_id IS NOT NULL
               AND (
                    {}
                    OR ({} AND status IN ('completed', 'cancelled'))
               )
               AND NOT {}
             ORDER BY bot_request_id
             LIMIT $2
            "#,
            new_flow_sql("silent_closed_at"),
            new_flow_sql("deadline_start_at"),
            effects_waiting_sql(&CLOSE_EFFECTS, "bot_request_id::text", "$1")
        ))
        .bind(self.now())
        .bind(RECONCILE_LIMIT)
        .fetch_all(&self.pool)
        .await;
        let pending = match pending {
            Ok(pending) => pending,
            Err(err) => {
                tracing::warn!(%err, "Offene Aufräumarbeiten nach stillem Schließen nicht lesbar");
                return;
            }
        };
        for (request_id, user_id, silent) in pending {
            let result = if silent {
                self.close_after_30_days(request_id).await
            } else {
                self.clean_up_closed(request_id, user_id).await
            };
            if let Err(err) = result {
                tracing::warn!(%err, request_id, "Aufräumen nach Abschluss weiter fehlerhaft");
            }
        }
    }

    async fn open_handoff_row(&self, request_id: i32, coach_id: u64) -> Result<bool, String> {
        sqlx::query_scalar::<_, bool>(
            r#"
            SELECT EXISTS (
                SELECT 1
                  FROM coaching.suggestion_log l
                  JOIN coaching.requests r ON r.bot_request_id = l.bot_request_id
                 WHERE l.bot_request_id = $1
                   AND l.coach_discord_id = $2
                   AND l.kind = 'handoff'
                   AND l.cycle = r.cycle
                   AND l.reaction IS NULL
                   AND r.status = 'matched'
                   AND r.handoff_21_at IS NOT NULL
                   AND (r.claimed_at IS NULL OR r.claimed_at < r.handoff_21_at)
            )
            "#,
        )
        .bind(request_id)
        .bind(coach_id.to_string())
        .fetch_one(&self.pool)
        .await
        .map_err(db_err)
    }

    pub(super) async fn claim_handoff(&self, request_id: i64, coach_id: u64) -> BridgeReply {
        let Ok(request_id) = i64_to_i32(request_id, "request_id") else {
            return BridgeReply::ephemeral_text(texts::already_claimed());
        };
        let _guard = self.handoff_lock.lock().await;
        let taken = match self.open_handoff_row(request_id, coach_id).await {
            Ok(true) => {
                self.transfer_to_coach_checked(request_id, coach_id, LogKind::Handoff)
                    .await
            }
            Ok(false) => Ok(None),
            Err(err) => {
                tracing::warn!(%err, request_id, "Weitergabe konnte nicht geladen werden");
                return BridgeReply::ephemeral_text(
                    "❌ Die Weitergabe konnte gerade nicht geladen werden. Bitte versuch es gleich nochmal.",
                );
            }
        };
        match taken {
            Ok(Some(thread)) => BridgeReply::ephemeral_text(texts::claim_success(thread)),
            Ok(None) => self.lost_claim_reply(request_id, coach_id).await,
            Err(DbWriteError::Refused(err)) => {
                tracing::warn!(%err, request_id, "Weitergabe konnte nicht übernommen werden");
                BridgeReply::ephemeral_text(
                    "❌ Das konnte gerade nicht gespeichert werden. Bitte versuch es in einem Moment erneut.",
                )
            }
            Err(DbWriteError::Unknown(err)) => {
                tracing::warn!(%err, request_id, "Weitergabe-Übernahme blieb ohne Bestätigung");
                self.mirror_request_from_db(i64::from(request_id)).await;
                if self.ensure_thread_for_claimed(request_id).await.is_ok() {
                    BridgeReply::ephemeral_text(
                        "⚠️ Ich konnte nicht sicher prüfen, ob die Übernahme gespeichert wurde. Schau bitte kurz im Coaching-Channel nach, bevor du es nochmal versuchst.",
                    )
                } else {
                    BridgeReply::ephemeral_text(
                        "⚠️ Ich konnte nicht sicher prüfen, ob die Übernahme gespeichert wurde, und der Coaching-Channel konnte gerade nicht aktualisiert werden. Versuch es gleich nochmal.",
                    )
                }
            }
        }
    }

    pub(super) async fn decline_handoff(&self, request_id: i64, coach_id: u64) -> BridgeReply {
        let Ok(request_id) = i64_to_i32(request_id, "request_id") else {
            return BridgeReply::ephemeral_text(texts::already_claimed());
        };
        let _guard = self.handoff_lock.lock().await;
        match self.record_handoff_decline(request_id, coach_id).await {
            Ok(true) => BridgeReply::ephemeral_text(texts::handoff_declined()),
            Ok(false) => BridgeReply::ephemeral_text(texts::already_claimed()),
            Err(DbWriteError::Unknown(err)) => {
                tracing::warn!(%err, request_id, "Keine Zeit bei Weitergabe blieb ohne Bestätigung");
                BridgeReply::ephemeral_text(
                    "⚠️ Ich konnte nicht sicher prüfen, ob deine Absage gespeichert wurde. Klick in einem Moment nochmal auf den Button, dann siehst du den aktuellen Stand.",
                )
            }
            Err(DbWriteError::Refused(err)) => {
                tracing::warn!(%err, request_id, "Keine Zeit bei Weitergabe fehlgeschlagen");
                BridgeReply::ephemeral_text(
                    "❌ Das konnte gerade nicht gespeichert werden. Bitte versuch es in einem Moment erneut.",
                )
            }
        }
    }

    async fn record_handoff_decline(
        &self,
        request_id: i32,
        coach_id: u64,
    ) -> Result<bool, DbWriteError> {
        if !self
            .open_handoff_row(request_id, coach_id)
            .await
            .map_err(DbWriteError::Refused)?
        {
            return self
                .handoff_already_declined(request_id, coach_id)
                .await
                .map_err(DbWriteError::Refused);
        }
        let now = self.now();
        let cycle = cycle::current_cycle(&self.pool, request_id)
            .await
            .map_err(|err| DbWriteError::Refused(db_err(err)))?;
        sqlx::query(
            r#"
            INSERT INTO coaching.request_opt_outs(bot_request_id, coach_discord_id, created_at)
            VALUES ($1, $2, $3)
            ON CONFLICT DO NOTHING
            "#,
        )
        .bind(request_id)
        .bind(u64_to_i64(coach_id, "coach_id").map_err(|err| DbWriteError::Refused(db_err(err)))?)
        .bind(now)
        .execute(&self.pool)
        .await
        .map_err(|err| DbWriteError::Refused(db_err(err)))?;
        let Err(err) = cycle::set_no_time(&self.pool, request_id, coach_id, cycle, true, now).await
        else {
            return Ok(true);
        };
        match self.handoff_already_declined(request_id, coach_id).await {
            Ok(true) => Ok(true),
            Ok(false) => Err(DbWriteError::Refused(db_err(err))),
            Err(verify_err) => {
                tracing::warn!(%verify_err, request_id, "Absage der Weitergabe nicht prüfbar");
                Err(DbWriteError::Unknown(db_err(err)))
            }
        }
    }

    async fn handoff_already_declined(
        &self,
        request_id: i32,
        coach_id: u64,
    ) -> Result<bool, String> {
        sqlx::query_scalar::<_, bool>(
            r#"
            SELECT EXISTS (
                SELECT 1
                  FROM coaching.suggestion_log l
                  JOIN coaching.requests r ON r.bot_request_id = l.bot_request_id
                 WHERE l.bot_request_id = $1
                   AND l.coach_discord_id = $2
                   AND l.kind = 'handoff'
                   AND l.cycle = r.cycle
                   AND l.reaction = 'no_time'
                   AND r.status = 'matched'
                   AND r.handoff_21_at IS NOT NULL
                   AND (r.claimed_at IS NULL OR r.claimed_at < r.handoff_21_at)
            )
            "#,
        )
        .bind(request_id)
        .bind(coach_id.to_string())
        .fetch_one(&self.pool)
        .await
        .map_err(db_err)
    }
}
