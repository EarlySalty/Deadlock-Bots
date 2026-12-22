use super::flow_tests::flow_coaching;
use super::followup_tests::{onboarding_row, DateTime};
use super::launch_tests::{
    coach_chat_posts_for, dm_texts_to, exec, seed_legacy_world, set_role_members, welcome,
    OPEN_REQUEST,
};
use super::*;
use chrono::Duration;

const NEW_COACH: u64 = 888;
const OTHER_COACH: u64 = 889;
const RETURNING_COACH: u64 = 890;
const HOLDERS: [u64; 2] = [111, 222];

struct LiveWorld {
    db: TestDb,
    port: Arc<MockCoachingPort>,
    coaching: Arc<CoachingRequests>,
    clock: Arc<ManualClock>,
}

impl LiveWorld {
    async fn without_marker() -> Self {
        let (db, port, coaching, clock) = flow_coaching().await;
        port.future_only_required
            .store(true, std::sync::atomic::Ordering::SeqCst);
        Self {
            db,
            port,
            coaching,
            clock,
        }
    }

    async fn active() -> Self {
        let world = Self::without_marker().await;
        world.activate().await;
        world
    }

    async fn activate(&self) {
        assert!(activate_future_only(self.db.pool())
            .await
            .expect("activate"));
        self.clock.set(self.anchor().await + Duration::minutes(1));
    }

    async fn anchor(&self) -> DateTime {
        sqlx::query_scalar("SELECT started_at FROM coaching.launch_steps WHERE step='launch'")
            .fetch_one(self.db.pool())
            .await
            .expect("anchor")
    }

    async fn gain(&self, user_id: u64) {
        self.coaching.on_coach_role_gained(user_id).await;
    }

    async fn welcome_channel(&self, user_id: u64) -> Option<String> {
        let (sent_at, channel, _) = onboarding_row(&self.db, user_id).await?;
        assert_eq!(sent_at.is_some(), channel.is_some());
        channel
    }

    async fn assert_welcomed_once(&self, user_id: u64) {
        assert_eq!(dm_texts_to(&self.port, user_id), vec![welcome(user_id)]);
        assert_eq!(self.welcome_channel(user_id).await.as_deref(), Some("dm"));
    }

    async fn assert_untouched(&self, user_id: u64) {
        assert!(dm_texts_to(&self.port, user_id).is_empty());
        assert_eq!(onboarding_row(&self.db, user_id).await, None);
    }
}

#[tokio::test]
async fn future_only_role_gain_welcomes_exactly_once_across_duplicate_restart_and_rejoin() {
    let world = LiveWorld::active().await;
    world.gain(NEW_COACH).await;
    world.assert_welcomed_once(NEW_COACH).await;

    world.gain(NEW_COACH).await;
    let restarted = CoachingRequests::new_with_clock(
        world.db.pool().clone(),
        world.port.clone(),
        None,
        1,
        None,
        world.clock.clone(),
    );
    restarted.on_coach_role_gained(NEW_COACH).await;
    world.clock.advance(Duration::days(30));
    restarted.on_coach_role_gained(NEW_COACH).await;
    world.assert_welcomed_once(NEW_COACH).await;
}

#[tokio::test]
async fn future_only_concurrent_gains_send_one_welcome() {
    let world = LiveWorld::active().await;
    tokio::join!(world.gain(NEW_COACH), world.gain(NEW_COACH));
    world.assert_welcomed_once(NEW_COACH).await;
}

#[tokio::test]
async fn future_only_returning_coach_without_welcome_gets_it_once() {
    let world = LiveWorld::active().await;
    let before = world.anchor().await - Duration::days(20);
    world
        .coaching
        .ensure_onboarding_row(RETURNING_COACH, before)
        .await
        .expect("old row");
    world.gain(RETURNING_COACH).await;
    world.gain(RETURNING_COACH).await;
    world.assert_welcomed_once(RETURNING_COACH).await;
}

