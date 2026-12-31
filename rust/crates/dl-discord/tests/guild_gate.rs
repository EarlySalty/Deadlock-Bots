use std::time::Duration;

use dl_central_db::{test_pool, TestDb};
use dl_core::feature_key::FeatureKey;
use dl_discord::guild_gate::{Denied, GuildGate, GuildState, Scope};
use dl_guild_settings::cache::SettingsCache;
use dl_guild_settings::installs::InstallService;
use dl_guild_settings::multi_server::{self, Change, OwnerSource, Stoppable};
use dl_guild_settings::store::{self, Editor, Patch, Source};
use sqlx::postgres::PgPoolOptions;
use sqlx::PgPool;

const HOME: u64 = 1_289_721_245_281_292_288;
const HOME_ID: i64 = 1_289_721_245_281_292_288;
const SERVER: u64 = 111;
const SERVER_ID: i64 = 111;
const OTHER: u64 = 222;
const OTHER_ID: i64 = 222;

const TICKETS: Scope = Scope::Feature(FeatureKey::Tickets);

async fn switch(db: &TestDb, guild: i64, feature: FeatureKey, on: bool) {
    let revision: i64 = sqlx::query_scalar(
        "SELECT revision FROM guild_config.feature WHERE guild_id = $1 AND feature = $2",
    )
    .bind(guild)
    .bind(feature.as_str())
    .fetch_one(&**db)
    .await
    .expect("feature row");
    store::update(
        db,
        guild,
        feature,
        revision,
        Patch {
            enabled: Some(on),
            ..Patch::default()
        },
        Editor {
            actor_id: None,
            source: Source::Command,
        },
    )
    .await
    .expect("switch");
}

async fn foreign(db: &TestDb, change: Change) {
    let row = multi_server::row(&**db)
        .await
        .expect("multi server")
        .expect("row");
    multi_server::update(db, row.revision, &change, None, OwnerSource::AdminTool)
        .await
        .expect("multi server update");
}

async fn foreign_enabled(db: &TestDb, on: bool) {
    foreign(
        db,
        Change {
            foreign_enabled: Some(on),
            ..Change::default()
        },
    )
    .await;
}

async fn run(db: &TestDb, sql: &str) {
    sqlx::query(sql).execute(&**db).await.expect("sql");
}

fn ready_gate(pool: PgPool, home: u64) -> GuildGate {
    GuildGate::with_ready_features(pool, home, None, FeatureKey::ALL)
}

async fn active_server() -> (TestDb, InstallService, GuildGate) {
    let db = test_pool().await.expect("test database");
    let installs = InstallService::new(db.clone());
    installs
        .observe_present(SERVER_ID, None)
        .await
        .expect("install");
    installs.setup_complete(SERVER_ID, 5).await.expect("setup");
    switch(&db, SERVER_ID, FeatureKey::Tickets, true).await;
    foreign_enabled(&db, true).await;
    let gate = ready_gate(db.clone(), HOME);
    (db, installs, gate)
}

async fn refreshed(gate: &GuildGate, scope: Scope) -> Result<GuildState, Denied> {
    gate.refresh().await.expect("refresh");
    gate.check(SERVER, scope).map(|context| context.state)
}

fn assert_home_open(gate: &GuildGate, home: u64) {
    for scope in [Scope::HomeOnly, Scope::AlwaysOn, Scope::BotOwner] {
        assert!(gate.check(home, scope).is_ok(), "{scope:?}");
    }
    for &feature in FeatureKey::ALL {
        assert!(
            gate.check(home, Scope::Feature(feature)).is_ok(),
            "{feature}"
        );
        assert!(gate.check_cleanup(home, feature).is_ok(), "{feature}");
        assert_eq!(
            gate.guilds_with(feature).first().map(|c| c.guild_id),
            Some(home)
        );
    }
}

