use dl_central_db::{test_pool, TestDb};
use dl_core::feature_key::FeatureKey;
use dl_guild_settings::installs::{Install, InstallService};
use dl_guild_settings::store::{self, Editor, Patch, Source};
use dl_guild_settings::{basics, multi_server, StoreError};

const GUILD: i64 = 111;

async fn service() -> (TestDb, InstallService) {
    let db = test_pool().await.expect("test database");
    let service = InstallService::new(db.clone());
    (db, service)
}

async fn row(service: &InstallService, guild: i64) -> Install {
    service.load(guild).await.expect("load").expect("row")
}

async fn home(db: &TestDb) -> i64 {
    sqlx::query_scalar("SELECT core.home_guild_id()")
        .fetch_one(&**db)
        .await
        .expect("home")
}

async fn feature_rows(db: &TestDb, guild: i64) -> Vec<(String, bool, i64)> {
    sqlx::query_as(
        "SELECT feature, enabled, revision FROM guild_config.feature \
         WHERE guild_id = $1 ORDER BY feature",
    )
    .bind(guild)
    .fetch_all(&**db)
    .await
    .expect("feature rows")
}

async fn age_removal(db: &TestDb, hours: i32) {
    sqlx::query(
        "UPDATE core.guild_installs SET removed_at = now() - make_interval(hours => $2), \
         delete_after = now() - make_interval(hours => $2) + interval '720 hours' \
         WHERE guild_id = $1",
    )
    .bind(GUILD)
    .bind(hours)
    .execute(&**db)
    .await
    .expect("age removal");
}

#[tokio::test]
async fn callback_and_join_work_in_both_orders() {
    let (db, service) = service().await;
    service.observe_present(GUILD, Some(1)).await.expect("join");
    service.complete_oauth(GUILD, 5).await.expect("callback");
    service.complete_oauth(GUILD, 6).await.expect("second");
    let join_first = row(&service, GUILD).await;
    assert_eq!(join_first.installed_by, Some(5));
    assert_eq!(join_first.owner_id, Some(1));
    assert_eq!(join_first.status, "pending_setup");
    service.complete_oauth(222, 5).await.expect("callback");
    service.observe_present(222, Some(1)).await.expect("join");
    let callback_first = row(&service, 222).await;
    assert_eq!(callback_first.installed_by, Some(5));
    assert_eq!(callback_first.owner_id, Some(1));
    let rows = feature_rows(&db, GUILD).await;
    assert_eq!(rows, feature_rows(&db, 222).await);
    let expected = FeatureKey::ALL
        .iter()
        .filter(|f| f.has_feature_row())
        .count();
    assert_eq!(rows.len(), expected);
    let on: Vec<&str> = rows
        .iter()
        .filter(|row| row.1)
        .map(|row| row.0.as_str())
        .collect();
    assert_eq!(on, ["moderation", "moderation_ai"]);
}

#[tokio::test]
async fn default_rows_are_created_once_and_never_over_a_changed_one() {
    let (db, service) = service().await;
    service.observe_present(GUILD, None).await.expect("join");
    store::update(
        &db,
        GUILD,
        FeatureKey::Moderation,
        0,
        Patch {
            enabled: Some(false),
            ..Patch::default()
        },
        Editor {
            actor_id: None,
            source: Source::Command,
        },
    )
    .await
    .expect("switch off");
    let before = feature_rows(&db, GUILD).await;
    service.observe_present(GUILD, None).await.expect("again");
    service.observe_removed(GUILD).await.expect("removed");
    service
        .observe_present(GUILD, None)
        .await
        .expect("returned");
    assert_eq!(feature_rows(&db, GUILD).await, before);
}

#[tokio::test]
async fn removal_keeps_thirty_days_and_a_repeat_changes_nothing() {
    let (db, service) = service().await;
    service.complete_oauth(GUILD, 5).await.expect("callback");
    service.setup_complete(GUILD, 5).await.expect("setup");
    let settings = basics::load(&db, GUILD)
        .await
        .expect("basics")
        .expect("row");
    assert!(settings.setup_completed_at.is_some());
    service.request_deletion(GUILD, 5).await.expect("request");
    service.observe_removed(GUILD).await.expect("removed");
    let removed = row(&service, GUILD).await;
    assert_eq!(removed.status, "removed");
    assert_eq!(removed.previous_status.as_deref(), Some("active"));
    let kept = removed
        .delete_after
        .zip(removed.removed_at)
        .map(|(after, at)| (after - at).num_hours());
    assert_eq!(kept, Some(720));
    service.observe_removed(GUILD).await.expect("repeat");
    assert_eq!(row(&service, GUILD).await, removed);
    age_removal(&db, 719).await;
    service
        .observe_present(GUILD, Some(1))
        .await
        .expect("return");
    let returned = row(&service, GUILD).await;
    assert_eq!(returned.status, "active");
    assert_eq!(returned.installed_by, None);
    assert!(returned.removed_at.is_none() && returned.delete_after.is_none());
    assert!(returned.previous_status.is_none() && returned.deletion_requested_at.is_none());
    service
        .complete_oauth(GUILD, 9)
        .await
        .expect("new installer");
    assert_eq!(row(&service, GUILD).await.installed_by, Some(9));
}