#[tokio::test]
async fn future_only_tick_never_contacts_holders_or_sends_reminders() {
    let world = LiveWorld::active().await;
    set_role_members(&world.port, &[HOLDERS[0], HOLDERS[1], NEW_COACH]);
    world.gain(NEW_COACH).await;
    world.coaching.run_coaching_tick().await;
    world.clock.advance(Duration::days(8));
    world.coaching.run_coaching_tick().await;

    for holder in HOLDERS {
        world.assert_untouched(holder).await;
    }
    world.assert_welcomed_once(NEW_COACH).await;
    let (_, _, reminder) = onboarding_row(&world.db, NEW_COACH)
        .await
        .expect("onboarding row");
    assert_eq!(reminder, None);
    assert!(world.port.posted.lock().expect("posted lock").is_empty());
}

#[tokio::test]
async fn future_only_missing_marker_stays_silent_until_activation() {
    let world = LiveWorld::without_marker().await;
    world
        .coaching
        .onboard_new_coach(NEW_COACH)
        .await
        .expect("silent without marker");
    world.assert_untouched(NEW_COACH).await;

    world.activate().await;
    world.gain(NEW_COACH).await;
    world.assert_welcomed_once(NEW_COACH).await;
}

#[tokio::test]
async fn future_only_missing_marker_ignores_a_legacy_launch() {
    let world = LiveWorld::without_marker().await;
    seed_launch_anchor(world.db.pool()).await;
    exec(
        &world.db,
        "INSERT INTO coaching.launch_steps(step, started_at, done_at) VALUES ('coach_onboarding_seed', NOW(), NOW())",
    )
    .await;
    world.gain(NEW_COACH).await;
    world.assert_untouched(NEW_COACH).await;

    world
        .port
        .future_only_required
        .store(false, std::sync::atomic::Ordering::SeqCst);
    world.gain(NEW_COACH).await;
    world.assert_welcomed_once(NEW_COACH).await;
}

#[tokio::test]
async fn future_only_inconsistent_marker_is_an_error_until_repaired() {
    let world = LiveWorld::active().await;
    exec(
        &world.db,
        "UPDATE coaching.launch_steps SET started_at = started_at - interval '1 day' WHERE step = 'future_only'",
    )
    .await;
    assert!(world.coaching.onboard_new_coach(NEW_COACH).await.is_err());
    world.gain(NEW_COACH).await;
    world.assert_untouched(NEW_COACH).await;

    exec(
        &world.db,
        "UPDATE coaching.launch_steps SET started_at = started_at + interval '1 day' WHERE step = 'future_only'",
    )
    .await;
    world.gain(NEW_COACH).await;
    world.assert_welcomed_once(NEW_COACH).await;
}

#[tokio::test]
async fn future_only_gain_before_the_anchor_stays_silent() {
    let world = LiveWorld::active().await;
    let anchor = world.anchor().await;
    world.clock.set(anchor - Duration::seconds(1));
    world.gain(NEW_COACH).await;
    world.assert_untouched(NEW_COACH).await;

    world.clock.set(anchor);
    world.gain(NEW_COACH).await;
    world.assert_welcomed_once(NEW_COACH).await;
}

#[tokio::test]
async fn future_only_undelivered_welcome_stays_open_for_the_next_gain() {
    let world = LiveWorld::active().await;
    world
        .port
        .dm_errors
        .lock()
        .expect("dm_errors lock")
        .insert(NEW_COACH);
    world
        .port
        .dm_outcomes
        .lock()
        .expect("dm_outcomes lock")
        .insert(OTHER_COACH, DmOutcome::Suppressed);
    assert!(world.coaching.onboard_new_coach(NEW_COACH).await.is_err());
    assert_eq!(world.coaching.onboard_new_coach(OTHER_COACH).await, Ok(()));
    for coach in [NEW_COACH, OTHER_COACH] {
        assert_eq!(
            onboarding_row(&world.db, coach).await,
            Some((None, None, None))
        );
    }

    world.port.dm_errors.lock().expect("dm_errors lock").clear();
    world
        .port
        .dm_outcomes
        .lock()
        .expect("dm_outcomes lock")
        .clear();
    world
        .port
        .dm_messages
        .lock()
        .expect("dm_messages lock")
        .clear();
    for coach in [NEW_COACH, OTHER_COACH] {
        world.gain(coach).await;
        world.gain(coach).await;
        world.assert_welcomed_once(coach).await;
    }
}