#[tokio::test]
async fn home_stays_on_with_an_empty_store_an_off_row_and_a_lost_store() {
    let db = test_pool().await.expect("test database");
    let pool = PgPool::connect_with((*db.connect_options()).clone())
        .await
        .expect("second pool");
    let gate = ready_gate(pool.clone(), HOME);
    assert_home_open(&gate, HOME);
    gate.refresh().await.expect("refresh");
    assert_home_open(&gate, HOME);
    sqlx::query(
        "INSERT INTO guild_config.feature (guild_id, feature, enabled) \
         VALUES ($1, 'tickets', FALSE)",
    )
    .bind(HOME_ID)
    .execute(&*db)
    .await
    .expect("home off row");
    gate.refresh().await.expect("refresh");
    assert_home_open(&gate, HOME);
    pool.close().await;
    assert!(gate.refresh().await.is_err());
    assert_home_open(&gate, HOME);
    assert_eq!(gate.check(SERVER, TICKETS), Err(Denied::StoreUnavailable));
}

#[tokio::test]
async fn a_start_without_a_database_keeps_home_on_and_every_other_server_closed() {
    let pool = PgPoolOptions::new()
        .acquire_timeout(Duration::from_millis(200))
        .connect_lazy("postgres://nobody@127.0.0.1:1/none")
        .expect("lazy pool");
    let gate = ready_gate(pool, HOME);
    assert!(gate.refresh().await.is_err());
    assert_home_open(&gate, HOME);
    for scope in [Scope::AlwaysOn, TICKETS] {
        assert_eq!(gate.check(SERVER, scope), Err(Denied::StoreUnavailable));
    }
    assert_eq!(
        gate.check_cleanup(SERVER, FeatureKey::Tickets),
        Err(Denied::StoreUnavailable)
    );
    assert_eq!(gate.guilds_with(FeatureKey::Tickets).len(), 1);
}

#[tokio::test]
async fn every_reason_closes_a_foreign_server() {
    let (db, installs, gate) = active_server().await;
    assert_eq!(gate.check(SERVER, TICKETS), Err(Denied::StoreUnavailable));
    assert_eq!(refreshed(&gate, TICKETS).await, Ok(GuildState::Active));
    assert_eq!(gate.check(OTHER, TICKETS), Err(Denied::NotInstalled));
    assert_eq!(
        gate.check(OTHER, Scope::AlwaysOn),
        Err(Denied::NotInstalled)
    );
    for scope in [Scope::HomeOnly, Scope::BotOwner] {
        assert_eq!(gate.check(SERVER, scope), Err(Denied::HomeOnly));
    }
    installs
        .observe_present(OTHER_ID, None)
        .await
        .expect("second server");
    gate.reload(OTHER).await.expect("reload");
    assert_eq!(gate.check(OTHER, TICKETS), Err(Denied::SetupIncomplete));
    assert!(gate.check(OTHER, Scope::AlwaysOn).is_ok());

    let faq = Scope::Feature(FeatureKey::Faq);
    let clips = Scope::Feature(FeatureKey::ClipStudio);
    assert_eq!(gate.check(SERVER, faq), Err(Denied::SwitchedOff));
    assert_eq!(gate.check(SERVER, clips), Err(Denied::SwitchedOff));
    assert_eq!(
        gate.guilds_with(FeatureKey::Tickets)
            .iter()
            .map(|context| context.guild_id)
            .collect::<Vec<_>>(),
        [HOME, SERVER]
    );

    foreign(
        &db,
        Change {
            stop: vec![Stoppable::Feature(FeatureKey::Tickets)],
            ..Change::default()
        },
    )
    .await;
    assert_eq!(refreshed(&gate, TICKETS).await, Err(Denied::SwitchedOff));
    foreign(
        &db,
        Change {
            resume: vec!["tickets".into()],
            ..Change::default()
        },
    )
    .await;

    installs
        .set_owner_paused(SERVER_ID, true, None)
        .await
        .expect("pause");
    let brain = Scope::Feature(FeatureKey::Brain);
    assert_eq!(refreshed(&gate, brain).await, Err(Denied::Paused));
    assert!(gate.check(SERVER, TICKETS).is_ok());
    installs
        .set_owner_paused(SERVER_ID, false, None)
        .await
        .expect("resume");

    installs
        .set_owner_stopped(SERVER_ID, true, None)
        .await
        .expect("stop");
    assert_eq!(refreshed(&gate, TICKETS).await, Err(Denied::Stopped));
    assert!(gate.check(SERVER, Scope::AlwaysOn).is_ok());
    assert!(gate.check_cleanup(SERVER, FeatureKey::Tickets).is_ok());
    installs
        .set_owner_stopped(SERVER_ID, false, None)
        .await
        .expect("unstop");

    installs.mark_unavailable(SERVER_ID).await.expect("outage");
    assert_eq!(refreshed(&gate, TICKETS).await, Err(Denied::Outage));
    assert_eq!(
        gate.check_cleanup(SERVER, FeatureKey::Tickets),
        Err(Denied::Outage)
    );
    installs.clear_unavailable(SERVER_ID).await.expect("back");
    assert_eq!(refreshed(&gate, TICKETS).await, Ok(GuildState::Active));

    foreign_enabled(&db, false).await;
    assert_eq!(
        refreshed(&gate, TICKETS).await,
        Err(Denied::ForeignDisabled)
    );
    assert!(gate.check(SERVER, Scope::AlwaysOn).is_ok());
    assert!(gate.check_cleanup(SERVER, FeatureKey::Tickets).is_ok());
    assert_eq!(gate.guilds_with(FeatureKey::Tickets).len(), 1);
    foreign_enabled(&db, true).await;

    installs.observe_removed(SERVER_ID).await.expect("removal");
    assert_eq!(refreshed(&gate, TICKETS).await, Err(Denied::Removed));
    assert_eq!(gate.check(SERVER, Scope::AlwaysOn), Err(Denied::Removed));
    assert_eq!(
        gate.check_cleanup(SERVER, FeatureKey::Tickets),
        Err(Denied::Removed)
    );
    installs
        .observe_present(SERVER_ID, None)
        .await
        .expect("rejoin");
    assert_eq!(refreshed(&gate, TICKETS).await, Ok(GuildState::Active));

    installs
        .request_deletion(SERVER_ID, 5)
        .await
        .expect("deletion wish");
    assert_eq!(refreshed(&gate, TICKETS).await, Err(Denied::Removed));
}