#[tokio::test]
async fn a_return_after_the_period_restores_as_long_as_no_deletion_started() {
    let (db, service) = service().await;
    service.complete_oauth(GUILD, 5).await.expect("callback");
    service.setup_complete(GUILD, 5).await.expect("setup");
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
            actor_id: Some(5),
            source: Source::Dashboard,
        },
    )
    .await
    .expect("setting");
    let rows = feature_rows(&db, GUILD).await;
    service.request_deletion(GUILD, 5).await.expect("request");
    service.observe_removed(GUILD).await.expect("removed");
    age_removal(&db, 721).await;
    service
        .observe_present(GUILD, Some(1))
        .await
        .expect("return");
    let returned = row(&service, GUILD).await;
    assert_eq!(returned.status, "active");
    assert!(returned.removed_at.is_none() && returned.delete_after.is_none());
    assert!(returned.deletion_requested_at.is_none() && returned.deletion_requested_by.is_none());
    assert_eq!(feature_rows(&db, GUILD).await, rows);
}

#[tokio::test]
async fn a_running_deletion_is_never_undone_and_a_fresh_start_follows_it() {
    let (db, service) = service().await;
    service.complete_oauth(GUILD, 5).await.expect("callback");
    service.observe_removed(GUILD).await.expect("removed");
    sqlx::query("UPDATE core.guild_installs SET status = 'deleting' WHERE guild_id = $1")
        .bind(GUILD)
        .execute(&*db)
        .await
        .expect("deleting");
    let deleting = row(&service, GUILD).await;
    service.observe_present(GUILD, Some(2)).await.expect("join");
    service.complete_oauth(GUILD, 6).await.expect("callback");
    assert_eq!(row(&service, GUILD).await, deleting);
    for statement in [
        "DELETE FROM guild_config.feature WHERE guild_id = $1",
        "DELETE FROM core.guild_installs WHERE guild_id = $1",
    ] {
        sqlx::query(statement)
            .bind(GUILD)
            .execute(&*db)
            .await
            .expect("purge");
    }
    service.observe_present(GUILD, Some(2)).await.expect("join");
    assert_eq!(row(&service, GUILD).await.status, "pending_setup");
    let expected = FeatureKey::ALL
        .iter()
        .filter(|f| f.has_feature_row())
        .count();
    assert_eq!(feature_rows(&db, GUILD).await.len(), expected);
}

#[tokio::test]
async fn an_outage_is_not_a_removal() {
    let (_db, service) = service().await;
    service.observe_present(GUILD, None).await.expect("join");
    service.mark_unavailable(GUILD).await.expect("outage");
    let first = row(&service, GUILD).await.unavailable_since;
    assert!(first.is_some());
    service.mark_unavailable(GUILD).await.expect("still out");
    let still = row(&service, GUILD).await;
    assert_eq!(still.unavailable_since, first);
    assert_eq!(still.status, "pending_setup");
    service.complete_oauth(GUILD, 5).await.expect("callback");
    assert_eq!(row(&service, GUILD).await.unavailable_since, first);
    service.observe_present(GUILD, None).await.expect("back");
    assert!(row(&service, GUILD).await.unavailable_since.is_none());
    service.mark_unavailable(GUILD).await.expect("outage");
    service.clear_unavailable(GUILD).await.expect("clear");
    assert!(row(&service, GUILD).await.unavailable_since.is_none());
}

#[tokio::test]
async fn home_stays_active_and_keeps_its_row() {
    let (db, service) = service().await;
    let home = home(&db).await;
    assert!(matches!(
        service.observe_removed(home).await,
        Err(StoreError::HomeProtected)
    ));
    assert!(matches!(
        service.request_deletion(home, 5).await,
        Err(StoreError::HomeProtected)
    ));
    service.observe_present(home, Some(1)).await.expect("join");
    service.complete_oauth(home, 5).await.expect("callback");
    service.setup_complete(home, 5).await.expect("setup");
    let install = row(&service, home).await;
    assert_eq!(install.status, "active");
    assert!(install.is_home);
    assert!(feature_rows(&db, home).await.is_empty());
}

