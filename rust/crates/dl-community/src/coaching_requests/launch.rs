use super::coach_followups::{LAUNCH_ANCHOR_STEP, ONBOARDING_SEED_STEP, WELCOME_EXISTING_STEP};
use super::flow::text_body;
use super::*;
use crate::coaching_rework::launch_plan::{
    load_launch_plan, HangingRequest, LaunchPlan, COLLECTED_DM_STEP_PREFIX, OLD_CARD_CHANNEL_ID,
    OLD_CARD_STEP_PREFIX, TEST_REQUEST_ID,
};
use crate::coaching_rework::texts;
use chrono::{DateTime, Utc};

pub const LAUNCH_STEPS: [&str; 8] = [
    "close_76",
    "legacy_cards",
    "legacy_threads",
    "role_back",
    "delete_old_cards",
    ONBOARDING_SEED_STEP,
    "collected_dm",
    WELCOME_EXISTING_STEP,
];

pub(super) const LAUNCH_LOCK_KEY: i64 = 0x636f_6163_6c61_756e;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum LaunchStepOutcome {
    AlreadyDone,
    Done { items: usize, manual: Vec<String> },
    Incomplete { items: usize, failures: Vec<String> },
}

fn db_err(err: impl std::fmt::Display) -> String {
    err.to_string()
}

fn prerequisites(step: &str) -> &'static [&'static str] {
    match step {
        "role_back" => &["legacy_cards", "legacy_threads"],
        "delete_old_cards" | "collected_dm" => &["legacy_cards"],
        WELCOME_EXISTING_STEP => &[ONBOARDING_SEED_STEP],
        _ => &[],
    }
}

fn remaining(step: &str, plan: &LaunchPlan) -> usize {
    match step {
        "close_76" => usize::from(plan.test_request.is_some()),
        "legacy_cards" => plan.open_requests.len(),
        "legacy_threads" => plan
            .hanging_requests
            .iter()
            .filter(|hanging| hanging.coach_discord_id.is_some())
            .count(),
        "delete_old_cards" => plan.old_cards.len(),
        "collected_dm" => plan.collected_dm_coaches.len(),
        WELCOME_EXISTING_STEP => plan.welcome_existing_coaches.len(),
        _ => 0,
    }
}

pub async fn launch_shadow(pool: &PgPool) -> Result<String, String> {
    Ok(load_launch_plan(pool)
        .await
        .map_err(db_err)?
        .render_shadow())
}

#[derive(Default)]
struct StepRun {
    items: usize,
    manual: Vec<String>,
    failures: Vec<String>,
}

impl StepRun {
    fn record(&mut self, item: impl std::fmt::Display, result: Result<bool, String>) {
        match result {
            Ok(true) => self.items += 1,
            Ok(false) => {}
            Err(err) => self.failures.push(format!("{item}: {err}")),
        }
    }
}

impl CoachingRequests {
    pub async fn run_launch_step(&self, step: &str) -> Result<LaunchStepOutcome, String> {
        if !LAUNCH_STEPS.contains(&step) {
            return Err(format!(
                "unknown step {step}, expected one of {}",
                LAUNCH_STEPS.join(", ")
            ));
        }
        for required in prerequisites(step) {
            if !self.launch_step_done(required).await? {
                return Err(format!("step {step} needs {required} to be done first"));
            }
        }
        let mut guard = self.pool.begin().await.map_err(db_err)?;
        advisory_lock(&mut guard, LAUNCH_LOCK_KEY)
            .await
            .map_err(db_err)?;
        if future_only_active(&self.pool).await? {
            return Err("Legacy launch steps are disabled in future-only mode".into());
        }
        if self.launch_step_done(step).await? {
            guard.rollback().await.map_err(db_err)?;
            return Ok(LaunchStepOutcome::AlreadyDone);
        }
        let launch_at = self.launch_time().await?;
        self.start_step(step).await?;
        let plan = load_launch_plan(&self.pool).await.map_err(db_err)?;
        let mut run = self.execute_step(step, &plan, launch_at).await;
        let after = load_launch_plan(&self.pool).await.map_err(db_err)?;
        let left = remaining(step, &after);
        if left > 0 && run.failures.is_empty() {
            run.failures.push(format!("{left} items still open"));
        }
        let outcome = self.finish_step(step, run).await?;
        guard.commit().await.map_err(db_err)?;
        Ok(outcome)
    }