#[tokio::test]
async fn patch_notes_and_clip_studio_follow_their_own_tables() {
    let (db, _installs, gate) = active_server().await;
    let patches = Scope::Feature(FeatureKey::PatchNotes);
    let clips = Scope::Feature(FeatureKey::ClipStudio);
    run(
        &db,
        "INSERT INTO patchnotes.guild_settings (guild_id, enabled, sender, channel_id) \
         VALUES (111, TRUE, 'patchnotes_bot', 9)",
    )
    .await;
    run(
        &db,
        "INSERT INTO clip_studio.settings (guild_id, enabled) VALUES (111, TRUE)",
    )
    .await;
    assert_eq!(refreshed(&gate, patches).await, Err(Denied::SwitchedOff));
    assert_eq!(gate.check(SERVER, clips).map(|c| c.revision), Ok(1));
    run(&db, "UPDATE clip_studio.settings SET enabled = FALSE").await;
    assert_eq!(refreshed(&gate, clips).await, Err(Denied::SwitchedOff));
    run(
        &db,
        "UPDATE patchnotes.guild_settings SET sender = 'master_bot' WHERE guild_id = 111",
    )
    .await;
    assert_eq!(refreshed(&gate, patches).await, Ok(GuildState::Active));
}

#[tokio::test]
async fn switches_without_a_notice_are_provisional_until_read_again() {
    let (db, _installs, gate) = active_server().await;
    let patches = Scope::Feature(FeatureKey::PatchNotes);
    let clips = Scope::Feature(FeatureKey::ClipStudio);
    run(
        &db,
        "INSERT INTO patchnotes.guild_settings (guild_id, enabled, sender, channel_id) \
         VALUES (111, TRUE, 'master_bot', 9)",
    )
    .await;
    run(
        &db,
        "INSERT INTO clip_studio.settings (guild_id, enabled) VALUES (111, TRUE)",
    )
    .await;
    gate.refresh().await.expect("refresh");
    let provisional = |guild, scope| gate.check(guild, scope).map(|context| context.provisional);
    for scope in [patches, clips] {
        assert_eq!(provisional(SERVER, scope), Ok(true));
        assert_eq!(provisional(HOME, scope), Ok(false));
        let current = gate.check_current(SERVER, scope).await;
        assert_eq!(current.map(|context| context.provisional), Ok(false));
    }
    assert_eq!(provisional(SERVER, TICKETS), Ok(false));
    assert_eq!(
        gate.check_cleanup(SERVER, FeatureKey::PatchNotes)
            .map(|context| context.provisional),
        Ok(false)
    );
    assert!(gate
        .guilds_with(FeatureKey::PatchNotes)
        .iter()
        .any(|context| context.guild_id == SERVER && context.provisional));

    run(&db, "UPDATE patchnotes.guild_settings SET enabled = FALSE").await;
    run(&db, "UPDATE clip_studio.settings SET enabled = FALSE").await;
    for scope in [patches, clips] {
        assert_eq!(provisional(SERVER, scope), Ok(true));
        assert_eq!(
            gate.check_current(SERVER, scope).await,
            Err(Denied::SwitchedOff)
        );
    }
    run(&db, "UPDATE patchnotes.guild_settings SET enabled = TRUE").await;
    assert!(gate.check_current(SERVER, patches).await.is_ok());
    run(
        &db,
        "UPDATE patchnotes.guild_settings SET sender = 'patchnotes_bot'",
    )
    .await;
    assert_eq!(
        gate.check_current(SERVER, patches).await,
        Err(Denied::SwitchedOff)
    );
    assert_eq!(
        gate.check_current(OTHER, patches).await,
        Err(Denied::NotInstalled)
    );
    assert_eq!(
        gate.check_current(SERVER, Scope::HomeOnly).await,
        Err(Denied::HomeOnly)
    );
    let elsewhere = ready_gate(db.clone(), OTHER);
    assert_eq!(
        elsewhere.check_current(SERVER, patches).await,
        Err(Denied::StoreUnavailable)
    );
}