#[tokio::test]
async fn owner_switches_keep_the_first_time() {
    let (_db, service) = service().await;
    service.observe_present(GUILD, None).await.expect("join");
    let paused = service
        .set_owner_paused(GUILD, true, Some("test"))
        .await
        .expect("pause");
    let again = service
        .set_owner_paused(GUILD, true, Some("still"))
        .await
        .expect("pause");
    assert_eq!(paused.owner_paused_at, again.owner_paused_at);
    let resumed = service
        .set_owner_paused(GUILD, false, None)
        .await
        .expect("resume");
    assert!(resumed.owner_paused_at.is_none() && resumed.owner_pause_reason.is_none());
    let stopped = service
        .set_owner_stopped(GUILD, true, None)
        .await
        .expect("stop");
    assert!(stopped.owner_stopped_at.is_some());
    assert!(matches!(
        service.set_owner_stopped(999, true, None).await,
        Err(StoreError::NotFound)
    ));
}

async fn pending_work(db: &TestDb, guild: i64, sender: &str, key: &str) {
    sqlx::query(
        "INSERT INTO patchnotes.guild_settings (guild_id, enabled, sender, channel_id) \
         VALUES ($1, TRUE, $2, 9)",
    )
    .bind(guild)
    .bind(sender)
    .execute(&**db)
    .await
    .expect("patch notes row");
    sqlx::query(
        "INSERT INTO bot.action_outbox \
         (action_type, user_id, guild_id, anchor, idempotency_key, status) \
         VALUES ('nudge', 1, $1, 'a', $2 || '-pending', 'pending'), \
                ('nudge', 1, $1, 'a', $2 || '-sent', 'sent')",
    )
    .bind(guild)
    .bind(key)
    .execute(&**db)
    .await
    .expect("outbox rows");
}

async fn work(db: &TestDb, guild: i64) -> (bool, Vec<(String, Option<String>)>) {
    let patches: bool =
        sqlx::query_scalar("SELECT enabled FROM patchnotes.guild_settings WHERE guild_id = $1")
            .bind(guild)
            .fetch_one(&**db)
            .await
            .expect("patch notes row");
    let outbox = sqlx::query_as(
        "SELECT status, suppress_reason FROM bot.action_outbox WHERE guild_id = $1 ORDER BY id",
    )
    .bind(guild)
    .fetch_all(&**db)
    .await
    .expect("outbox rows");
    (patches, outbox)
}

#[tokio::test]
async fn a_removal_closes_the_waiting_work_of_that_server_only() {
    let (db, service) = service().await;
    for guild in [GUILD, 222, 333] {
        service.observe_present(guild, None).await.expect("join");
    }
    pending_work(&db, GUILD, "master_bot", "first").await;
    pending_work(&db, 222, "master_bot", "second").await;
    pending_work(&db, 333, "patchnotes_bot", "third").await;
    service.observe_removed(GUILD).await.expect("removed");
    service.observe_removed(333).await.expect("removed");
    let sent = ("sent".to_owned(), None);
    let pending = ("pending".to_owned(), None);
    let closed = ("suppressed".to_owned(), Some("guild_removed".to_owned()));
    assert_eq!(
        work(&db, GUILD).await,
        (true, vec![closed.clone(), sent.clone()])
    );
    assert_eq!(work(&db, 222).await, (true, vec![pending, sent.clone()]));
    assert_eq!(
        work(&db, 333).await,
        (true, vec![closed.clone(), sent.clone()])
    );
    service.observe_present(GUILD, None).await.expect("return");
    assert_eq!(work(&db, GUILD).await, (true, vec![closed, sent]));
}

const ERASED: i64 = 777;
const OPTED_OUT: i64 = 888;
const VISIBLE: i64 = 999;

async fn privacy(db: &TestDb, person: i64, erased: bool) {
    sqlx::query(
        "INSERT INTO core.user_privacy (user_id, opted_out, deleted_at, updated_at) \
         VALUES ($1, TRUE, CASE WHEN $2 THEN now() END, now())",
    )
    .bind(person)
    .bind(erased)
    .execute(&**db)
    .await
    .expect("privacy row");
}

async fn people(service: &InstallService, guild: i64) -> [Option<i64>; 3] {
    let install = row(service, guild).await;
    [
        install.owner_id,
        install.installed_by,
        install.deletion_requested_by,
    ]
}