    async fn launch_time(&self) -> Result<DateTime<Utc>, String> {
        sqlx::query_scalar(
            r#"
            INSERT INTO coaching.launch_steps(step, started_at, done_at)
            VALUES ($1, $2, $2)
            ON CONFLICT (step) DO UPDATE SET step = EXCLUDED.step
            RETURNING started_at
            "#,
        )
        .bind(LAUNCH_ANCHOR_STEP)
        .bind(self.now())
        .fetch_one(&self.pool)
        .await
        .map_err(db_err)
    }

    async fn start_step(&self, step: &str) -> Result<(), String> {
        sqlx::query(
            r#"
            INSERT INTO coaching.launch_steps(step, started_at)
            VALUES ($1, $2)
            ON CONFLICT (step) DO UPDATE
               SET started_at = COALESCE(coaching.launch_steps.started_at, EXCLUDED.started_at)
            "#,
        )
        .bind(step)
        .bind(self.now())
        .execute(&self.pool)
        .await
        .map_err(db_err)?;
        Ok(())
    }

    async fn finish_step(&self, step: &str, run: StepRun) -> Result<LaunchStepOutcome, String> {
        let done = run.failures.is_empty();
        sqlx::query(
            r#"
            UPDATE coaching.launch_steps
               SET done_at = CASE WHEN $2 THEN $3 END,
                   detail = $4
             WHERE step = $1
            "#,
        )
        .bind(step)
        .bind(done)
        .bind(self.now())
        .bind(json!({ "items": run.items, "manual": run.manual, "failures": run.failures }))
        .execute(&self.pool)
        .await
        .map_err(db_err)?;
        Ok(if done {
            LaunchStepOutcome::Done {
                items: run.items,
                manual: run.manual,
            }
        } else {
            LaunchStepOutcome::Incomplete {
                items: run.items,
                failures: run.failures,
            }
        })
    }

    async fn execute_step(
        &self,
        step: &str,
        plan: &LaunchPlan,
        launch_at: DateTime<Utc>,
    ) -> StepRun {
        let mut run = StepRun::default();
        match step {
            "close_76" => {
                if plan.test_request.is_some() {
                    run.record(TEST_REQUEST_ID, self.silent_close(TEST_REQUEST_ID).await);
                }
            }
            "legacy_cards" => {
                for request in &plan.open_requests {
                    let id = request.bot_request_id;
                    run.record(id, self.migrate_open_request(id, launch_at).await);
                }
            }
            "legacy_threads" => {
                for hanging in &plan.hanging_requests {
                    let id = hanging.request.bot_request_id;
                    let Some(coach) = hanging.coach_discord_id else {
                        run.manual.push(format!(
                            "#{id}: coach of session {} is unknown, needs manual action",
                            hanging.session_id
                        ));
                        continue;
                    };
                    run.record(
                        id,
                        self.migrate_hanging_request(hanging, coach, launch_at)
                            .await,
                    );
                }
            }
            "role_back" => {
                for player in &plan.role_restore_players {
                    run.record(player, self.restore_active_role(*player).await);
                }
            }
            "delete_old_cards" => {
                for card in &plan.old_cards {
                    run.record(
                        card.bot_request_id,
                        self.delete_old_card(card.bot_request_id, card.message_id)
                            .await,
                    );
                }
            }
            "collected_dm" => {
                let open = match self.open_legacy_count().await {
                    Ok(open) => open,
                    Err(err) => {
                        run.failures.push(err);
                        return run;
                    }
                };
                for coach in &plan.collected_dm_coaches {
                    run.record(coach, self.send_collected_dm(*coach, open).await);
                }
            }
            ONBOARDING_SEED_STEP => {
                if let Err(err) = self.seed_onboarding_rows(launch_at).await {
                    run.failures.push(err);
                }
            }
            _ => {
                for coach in &plan.welcome_existing_coaches {
                    run.record(coach, self.welcome_existing_coach(*coach, launch_at).await);
                }
            }
        }
        run
    }