#[tokio::test]
async fn a_lost_store_refuses_a_current_check_abroad_and_keeps_home() {
    let (db, _installs, _) = active_server().await;
    let pool = PgPool::connect_with((*db.connect_options()).clone())
        .await
        .expect("second pool");
    let gate = ready_gate(pool.clone(), HOME);
    gate.refresh().await.expect("refresh");
    assert!(gate.check_current(SERVER, TICKETS).await.is_ok());
    pool.close().await;
    assert_eq!(
        gate.check_current(SERVER, TICKETS).await,
        Err(Denied::StoreUnavailable)
    );
    for &feature in FeatureKey::ALL {
        let home = gate.check_current(HOME, Scope::Feature(feature)).await;
        assert!(home.is_ok(), "{feature}");
    }
}

#[tokio::test]
async fn a_server_that_returns_has_the_features_it_had() {
    let (db, installs, gate) = active_server().await;
    let patches = Scope::Feature(FeatureKey::PatchNotes);
    run(
        &db,
        "INSERT INTO patchnotes.guild_settings (guild_id, enabled, sender, channel_id) \
         VALUES (111, TRUE, 'master_bot', 9)",
    )
    .await;
    for scope in [TICKETS, patches] {
        assert_eq!(refreshed(&gate, scope).await, Ok(GuildState::Active));
    }
    installs.observe_removed(SERVER_ID).await.expect("removal");
    for scope in [TICKETS, patches] {
        assert_eq!(refreshed(&gate, scope).await, Err(Denied::Removed));
        assert_eq!(
            gate.check_current(SERVER, scope).await,
            Err(Denied::Removed)
        );
    }
    assert_eq!(gate.guilds_with(FeatureKey::PatchNotes).len(), 1);
    installs
        .observe_present(SERVER_ID, None)
        .await
        .expect("rejoin");
    for scope in [TICKETS, patches] {
        assert_eq!(refreshed(&gate, scope).await, Ok(GuildState::Active));
    }
}