#[tokio::test]
async fn an_erased_owner_is_not_stored_again_on_the_next_arrival() {
    let (db, service) = service().await;
    service
        .observe_present(GUILD, Some(ERASED))
        .await
        .expect("join");
    assert_eq!(row(&service, GUILD).await.owner_id, Some(ERASED));
    privacy(&db, ERASED, true).await;
    sqlx::query("UPDATE core.guild_installs SET owner_id = NULL WHERE guild_id = $1")
        .bind(GUILD)
        .execute(&*db)
        .await
        .expect("erasure");
    service
        .observe_present(GUILD, Some(ERASED))
        .await
        .expect("ready");
    assert_eq!(row(&service, GUILD).await.owner_id, None);
    service.observe_removed(GUILD).await.expect("removed");
    service
        .observe_present(GUILD, Some(ERASED))
        .await
        .expect("return");
    assert_eq!(row(&service, GUILD).await.owner_id, None);
    service
        .observe_present(GUILD, Some(VISIBLE))
        .await
        .expect("new owner");
    service
        .observe_present(GUILD, None)
        .await
        .expect("uncached");
    assert_eq!(row(&service, GUILD).await.owner_id, Some(VISIBLE));
    service
        .observe_present(GUILD, Some(ERASED))
        .await
        .expect("handed over");
    assert_eq!(row(&service, GUILD).await.owner_id, None);
}

#[tokio::test]
async fn a_hidden_person_acts_but_is_stored_nowhere() {
    let (db, service) = service().await;
    privacy(&db, ERASED, true).await;
    privacy(&db, OPTED_OUT, false).await;
    for (guild, person, stored) in [
        (GUILD, ERASED, None),
        (222, OPTED_OUT, None),
        (333, VISIBLE, Some(VISIBLE)),
    ] {
        service
            .observe_present(guild, Some(person))
            .await
            .expect("join");
        service
            .complete_oauth(guild, person)
            .await
            .expect("callback");
        let active = service.setup_complete(guild, person).await.expect("setup");
        assert_eq!(active.status, "active");
        let by: Option<i64> =
            sqlx::query_scalar("SELECT updated_by FROM core.guild_settings WHERE guild_id = $1")
                .bind(guild)
                .fetch_one(&*db)
                .await
                .expect("setup editor");
        assert_eq!(by, stored);
        let editor = Editor {
            actor_id: Some(person),
            source: Source::Dashboard,
        };
        let revision = basics::load(&db, guild)
            .await
            .expect("basics")
            .expect("basics row")
            .revision;
        let patch = basics::BasicsPatch {
            community_name: Some(Some("Probe".into())),
            ..basics::BasicsPatch::default()
        };
        basics::update(&db, guild, revision, &patch, editor)
            .await
            .expect("basics update");
        let switch = store::switch(&db, guild, FeatureKey::Tickets)
            .await
            .expect("switch")
            .expect("feature row");
        let on = Patch {
            enabled: Some(true),
            ..Patch::default()
        };
        store::update(&db, guild, FeatureKey::Tickets, switch.revision, on, editor)
            .await
            .expect("feature update");
        let deletion = service
            .request_deletion(guild, person)
            .await
            .expect("deletion wish");
        assert!(deletion.deletion_requested_at.is_some());
        assert_eq!(people(&service, guild).await, [stored; 3]);
        for sql in [
            "SELECT updated_by FROM core.guild_settings WHERE guild_id = $1",
            "SELECT updated_by FROM guild_config.feature \
             WHERE guild_id = $1 AND feature = 'tickets'",
        ] {
            let by: Option<i64> = sqlx::query_scalar(sql)
                .bind(guild)
                .fetch_one(&*db)
                .await
                .expect("editor");
            assert_eq!(by, stored, "{sql}");
        }
        let actors: Vec<Option<i64>> = sqlx::query_scalar(
            "SELECT DISTINCT actor_id FROM guild_config.change_log WHERE guild_id = $1",
        )
        .bind(guild)
        .fetch_all(&*db)
        .await
        .expect("change log");
        assert_eq!(actors, [stored]);
    }
    for (person, stored, on) in [(ERASED, None, true), (VISIBLE, Some(VISIBLE), false)] {
        let revision = multi_server::row(&*db)
            .await
            .expect("multi server")
            .expect("row")
            .revision;
        let change = multi_server::Change {
            foreign_enabled: Some(on),
            ..multi_server::Change::default()
        };
        multi_server::update(
            &db,
            revision,
            &change,
            Some(person),
            multi_server::OwnerSource::AdminTool,
        )
        .await
        .expect("multi server update");
        let by: (Option<i64>, Option<i64>) = sqlx::query_as(
            "SELECT m.updated_by, l.actor_id FROM guild_config.multi_server m, \
             guild_config.owner_change_log l ORDER BY l.id DESC LIMIT 1",
        )
        .fetch_one(&*db)
        .await
        .expect("operator editor");
        assert_eq!(by, (stored, stored));
    }
}