    async fn migrate_open_request(
        &self,
        request_id: i32,
        launch_at: DateTime<Utc>,
    ) -> Result<bool, String> {
        self.post_card_for(request_id).await?;
        let marked = sqlx::query(
            r#"
            UPDATE coaching.requests
               SET legacy_migrated_at = $1,
                   deadline_start_at = $2,
                   is_legacy = true,
                   updated_at = $1
             WHERE bot_request_id = $3
               AND legacy_migrated_at IS NULL
               AND deadline_start_at IS NULL
               AND card_message_id IS NOT NULL
            "#,
        )
        .bind(self.now())
        .bind(launch_at)
        .bind(request_id)
        .execute(&self.pool)
        .await
        .map_err(db_err)?
        .rows_affected();
        if marked == 0 {
            return Err("card missing after posting".to_string());
        }
        Ok(true)
    }

    async fn migrate_hanging_request(
        &self,
        hanging: &HangingRequest,
        coach: u64,
        launch_at: DateTime<Utc>,
    ) -> Result<bool, String> {
        let request_id = hanging.request.bot_request_id;
        let player = hanging.request.discord_user_id;
        sqlx::query(
            "UPDATE coaching.sessions SET bot_request_id = $1 WHERE id = $2 AND bot_request_id IS NULL",
        )
        .bind(request_id)
        .bind(&hanging.session_id)
        .execute(&self.pool)
        .await
        .map_err(db_err)?;
        let thread_id = self
            .ensure_thread_for_claimed(request_id)
            .await?
            .ok_or_else(|| "no thread for the request".to_string())?;
        let now = self.now();
        let marked = sqlx::query(
            r#"
            UPDATE coaching.requests
               SET legacy_migrated_at = $1,
                   deadline_start_at = $2,
                   claimed_at = COALESCE(claimed_at, $2),
                   first_claimed_at = COALESCE(first_claimed_at, $2),
                   is_legacy = true,
                   updated_at = $1
             WHERE bot_request_id = $3
               AND legacy_migrated_at IS NULL
               AND deadline_start_at IS NULL
            "#,
        )
        .bind(now)
        .bind(launch_at)
        .bind(request_id)
        .execute(&self.pool)
        .await
        .map_err(db_err)?
        .rows_affected();
        if marked == 0 {
            return Ok(false);
        }
        let body = thread_card::notice_card(
            COACHING_ACCENT_ACTIVE,
            texts::legacy_thread_message(&format!("<@{coach}>"), &format!("<@{player}>")),
            None,
        );
        match self
            .post_thread_card(thread_id, body, vec![coach, player])
            .await
        {
            Ok(ChannelTextOutcome::Sent) => {}
            Ok(ChannelTextOutcome::Uncertain) => tracing::warn!(
                request_id,
                "Coaching-Umstellung: Nachricht im Thread unklar zugestellt, wird nicht wiederholt"
            ),
            Err(err) => {
                sqlx::query(
                    r#"
                    UPDATE coaching.requests
                       SET legacy_migrated_at = NULL,
                           deadline_start_at = NULL,
                           is_legacy = false
                     WHERE bot_request_id = $1
                       AND legacy_migrated_at = $2
                    "#,
                )
                .bind(request_id)
                .bind(now)
                .execute(&self.pool)
                .await
                .map_err(db_err)?;
                return Err(err);
            }
        }
        Ok(true)
    }