#[tokio::test]
async fn a_database_with_another_home_closes_foreign_servers_only() {
    let (db, _installs, _) = active_server().await;
    let gate = ready_gate(db.clone(), OTHER);
    gate.refresh().await.expect("refresh");
    assert_home_open(&gate, OTHER);
    for guild in [SERVER, HOME] {
        assert_eq!(gate.check(guild, TICKETS), Err(Denied::StoreUnavailable));
    }
}

async fn until(gate: &GuildGate, scope: Scope, wanted: Result<GuildState, Denied>) {
    for _ in 0..200 {
        if gate.check(SERVER, scope).map(|context| context.state) == wanted {
            return;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    panic!("gate did not reach {wanted:?}");
}

#[tokio::test]
async fn a_running_gate_follows_notices_and_heals_after_a_lost_listener() {
    let (db, installs, gate) = active_server().await;
    let pool = PgPool::connect_with((*db.connect_options()).clone())
        .await
        .expect("listener pool");
    let cache = SettingsCache::new(pool);
    gate.start(cache.clone()).await;
    assert!(gate.check(SERVER, TICKETS).is_ok());
    for _ in 0..200 {
        if cache.is_listening() {
            break;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    switch(&db, SERVER_ID, FeatureKey::Tickets, false).await;
    until(&gate, TICKETS, Err(Denied::SwitchedOff)).await;
    switch(&db, SERVER_ID, FeatureKey::Tickets, true).await;
    until(&gate, TICKETS, Ok(GuildState::Active)).await;
    installs.mark_unavailable(SERVER_ID).await.expect("outage");
    until(&gate, TICKETS, Err(Denied::Outage)).await;
    installs.clear_unavailable(SERVER_ID).await.expect("back");
    until(&gate, TICKETS, Ok(GuildState::Active)).await;
    foreign_enabled(&db, false).await;
    until(&gate, TICKETS, Err(Denied::ForeignDisabled)).await;
    run(
        &db,
        "UPDATE guild_config.multi_server SET foreign_enabled = TRUE",
    )
    .await;
    assert_eq!(gate.check(SERVER, TICKETS), Err(Denied::ForeignDisabled));
    run(
        &db,
        "SELECT pg_terminate_backend(pid) FROM pg_stat_activity \
         WHERE datname = current_database() AND query ILIKE 'LISTEN%'",
    )
    .await;
    until(&gate, TICKETS, Ok(GuildState::Active)).await;
}

#[tokio::test]
async fn a_switched_on_feature_stays_closed_abroad_until_it_works_per_server() {
    let (db, _installs, converted) = active_server().await;
    for feature in [FeatureKey::ActivityStats, FeatureKey::MissYou] {
        switch(&db, SERVER_ID, feature, true).await;
    }
    converted.refresh().await.expect("refresh");
    let live = GuildGate::new(db.clone(), HOME, None);
    live.refresh().await.expect("refresh");
    for feature in [
        FeatureKey::Tickets,
        FeatureKey::ActivityStats,
        FeatureKey::MissYou,
    ] {
        let scope = Scope::Feature(feature);
        assert!(converted.check(SERVER, scope).is_ok(), "{feature}");
        assert_eq!(
            live.check(SERVER, scope).map(|context| context.guild_id),
            Err(Denied::SchemaNotReady),
            "{feature}"
        );
        assert_eq!(
            live.check_current(SERVER, scope)
                .await
                .map(|context| context.guild_id),
            Err(Denied::SchemaNotReady),
            "{feature}"
        );
        assert_eq!(live.guilds_with(feature).len(), 1, "{feature}");
    }
    assert!(live.check(SERVER, Scope::AlwaysOn).is_ok());
    assert_home_open(&live, HOME);
}
