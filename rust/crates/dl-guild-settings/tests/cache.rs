use std::time::Duration;

use dl_central_db::{test_pool, TestDb};
use dl_core::feature_key::FeatureKey;
use dl_guild_settings::cache::SettingsCache;
use dl_guild_settings::installs::InstallService;
use dl_guild_settings::multi_server::{self, Change, OwnerSource, Stoppable};
use dl_guild_settings::store::{self, Editor, Patch, Source};
use sqlx::PgPool;

const GUILD: i64 = 111;

async fn listening(cache: &SettingsCache) {
    for _ in 0..200 {
        if cache.is_listening() {
            return;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    panic!("listener did not start");
}

async fn enabled(cache: &SettingsCache) -> (bool, bool) {
    let switch = cache
        .switch(GUILD, FeatureKey::Tickets)
        .await
        .expect("switch")
        .expect("row");
    let settings = cache
        .settings(GUILD, FeatureKey::Tickets)
        .await
        .expect("settings")
        .expect("row");
    (switch.enabled, settings.enabled)
}

async fn until_enabled(cache: &SettingsCache, wanted: bool) {
    for _ in 0..200 {
        if enabled(cache).await == (wanted, wanted) {
            return;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    panic!("change did not arrive");
}

async fn reader(db: &TestDb) -> (SettingsCache, PgPool) {
    let pool = PgPool::connect_with((*db.connect_options()).clone())
        .await
        .expect("second pool");
    let cache = SettingsCache::new(pool.clone());
    cache.spawn_listener();
    listening(&cache).await;
    (cache, pool)
}

#[tokio::test]
async fn a_change_reaches_a_second_process_through_notify_and_after_a_lost_listener() {
    let db = test_pool().await.expect("test database");
    InstallService::new(db.clone())
        .observe_present(GUILD, None)
        .await
        .expect("install");
    let (cache, _pool) = reader(&db).await;
    assert_eq!(enabled(&cache).await, (false, false));
    store::update(
        &db,
        GUILD,
        FeatureKey::Tickets,
        0,
        Patch {
            enabled: Some(true),
            ..Patch::default()
        },
        Editor {
            actor_id: None,
            source: Source::Command,
        },
    )
    .await
    .expect("update");
    until_enabled(&cache, true).await;
    sqlx::query(
        "UPDATE guild_config.feature SET enabled = false \
         WHERE guild_id = $1 AND feature = 'tickets'",
    )
    .bind(GUILD)
    .execute(&*db)
    .await
    .expect("silent change");
    assert_eq!(enabled(&cache).await, (true, true));
    let ended: Vec<bool> = sqlx::query_scalar(
        "SELECT pg_terminate_backend(pid) FROM pg_stat_activity \
         WHERE datname = current_database() AND pid <> pg_backend_pid() AND query LIKE 'LISTEN%'",
    )
    .fetch_all(&*db)
    .await
    .expect("terminate");
    assert_eq!(ended, [true]);
    until_enabled(&cache, false).await;
    listening(&cache).await;
    assert_eq!(enabled(&cache).await, (false, false));
    assert!(cache.last_read_switch(GUILD, FeatureKey::Tickets).is_some());
}

#[tokio::test]
async fn multi_server_reads_as_off_when_missing_or_unreadable() {
    let db = test_pool().await.expect("test database");
    let (cache, _pool) = reader(&db).await;
    assert!(!cache.multi_server().await.foreign_enabled);
    let change = Change {
        foreign_enabled: Some(true),
        stop: vec![Stoppable::ClipStudioPublish],
        ..Change::default()
    };
    let saved = multi_server::update(&db, 0, &change, None, OwnerSource::AdminTool)
        .await
        .expect("update");
    for _ in 0..200 {
        if cache.multi_server().await.foreign_enabled {
            break;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    let on = cache.multi_server().await;
    assert!(on.allows(Stoppable::Feature(FeatureKey::Brain)));
    assert!(!on.allows(Stoppable::ClipStudioPublish));
    assert!(
        multi_server::update(&db, 0, &change, None, OwnerSource::AdminTool)
            .await
            .is_err()
    );
    let typo = Change {
        resume: vec!["brian".to_owned()],
        ..Change::default()
    };
    assert!(
        multi_server::update(&db, saved.revision, &typo, None, OwnerSource::AdminTool)
            .await
            .is_err()
    );
    sqlx::query("UPDATE guild_config.multi_server SET stopped_features = '{nope}'")
        .execute(&*db)
        .await
        .expect("unknown entry");
    assert!(!multi_server::current(&db).await.foreign_enabled);
    let fixed = Change {
        resume: vec!["nope".to_owned()],
        ..Change::default()
    };
    multi_server::update(&db, saved.revision, &fixed, None, OwnerSource::AdminTool)
        .await
        .expect("resume");
    assert!(multi_server::current(&db).await.foreign_enabled);
    sqlx::query("DELETE FROM guild_config.multi_server")
        .execute(&*db)
        .await
        .expect("delete row");
    assert!(!multi_server::current(&db).await.foreign_enabled);
    sqlx::query("DROP TABLE guild_config.multi_server")
        .execute(&*db)
        .await
        .expect("drop");
    assert!(!multi_server::current(&db).await.foreign_enabled);
}