#[tokio::test]
async fn future_only_unconfirmed_welcome_is_neither_marked_delivered_nor_repeated() {
    let world = LiveWorld::active().await;
    exec(
        &world.db,
        "ALTER TABLE coaching.coach_onboarding ADD CONSTRAINT refuse_confirmation CHECK (welcome_channel <> 'dm')",
    )
    .await;
    assert!(world.coaching.onboard_new_coach(NEW_COACH).await.is_err());
    exec(
        &world.db,
        "ALTER TABLE coaching.coach_onboarding DROP CONSTRAINT refuse_confirmation",
    )
    .await;
    world.gain(NEW_COACH).await;
    assert_eq!(dm_texts_to(&world.port, NEW_COACH).len(), 1);
    assert_eq!(
        world.welcome_channel(NEW_COACH).await.as_deref(),
        Some("sending")
    );

    world.gain(OTHER_COACH).await;
    world.assert_welcomed_once(OTHER_COACH).await;
}

#[tokio::test]
async fn future_only_opt_out_is_terminal_and_closed_dms_stay_silent() {
    let world = LiveWorld::active().await;
    world
        .port
        .regular_dm_opted_out
        .lock()
        .expect("regular_dm_opted_out lock")
        .insert(NEW_COACH);
    world
        .port
        .dm_outcomes
        .lock()
        .expect("dm_outcomes lock")
        .insert(OTHER_COACH, DmOutcome::Closed);
    for coach in [NEW_COACH, OTHER_COACH] {
        world.gain(coach).await;
    }
    assert_eq!(
        world.welcome_channel(NEW_COACH).await.as_deref(),
        Some("opted_out")
    );
    assert_eq!(world.welcome_channel(OTHER_COACH).await, None);

    world
        .port
        .regular_dm_opted_out
        .lock()
        .expect("regular_dm_opted_out lock")
        .clear();
    world
        .port
        .dm_outcomes
        .lock()
        .expect("dm_outcomes lock")
        .clear();
    for coach in [NEW_COACH, OTHER_COACH] {
        world.gain(coach).await;
        world.gain(coach).await;
        assert_eq!(coach_chat_posts_for(&world.port, coach), 0);
    }
    assert_eq!(dm_texts_to(&world.port, NEW_COACH).len(), 1);
    assert_eq!(dm_texts_to(&world.port, OTHER_COACH).len(), 2);
    assert_eq!(
        world.welcome_channel(OTHER_COACH).await.as_deref(),
        Some("dm")
    );
}

#[tokio::test]
async fn future_only_owner_is_never_onboarded() {
    let world = LiveWorld::active().await;
    world.gain(OWNER_EXCLUDE_ID).await;
    world.gain(NEW_COACH).await;
    world.assert_untouched(OWNER_EXCLUDE_ID).await;
    world.assert_welcomed_once(NEW_COACH).await;
}

#[tokio::test]
async fn future_only_welcome_opens_no_legacy_delivery() {
    let world = LiveWorld::without_marker().await;
    seed_legacy_world(&world.db).await;
    world.activate().await;
    world.gain(NEW_COACH).await;
    world.assert_welcomed_once(NEW_COACH).await;

    assert!(!world
        .coaching
        .request_delivery_allowed(i64::from(OPEN_REQUEST))
        .await
        .expect("old request"));
    assert!(!world
        .coaching
        .session_delivery_allowed("s31")
        .await
        .expect("old session"));
    for step in LAUNCH_STEPS {
        assert!(
            world.coaching.run_launch_step(step).await.is_err(),
            "{step}"
        );
    }
    assert_eq!(
        world
            .port
            .dm_messages
            .lock()
            .expect("dm_messages lock")
            .len(),
        1
    );
    assert!(world.port.dm_embeds.lock().expect("DMs").is_empty());
    assert!(world.port.cards.lock().expect("cards").is_empty());
    assert!(world.port.posted.lock().expect("posts").is_empty());
}