    async fn restore_active_role(&self, player: u64) -> Result<bool, String> {
        self.port
            .add_role(
                self.guild_id,
                player,
                COACHING_ACTIVE_ROLE_ID,
                "Coaching-Umstellung: Altanfrage übernommen",
            )
            .await?;
        sqlx::query(
            r#"
            UPDATE coaching.requests
               SET role_removed_at = NULL
             WHERE discord_user_id = $1
               AND is_legacy
               AND status IN ('analyzed', 'matched')
            "#,
        )
        .bind(u64_to_i64(player, "discord_user_id").map_err(db_err)?)
        .execute(&self.pool)
        .await
        .map_err(db_err)?;
        Ok(true)
    }

    async fn delete_old_card(&self, request_id: i32, message_id: u64) -> Result<bool, String> {
        self.port
            .delete_message(OLD_CARD_CHANNEL_ID, message_id)
            .await?;
        let now = self.now();
        sqlx::query(
            r#"
            INSERT INTO coaching.launch_steps(step, started_at, done_at)
            VALUES ($1, $2, $2)
            ON CONFLICT (step) DO NOTHING
            "#,
        )
        .bind(format!("{OLD_CARD_STEP_PREFIX}{request_id}"))
        .bind(now)
        .execute(&self.pool)
        .await
        .map_err(db_err)?;
        Ok(true)
    }

    async fn open_legacy_count(&self) -> Result<usize, String> {
        let count: i64 = sqlx::query_scalar(
            r#"
            SELECT COUNT(*)
              FROM coaching.requests
             WHERE is_legacy
               AND status = 'analyzed'
               AND claimed_at IS NULL
            "#,
        )
        .fetch_one(&self.pool)
        .await
        .map_err(db_err)?;
        usize::try_from(count).map_err(db_err)
    }

    async fn send_collected_dm(&self, coach: u64, open: usize) -> Result<bool, String> {
        let step = format!("{COLLECTED_DM_STEP_PREFIX}{coach}");
        let now = self.now();
        let marked = sqlx::query(
            r#"
            INSERT INTO coaching.launch_steps(step, started_at, done_at)
            VALUES ($1, $2, $2)
            ON CONFLICT (step) DO NOTHING
            "#,
        )
        .bind(&step)
        .bind(now)
        .execute(&self.pool)
        .await
        .map_err(db_err)?
        .rows_affected();
        if marked == 0 {
            return Ok(false);
        }
        let name = self.coach_name(coach).await;
        let body = text_body(
            texts::collected_dm(&name, &format!("<#{COACHING_REQUESTS_CHANNEL_ID}>"), open),
            None,
        );
        let outcome = self.send_coach_duty_dm(coach, body).await;
        if matches!(
            outcome,
            Ok(DmOutcome::Suppressed | DmOutcome::OptedOut) | Err(_)
        ) {
            sqlx::query("DELETE FROM coaching.launch_steps WHERE step = $1 AND started_at = $2")
                .bind(&step)
                .bind(now)
                .execute(&self.pool)
                .await
                .map_err(db_err)?;
        }
        match outcome? {
            DmOutcome::Suppressed | DmOutcome::OptedOut => Err("DM not delivered".to_string()),
            DmOutcome::Uncertain => {
                tracing::warn!(
                    coach_id = coach,
                    "Coaching-Launch-DM: Zustellung unklar, wird nicht wiederholt"
                );
                Ok(true)
            }
            DmOutcome::Sent | DmOutcome::Closed => Ok(true),
        }
    }

    async fn seed_onboarding_rows(&self, launch_at: DateTime<Utc>) -> Result<(), String> {
        let members = self.port.coach_member_ids(self.guild_id).await?;
        if members.is_empty() {
            return Err("coach role member list is empty".to_string());
        }
        for member in members {
            if member != OWNER_EXCLUDE_ID {
                self.ensure_onboarding_row(member, launch_at).await?;
            }
        }
        Ok(())
    }

    async fn welcome_existing_coach(
        &self,
        coach: u64,
        launch_at: DateTime<Utc>,
    ) -> Result<bool, String> {
        self.ensure_onboarding_row(coach, launch_at).await?;
        self.send_welcome(coach).await?;
        Ok(true)
    }
}
