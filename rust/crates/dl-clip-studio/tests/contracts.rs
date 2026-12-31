use chrono::{DateTime, Duration, Utc};
use dl_central_db::testing::{test_pool, TestDb};
use dl_clip_studio::model::{ClipState, MediaFacts, NewClip, Rejection, SettingsPatch, SourceKind};
use dl_clip_studio::retention::Plan;
use dl_clip_studio::store::clips::Decision;
use dl_clip_studio::store::{audit, clips, projects, publications, retention, settings};
use dl_clip_studio::{consent, export, privacy, voting, Error};
use sqlx::PgPool;
use std::io::Read;

const GUILD: i64 = 1289721245281292288;
const OWNER: i64 = 1;

fn init_keys() {
    let _ =
        dl_central_db::dm_optout::initialize_suppression_keys(&format!("1;1:{}", "11".repeat(32)));
}

async fn db() -> TestDb {
    init_keys();
    let db = test_pool()
        .await
        .expect("scratch database from CENTRAL_TEST_DSN");
    settings::ensure(db.pool(), GUILD).await.expect("settings");
    db
}

async fn ready_clip(pool: &PgPool, creator: i64, name: &str, media_path: &str) -> i64 {
    let license = settings::load(pool, GUILD)
        .await
        .expect("settings")
        .and_then(|s| s.license_version)
        .expect("seeded license");
    let grant = consent::grant_manual(pool, creator, &license)
        .await
        .expect("consent");
    let id = clips::insert(
        pool,
        &NewClip {
            guild_id: GUILD,
            source_kind: SourceKind::File,
            source_url: None,
            external_id: Some(format!(
                "{creator}-{}",
                name.replace(|c: char| !c.is_ascii_alphanumeric(), "_")
            )),
            creator_discord_id: Some(creator),
            broadcaster_id: None,
            credit_name: name.into(),
            credit_hidden: false,
            profile_url: Some(format!("https://example.org/{name}")),
            consent_id: grant.id,
            source_created_at: None,
        },
    )
    .await
    .expect("clip insert");
    let facts = MediaFacts {
        width: 1920,
        height: 1080,
        duration_ms: 12_300,
        sha256: [u8::try_from(id % 200).expect("byte"); 32],
        media_path: media_path.into(),
    };
    clips::set_media(pool, id, 1, &facts, ClipState::Ready)
        .await
        .expect("media");
    id
}

async fn public_video(pool: &PgPool, clip_ids: &[i64], public_at: DateTime<Utc>) -> i64 {
    let project = projects::create(pool, GUILD, "Woche 1", Some("Die besten Clips"), OWNER)
        .await
        .expect("project");
    let project = projects::set_items(pool, project.id, project.revision, clip_ids)
        .await
        .expect("items");
    let project = projects::complete(pool, project.id, project.revision, OWNER)
        .await
        .expect("complete");
    let publication =
        publications::create(pool, project.id, project.revision, "final/1.mp4", OWNER)
            .await
            .expect("publication");
    let publication = publications::set_uploaded(pool, publication.id, publication.revision, "yt1")
        .await
        .expect("uploaded");
    let publication = publications::schedule(pool, publication.id, publication.revision, public_at)
        .await
        .expect("scheduled");
    let publication = publications::begin_public(pool, publication.id, publication.revision)
        .await
        .expect("going public");
    publications::mark_public(pool, publication.id, public_at)
        .await
        .expect("public")
        .id
}

#[tokio::test]
#[ignore = "needs CENTRAL_TEST_DSN scratch database"]
async fn voting_contract() {
    let db = db().await;
    let pool = db.pool();
    let a = ready_clip(pool, 101, "anna", "1.mp4").await;
    let b = ready_clip(pool, 102, "ben", "2.mp4").await;
    let public_at = Utc::now() - Duration::days(1);
    let video = public_video(pool, &[a, b], public_at).await;
    let now = Utc::now();

    assert!(voting::tally_for(pool, video, 101)
        .await
        .expect("tally")
        .is_none());
    voting::cast(pool, video, 101, a, now)
        .await
        .expect("own clip vote");
    voting::cast(pool, video, 101, b, now)
        .await
        .expect("changed vote");
    voting::cast(pool, video, 103, b, now).await.expect("vote");
    let tally = voting::tally_for(pool, video, 101)
        .await
        .expect("tally")
        .expect("visible after own vote");
    assert_eq!(tally.my_clip_id, b);
    assert_eq!(tally.top.len(), 1);
    assert_eq!((tally.top[0].clip_id, tally.top[0].votes), (b, 2));
    assert!(voting::tally_for(pool, video, 104)
        .await
        .expect("tally")
        .is_none());

    let closed = public_at + Duration::days(voting::VOTE_DAYS);
    assert!(matches!(
        voting::cast(pool, video, 105, a, closed).await,
        Err(Error::VotingClosed)
    ));
    assert!(
        voting::cast(pool, video, 105, a, closed - Duration::seconds(1))
            .await
            .is_ok()
    );
    assert_eq!(
        voting::due_results(pool, closed).await.expect("due"),
        vec![video]
    );
    assert!(voting::due_results(pool, now)
        .await
        .expect("due")
        .is_empty());
}

#[tokio::test]
#[ignore = "needs CENTRAL_TEST_DSN scratch database"]
async fn cas_conflict_contract() {
    let db = db().await;
    let pool = db.pool();
    let current = settings::load(pool, GUILD)
        .await
        .expect("load")
        .expect("row");
    let patch = SettingsPatch {
        community_name: Some("DDC".into()),
        license_version: current.license_version.clone(),
        ..SettingsPatch::default()
    };
    let updated = settings::update(pool, GUILD, current.revision, &patch, OWNER)
        .await
        .expect("first write");
    assert_eq!(updated.revision, current.revision + 1);
    assert!(matches!(
        settings::update(pool, GUILD, current.revision, &patch, OWNER).await,
        Err(Error::Conflict)
    ));
    let clip = ready_clip(pool, 201, "cara", "3.mp4").await;
    assert!(matches!(
        clips::update_notes(pool, clip, 1, Some("stale"), &[]).await,
        Err(Error::Conflict)
    ));
    assert!(matches!(
        clips::update_notes(pool, i64::MAX, 1, None, &[]).await,
        Err(Error::NotFound)
    ));
}

#[tokio::test]
#[ignore = "needs CENTRAL_TEST_DSN scratch database"]
async fn completion_refuses_a_blocked_clip_contract() {
    let db = db().await;
    let pool = db.pool();
    let a = ready_clip(pool, 101, "anna", "1.mp4").await;
    let b = ready_clip(pool, 102, "ben", "2.mp4").await;
    let project = projects::create(pool, GUILD, "Woche 2", None, OWNER)
        .await
        .expect("project");
    let project = projects::set_items(pool, project.id, project.revision, &[a, b])
        .await
        .expect("items");
    reject(pool, b, "Ton fehlt").await;

    assert!(matches!(
        projects::complete(pool, project.id, project.revision, OWNER).await,
        Err(Error::Unusable(ids)) if ids == vec![b]
    ));
    let (stored, _) = projects::get(pool, project.id).await.expect("project");
    assert_eq!(stored.state, "open");
    assert_eq!(stored.revision, project.revision);
}

#[tokio::test]
#[ignore = "needs CENTRAL_TEST_DSN scratch database"]
async fn blocked_clips_can_be_moved_and_removed_one_by_one_contract() {
    let db = db().await;
    let pool = db.pool();
    let a = ready_clip(pool, 101, "anna", "1.mp4").await;
    let b = ready_clip(pool, 102, "ben", "2.mp4").await;
    let c = ready_clip(pool, 103, "cara", "3.mp4").await;
    let d = ready_clip(pool, 104, "dora", "4.mp4").await;
    let e = ready_clip(pool, 105, "emil", "5.mp4").await;
    let project = projects::create(pool, GUILD, "Woche 3", None, OWNER)
        .await
        .expect("project");
    let mut project = projects::set_items(pool, project.id, project.revision, &[a, b, c])
        .await
        .expect("items");
    for blocked in [a, b, c, e] {
        reject(pool, blocked, "Ton fehlt").await;
    }

    for wanted in [vec![c, b, a], vec![c, b, a, d]] {
        project = projects::set_items(pool, project.id, project.revision, &wanted)
            .await
            .expect("reorder or add a usable clip");
    }
    for refused in [e, i64::MAX] {
        assert!(matches!(
            projects::set_items(pool, project.id, project.revision, &[c, b, a, d, refused]).await,
            Err(Error::Unusable(ids)) if ids == vec![refused]
        ));
    }
    assert!(matches!(
        projects::set_items(pool, project.id, project.revision - 1, &[c]).await,
        Err(Error::Conflict)
    ));
    assert!(matches!(
        projects::complete(pool, project.id, project.revision, OWNER).await,
        Err(Error::Unusable(ids)) if ids == vec![c, b, a]
    ));
    assert!(matches!(
        projects::load_export(pool, project.id).await,
        Err(Error::Unusable(ids)) if ids == vec![c, b, a]
    ));
    for wanted in [vec![b, a, d], vec![a, d], vec![d], vec![]] {
        project = projects::set_items(pool, project.id, project.revision, &wanted)
            .await
            .expect("remove one blocked clip");
    }
    assert!(matches!(
        projects::set_items(pool, project.id, project.revision, &[a]).await,
        Err(Error::Unusable(ids)) if ids == vec![a]
    ));
}

#[tokio::test]
#[ignore = "needs CENTRAL_TEST_DSN scratch database"]
async fn a_completed_project_with_two_blocked_clips_can_be_cleared_after_reopening_contract() {
    let db = db().await;
    let pool = db.pool();
    let a = ready_clip(pool, 101, "anna", "1.mp4").await;
    let b = ready_clip(pool, 102, "ben", "2.mp4").await;
    let project = projects::create(pool, GUILD, "Woche 4", None, OWNER)
        .await
        .expect("project");
    let project = projects::set_items(pool, project.id, project.revision, &[a, b])
        .await
        .expect("items");
    let project = projects::complete(pool, project.id, project.revision, OWNER)
        .await
        .expect("complete");
    reject(pool, a, "Ton fehlt").await;
    reject(pool, b, "Ton fehlt").await;

    assert!(matches!(
        publications::create(pool, project.id, project.revision, "final/1.mp4", OWNER).await,
        Err(Error::Unusable(ids)) if ids == vec![a, b]
    ));
    assert!(matches!(
        projects::set_items(pool, project.id, project.revision, &[b]).await,
        Err(Error::Conflict)
    ));
    let project = projects::reopen(pool, project.id, project.revision, OWNER)
        .await
        .expect("reopen");
    let project = projects::set_items(pool, project.id, project.revision, &[b])
        .await
        .expect("remove first");
    projects::set_items(pool, project.id, project.revision, &[])
        .await
        .expect("remove last");
}

#[tokio::test]
#[ignore = "needs CENTRAL_TEST_DSN scratch database"]
async fn export_layout_contract() {
    let db = db().await;
    let pool = db.pool();
    let media = tempfile::tempdir().expect("tempdir");
    std::fs::write(media.path().join("3011.mp4"), b"first-clip").expect("write");
    std::fs::write(media.path().join("3021.MOV"), b"second-clip").expect("write");
    let logo = media.path().join("logo.png");
    std::fs::write(&logo, b"png").expect("write");
    let one = ready_clip(pool, 301, "Jörg Müller", "3011.mp4").await;
    let two = ready_clip(pool, 302, "x", "3021.MOV").await;
    let project = projects::create(pool, GUILD, "Export", None, OWNER)
        .await
        .expect("project");
    projects::set_items(pool, project.id, project.revision, &[two, one])
        .await
        .expect("items");
    let bundle = projects::load_export(pool, project.id)
        .await
        .expect("bundle");

    let mut out = Vec::new();
    export::write_zip(&mut out, &bundle, media.path().to_path_buf(), Some(logo))
        .await
        .expect("zip");
    let mut archive = zip::ZipArchive::new(std::io::Cursor::new(out)).expect("archive");
    let names: Vec<String> = archive
        .file_names()
        .map(|name| name.expect("entry name").to_string())
        .collect();
    assert_eq!(
        names,
        vec![
            "clips/001_x.mov",
            "clips/002_joerg-mueller.mp4",
            "credits.csv",
            "manifest.json",
            "schnittnotizen.txt",
            "beschreibungsvorlage.txt",
            "branding/pitch.txt",
            "branding/logo.png",
            "checkliste.txt",
        ]
    );
    let mut first = String::new();
    archive
        .by_name("clips/002_joerg-mueller.mp4")
        .expect("clip")
        .read_to_string(&mut first)
        .expect("read");
    assert_eq!(first, "first-clip");
    let mut credits = String::new();
    archive
        .by_name("credits.csv")
        .expect("credits")
        .read_to_string(&mut credits)
        .expect("read");
    assert_eq!(credits.lines().count(), 3);
    assert!(credits.contains("Jörg Müller,https://example.org/Jörg Müller,file,,ddc-v1,"));
}

#[tokio::test]
#[ignore = "needs CENTRAL_TEST_DSN scratch database"]
async fn erasure_contract() {
    let db = db().await;
    let pool = db.pool();
    let clip = ready_clip(pool, 401, "dora", "4.mp4").await;
    let mut tx = pool.begin().await.expect("tx");
    let counts = privacy::erase(&mut tx, 401).await.expect("erase");
    tx.commit().await.expect("commit");
    assert_eq!(counts.get("clip_studio.clips.erased"), Some(&1));
    let erased = clips::get(pool, clip).await.expect("tombstone");
    assert_eq!(erased.state, "erased");
    assert_eq!(erased.creator_discord_id, None);
    let exported = privacy::export(pool, 401).await.expect("export");
    assert!(exported
        .values()
        .all(|rows| rows.as_array().is_some_and(Vec::is_empty)));

    let license = settings::load(pool, GUILD)
        .await
        .expect("settings")
        .and_then(|s| s.license_version)
        .expect("license");
    let mut tx = pool.begin().await.expect("tx");
    let blocked = privacy::import_blocked(
        &mut tx,
        &[(dl_clip_studio::model::SubjectKind::Discord, "401".into())],
    )
    .await
    .expect("lookup");
    tx.rollback().await.expect("rollback");
    assert!(blocked);
    consent::grant_manual(pool, 401, &license)
        .await
        .expect("renewed consent");
    let mut tx = pool.begin().await.expect("tx");
    let blocked = privacy::import_blocked(
        &mut tx,
        &[(dl_clip_studio::model::SubjectKind::Discord, "401".into())],
    )
    .await
    .expect("lookup");
    tx.rollback().await.expect("rollback");
    assert!(!blocked);

    let mut tx = pool.begin().await.expect("tx");
    assert!(privacy::erase(&mut tx, 499).await.expect("noop").is_empty());
}

#[tokio::test]
#[ignore = "needs CENTRAL_TEST_DSN scratch database"]
async fn rejection_reason_contract() {
    let db = db().await;
    let pool = db.pool();
    let clip_id = ready_clip(pool, 601, "abgelehnt", "601.mp4").await;
    let revision = clips::get(pool, clip_id).await.expect("clip").revision;
    for empty in ["", "  \n "] {
        assert!(matches!(
            clips::moderate(pool, clip_id, revision, Decision::Reject(empty), OWNER).await,
            Err(Error::Invalid(_))
        ));
    }
    let untouched = clips::get(pool, clip_id).await.expect("clip");
    assert_eq!(
        (untouched.state.as_str(), untouched.revision),
        ("ready", revision)
    );

    let reason = "Der Ton fehlt.";
    clips::moderate(pool, clip_id, revision, Decision::Reject(reason), OWNER)
        .await
        .expect("reject");
    let found = clips::rejections(pool, &[clip_id])
        .await
        .expect("rejections");
    assert_eq!(found.get(&clip_id), Some(&Rejection::Team(reason.into())));

    erase(pool, 601).await;
    assert_eq!(audit_rows_with(pool, reason).await, 0);
}

async fn erase(pool: &PgPool, discord_id: i64) {
    let mut tx = pool.begin().await.expect("tx");
    privacy::erase(&mut tx, discord_id).await.expect("erase");
    tx.commit().await.expect("commit");
}

async fn audit_rows_with(pool: &PgPool, text: &str) -> i64 {
    sqlx::query_scalar("SELECT count(*) FROM clip_studio.audit WHERE strpos(detail::text, $1) > 0")
        .bind(text)
        .fetch_one(pool)
        .await
        .expect("audit")
}

#[tokio::test]
#[ignore = "needs CENTRAL_TEST_DSN scratch database"]
async fn reader_hint_matches_the_export_contract() {
    let db = db().await;
    let pool = db.pool();
    let cases = [
        (Some(641), None),
        (Some(642), Some("642")),
        (None, Some("643")),
        (None, None),
    ];
    for (index, (creator, broadcaster)) in (0_i64..).zip(cases) {
        let author = 650 + index;
        let clip_id = ready_clip(pool, author, "leser", &format!("{author}.mp4")).await;
        sqlx::query(
            "UPDATE clip_studio.clips SET creator_discord_id = $2, broadcaster_id = $3,
                    note = 'Merkzettel' WHERE id = $1",
        )
        .bind(clip_id)
        .bind(creator)
        .bind(broadcaster)
        .execute(pool)
        .await
        .expect("ownership");
        reject(pool, clip_id, "Der Ton fehlt.").await;

        let account = creator.unwrap_or(660 + index);
        if let Some(twitch) = broadcaster {
            let linked = if creator.is_some() {
                670 + index
            } else {
                account
            };
            sqlx::query(
                "INSERT INTO core.discord_platform_connections
                     (discord_id, platform, platform_user_id, platform_login, verified, updated_at)
                 VALUES ($1, 'twitch', $2, $2, true, now())",
            )
            .bind(linked)
            .bind(twitch)
            .execute(pool)
            .await
            .expect("link");
            if creator.is_some() {
                assert!(exported_reasons(pool, linked).await.is_empty());
            }
        }

        let readers = match privacy::owner(creator, broadcaster) {
            privacy::Owner::Member | privacy::Owner::Streamer => vec!["Der Ton fehlt."],
            privacy::Owner::Nobody => Vec::new(),
        };
        assert_eq!(exported_reasons(pool, account).await, readers);
        let exported = privacy::export(pool, account).await.expect("export");
        assert_eq!(
            exported["clip_studio.clips"][0]["note"].as_str(),
            (!readers.is_empty()).then_some("Merkzettel")
        );
    }
}

async fn reject(pool: &PgPool, clip_id: i64, reason: &str) {
    let revision = clips::get(pool, clip_id).await.expect("clip").revision;
    clips::moderate(pool, clip_id, revision, Decision::Reject(reason), OWNER)
        .await
        .expect("reject");
}

async fn record_reason(pool: &PgPool, clip_id: i64, action: &str, reason: &str) {
    audit::record(
        pool,
        None,
        action,
        &format!("clip:{clip_id}"),
        &serde_json::json!({ "reason": reason }),
    )
    .await
    .expect("audit");
}

async fn exported_reasons(pool: &PgPool, discord_id: i64) -> Vec<String> {
    let exported = privacy::export(pool, discord_id).await.expect("export");
    exported["clip_studio.clips"][0]["rejection_reasons"]
        .as_array()
        .map(|rows| {
            rows.iter()
                .filter_map(|row| row["reason"].as_str().map(str::to_string))
                .collect()
        })
        .unwrap_or_default()
}

#[tokio::test]
#[ignore = "needs CENTRAL_TEST_DSN scratch database"]
async fn reasons_leave_with_the_clip_contract() {
    let db = db().await;
    let pool = db.pool();
    let clip_id = ready_clip(pool, 611, "weg", "611.mp4").await;
    reject(pool, clip_id, "Erste Absage 611").await;
    reject(pool, clip_id, "Zweite Absage 611").await;
    clips::withdraw(pool, clip_id, 611).await.expect("withdraw");
    retention::begin_clip_deletion(pool, clip_id, Utc::now())
        .await
        .expect("deletion")
        .expect("clip is due")
        .commit()
        .await
        .expect("commit");
    assert!(matches!(
        clips::get(pool, clip_id).await,
        Err(Error::NotFound)
    ));
    erase(pool, 611).await;
    assert_eq!(audit_rows_with(pool, "Absage 611").await, 0);
    let decisions: i64 =
        sqlx::query_scalar("SELECT count(*) FROM clip_studio.audit WHERE target = $1")
            .bind(format!("clip:{clip_id}"))
            .fetch_one(pool)
            .await
            .expect("audit");
    assert_eq!(decisions, 2);
}

async fn wait_for_blocked_erasure(pool: &PgPool) {
    for _ in 0..200 {
        let blocked: bool = sqlx::query_scalar(
            "SELECT EXISTS(SELECT 1 FROM pg_stat_activity
                            WHERE datname = current_database() AND wait_event_type = 'Lock'
                              AND query LIKE 'UPDATE clip_studio.clips SET state = ''erased''%')",
        )
        .fetch_one(pool)
        .await
        .expect("activity");
        if blocked {
            return;
        }
        tokio::time::sleep(std::time::Duration::from_millis(25)).await;
    }
    panic!("the erasure never waited for the decision");
}

#[tokio::test]
#[ignore = "needs CENTRAL_TEST_DSN scratch database"]
async fn reason_saved_during_an_erasure_is_removed_contract() {
    let db = db().await;
    let pool = db.pool();
    let clip_id = ready_clip(pool, 631, "gleichzeitig", "631.mp4").await;
    let mut decision = pool.begin().await.expect("tx");
    sqlx::query(
        "UPDATE clip_studio.clips SET state = 'blocked', revision = revision + 1 WHERE id = $1",
    )
    .bind(clip_id)
    .execute(&mut *decision)
    .await
    .expect("decision");
    audit::record(
        &mut *decision,
        Some(OWNER),
        "clip_moderated",
        &format!("clip:{clip_id}"),
        &serde_json::json!({ "state": "blocked", "reason": "Absage 631" }),
    )
    .await
    .expect("audit");
    let erasure = tokio::spawn({
        let pool = pool.clone();
        async move { erase(&pool, 631).await }
    });
    wait_for_blocked_erasure(pool).await;
    decision.commit().await.expect("commit");
    erasure.await.expect("erasure");
    assert_eq!(audit_rows_with(pool, "Absage 631").await, 0);
}

#[tokio::test]
#[ignore = "needs CENTRAL_TEST_DSN scratch database"]
async fn replayed_erasure_removes_a_restored_reason_contract() {
    let db = db().await;
    let pool = db.pool();
    ready_clip(pool, 632, "vorher", "632.mp4").await;
    erase(pool, 632).await;
    let restored = ready_clip(pool, 632, "backup", "6322.mp4").await;
    reject(pool, restored, "Absage 632").await;
    sqlx::query(
        "UPDATE clip_studio.clips SET submitted_at = now() - interval '1 day' WHERE id = $1",
    )
    .bind(restored)
    .execute(pool)
    .await
    .expect("restored date");
    assert_eq!(audit_rows_with(pool, "Absage 632").await, 1);
    privacy::replay_erasures(pool).await.expect("replay");
    let state = clips::get(pool, restored).await.expect("clip").state;
    assert_eq!(state, ClipState::Erased.as_str());
    assert_eq!(audit_rows_with(pool, "Absage 632").await, 0);
}

#[tokio::test]
#[ignore = "needs CENTRAL_TEST_DSN scratch database"]
async fn every_stored_reason_is_exported_and_erased_contract() {
    let db = db().await;
    let pool = db.pool();
    let clip_id = ready_clip(pool, 621, "alle", "621.mp4").await;
    record_reason(pool, clip_id, "clip_rejected", "code-621").await;
    reject(pool, clip_id, "Absage 621").await;
    let revision = clips::get(pool, clip_id).await.expect("clip").revision;
    clips::moderate(pool, clip_id, revision, Decision::Approve, OWNER)
        .await
        .expect("approve");
    assert_eq!(
        exported_reasons(pool, 621).await,
        ["code-621", "Absage 621"]
    );
    erase(pool, 621).await;
    assert_eq!(audit_rows_with(pool, "621").await, 0);
}

#[tokio::test]
#[ignore = "needs CENTRAL_TEST_DSN scratch database"]
async fn reason_migration_contract() {
    let db = db().await;
    let pool = db.pool();
    let live = ready_clip(pool, 631, "lebt", "631.mp4").await;
    let erased = ready_clip(pool, 632, "geloescht", "632.mp4").await;
    erase(pool, 632).await;
    record_reason(pool, live, "clip_moderated", "bleibt-631").await;
    record_reason(pool, erased, "clip_moderated", "weg-631").await;
    record_reason(pool, erased + 1000, "clip_moderated", "weg-631").await;
    let rows = audit_rows(pool).await;
    sqlx::raw_sql(include_str!(
        "../../dl-central-db/migrations/20261222130000_clip_studio_reason_privacy.sql"
    ))
    .execute(pool)
    .await
    .expect("migration runs again");
    assert_eq!(audit_rows_with(pool, "weg-631").await, 0);
    assert_eq!(audit_rows_with(pool, "bleibt-631").await, 1);
    assert_eq!(audit_rows(pool).await, rows);
}

async fn audit_rows(pool: &PgPool) -> i64 {
    sqlx::query_scalar("SELECT count(*) FROM clip_studio.audit")
        .fetch_one(pool)
        .await
        .expect("audit")
}

async fn private_publication(pool: &PgPool, title: &str, clips: &[i64]) -> (i64, i64, i64) {
    let project = projects::create(pool, GUILD, title, None, OWNER)
        .await
        .expect("project");
    let project = projects::set_items(pool, project.id, project.revision, clips)
        .await
        .expect("items");
    let project = projects::complete(pool, project.id, project.revision, OWNER)
        .await
        .expect("complete");
    let publication =
        publications::create(pool, project.id, project.revision, "final/1.mp4", OWNER)
            .await
            .expect("publication");
    let publication = publications::set_uploaded(pool, publication.id, publication.revision, title)
        .await
        .expect("uploaded");
    (project.id, publication.id, publication.revision)
}

async fn publication_of(pool: &PgPool, id: i64) -> (String, i64) {
    let (publication, _) = publications::get(pool, id).await.expect("publication");
    (publication.state, publication.revision)
}

#[tokio::test]
#[ignore = "needs CENTRAL_TEST_DSN scratch database"]
async fn a_publication_with_blocked_clips_can_only_be_discarded_and_uploaded_again_contract() {
    let db = db().await;
    let pool = db.pool();
    let a = ready_clip(pool, 111, "anna", "1.mp4").await;
    let b = ready_clip(pool, 112, "ben", "2.mp4").await;
    let c = ready_clip(pool, 113, "cleo", "3.mp4").await;
    let (project, id, rev) = private_publication(pool, "blocked", &[a, b, c]).await;
    let at = Utc::now() + Duration::days(1);

    assert!(matches!(
        publications::discard(pool, id, rev, OWNER).await,
        Err(Error::StillPublishable)
    ));
    let scheduled = publications::schedule(pool, id, rev, at)
        .await
        .expect("schedule while everything is usable");
    reject(pool, a, "Ton fehlt").await;
    reject(pool, b, "Ton fehlt").await;

    assert!(matches!(
        publications::schedule(pool, id, scheduled.revision, at).await,
        Err(Error::Unusable(ids)) if ids == vec![a, b]
    ));
    assert_eq!(
        publication_of(pool, id).await,
        ("scheduled".to_string(), scheduled.revision)
    );
    assert!(matches!(
        publications::schedule(pool, id, rev, at).await,
        Err(Error::Conflict)
    ));
    assert!(matches!(
        publications::discard(pool, id, rev, OWNER).await,
        Err(Error::Conflict)
    ));

    let discarded = publications::discard(pool, id, scheduled.revision, OWNER)
        .await
        .expect("discard");
    assert_eq!(discarded.state, "failed");
    assert_eq!(discarded.failure_reason.as_deref(), Some("discarded"));
    assert!(discarded.publish_at.is_none());
    assert!(matches!(
        publications::discard(pool, id, discarded.revision, OWNER).await,
        Err(Error::Conflict)
    ));
    let audited: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM clip_studio.audit
          WHERE action = 'publication_failed' AND target = $1 AND actor_id = $2",
    )
    .bind(format!("publication:{id}"))
    .bind(OWNER)
    .fetch_one(pool)
    .await
    .expect("audit");
    assert_eq!(audited, 1);

    for state in ["uploading", "going_public", "public", "cleaned", "failed"] {
        sqlx::query("UPDATE clip_studio.publications SET state = $2 WHERE id = $1")
            .bind(id)
            .bind(state)
            .execute(pool)
            .await
            .expect("state");
        let (publication, _) = publications::get(pool, id).await.expect("publication");
        assert!(matches!(
            publications::blocker(pool, &publication).await,
            Ok(None)
        ));
        assert!(matches!(
            publications::discard(pool, id, publication.revision, OWNER).await,
            Err(Error::Conflict)
        ));
    }

    let (row, _) = projects::get(pool, project).await.expect("project");
    let row = projects::reopen(pool, row.id, row.revision, OWNER)
        .await
        .expect("reopen");
    let row = projects::set_items(pool, row.id, row.revision, &[c])
        .await
        .expect("remove blocked");
    let row = projects::complete(pool, row.id, row.revision, OWNER)
        .await
        .expect("complete again");
    publications::create(pool, row.id, row.revision, "final/2.mp4", OWNER)
        .await
        .expect("new upload");
}

#[tokio::test]
#[ignore = "needs CENTRAL_TEST_DSN scratch database"]
async fn a_publication_with_changed_details_is_discarded_and_uploaded_again_contract() {
    let db = db().await;
    let pool = db.pool();
    let a = ready_clip(pool, 121, "anna", "1.mp4").await;
    let (project, id, rev) = private_publication(pool, "changed", &[a]).await;
    sqlx::query("UPDATE clip_studio.clips SET credit_hidden = true WHERE id = $1")
        .bind(a)
        .execute(pool)
        .await
        .expect("credit change");

    assert!(matches!(
        publications::schedule(pool, id, rev, Utc::now() + Duration::days(1)).await,
        Err(Error::Conflict)
    ));
    assert_eq!(publication_of(pool, id).await, ("private".to_string(), rev));
    publications::discard(pool, id, rev, OWNER)
        .await
        .expect("discard");
    let (row, _) = projects::get(pool, project).await.expect("project");
    publications::create(pool, row.id, row.revision, "final/2.mp4", OWNER)
        .await
        .expect("new upload from the completed project");
}

#[tokio::test]
#[ignore = "needs CENTRAL_TEST_DSN scratch database"]
async fn a_publication_of_a_deleted_clip_can_be_discarded_and_rebuilt_contract() {
    let db = db().await;
    let pool = db.pool();
    let a = ready_clip(pool, 131, "anna", "1.mp4").await;
    let b = ready_clip(pool, 132, "ben", "2.mp4").await;
    let (project, id, rev) = private_publication(pool, "deleted", &[a, b]).await;
    sqlx::query("DELETE FROM clip_studio.clips WHERE id = $1")
        .bind(a)
        .execute(pool)
        .await
        .expect("delete clip");

    let (publication, _) = publications::get(pool, id).await.expect("publication");
    assert!(matches!(
        publications::blocker(pool, &publication).await,
        Ok(Some(publications::Blocker::Clips { ids, clips }))
            if ids == vec![a] && clips[0].label() == "1. anna"
    ));
    publications::discard(pool, id, rev, OWNER)
        .await
        .expect("discard");
    let gone = publications::outdated_clips(pool, project)
        .await
        .expect("outdated");
    assert_eq!(gone.len(), 1);
    let (row, _) = projects::get(pool, project).await.expect("project");
    assert!(matches!(
        publications::create(pool, row.id, row.revision, "final/old.mp4", OWNER).await,
        Err(Error::OutdatedCut)
    ));
    let row = projects::reopen(pool, row.id, row.revision, OWNER)
        .await
        .expect("reopen");
    let row = projects::complete(pool, row.id, row.revision, OWNER)
        .await
        .expect("complete again");
    publications::create(pool, row.id, row.revision, "final/2.mp4", OWNER)
        .await
        .expect("new upload");
}

async fn completed_project(pool: &PgPool, title: &str, clips: &[i64]) -> (i64, i64) {
    let project = projects::create(pool, GUILD, title, None, OWNER)
        .await
        .expect("project");
    let project = projects::set_items(pool, project.id, project.revision, clips)
        .await
        .expect("items");
    let project = projects::complete(pool, project.id, project.revision, OWNER)
        .await
        .expect("complete");
    (project.id, project.revision)
}

async fn purge_clip(pool: &PgPool, clip_id: i64) -> Vec<(i64, i64)> {
    let deletion = retention::begin_clip_deletion(pool, clip_id, Utc::now())
        .await
        .expect("deletion")
        .expect("clip is due");
    let touched = deletion.projects.clone();
    deletion.commit().await.expect("commit");
    touched
}

#[tokio::test]
#[ignore = "needs CENTRAL_TEST_DSN scratch database"]
async fn deleting_a_clip_reopens_completed_projects_without_a_video_contract() {
    let db = db().await;
    let pool = db.pool();
    let a = ready_clip(pool, 141, "anna", "1.mp4").await;
    let b = ready_clip(pool, 142, "ben", "2.mp4").await;
    let (cut, cut_rev) = completed_project(pool, "cut", &[a, b]).await;
    let (untouched, untouched_rev) = completed_project(pool, "untouched", &[b]).await;
    let (live, live_publication, _) = private_publication(pool, "live", &[a, b]).await;
    let (live_before, _) = projects::get(pool, live).await.expect("project");
    assert!(!projects::needs_recut(pool, cut).await.expect("recut"));
    assert!(
        retention::begin_clip_deletion(pool, a, Utc::now())
            .await
            .expect("deletion")
            .is_none(),
        "a usable clip of a completed project is kept"
    );
    assert_eq!(
        projects::get(pool, cut).await.expect("project").0.state,
        "completed"
    );

    clips::withdraw(pool, a, 141).await.expect("withdraw");
    let touched = purge_clip(pool, a).await;
    let (row, items) = projects::get(pool, cut).await.expect("project");
    assert!(touched.contains(&(cut, row.revision)));
    assert!(touched.contains(&(live, live_before.revision + 1)));
    assert_eq!(touched.len(), 2);
    assert_eq!(row.state, "open");
    assert!(row.completed_at.is_none());
    assert_eq!(items.iter().map(|i| i.clip_id).collect::<Vec<_>>(), [b]);
    assert!(projects::needs_recut(pool, cut).await.expect("recut"));
    for revision in [cut_rev, row.revision] {
        assert!(matches!(
            publications::create(pool, cut, revision, "final/old.mp4", OWNER).await,
            Err(Error::Conflict)
        ));
    }

    let (other, _) = projects::get(pool, untouched).await.expect("project");
    assert_eq!(
        (other.state.as_str(), other.revision),
        ("completed", untouched_rev)
    );
    let (published, _) = projects::get(pool, live).await.expect("project");
    assert_eq!(
        (published.state.as_str(), published.revision),
        ("completed", live_before.revision + 1)
    );
    let (publication, _) = publications::get(pool, live_publication)
        .await
        .expect("publication");
    assert!(matches!(
        publications::blocker(pool, &publication).await,
        Ok(Some(publications::Blocker::Clips { .. }))
    ));

    assert!(matches!(
        projects::complete(pool, cut, row.revision, OWNER).await,
        Err(Error::RecutNeeded)
    ));
    assert!(projects::record_export(pool, cut, &[b], OWNER)
        .await
        .expect("export"));
    assert!(!projects::needs_recut(pool, cut).await.expect("recut"));
    let row = projects::complete(pool, cut, row.revision, OWNER)
        .await
        .expect("complete again");
    publications::create(pool, cut, row.revision, "final/new.mp4", OWNER)
        .await
        .expect("new upload");
}

#[tokio::test]
#[ignore = "needs CENTRAL_TEST_DSN scratch database"]
async fn deleting_a_clip_of_an_open_project_requires_a_new_package_contract() {
    let db = db().await;
    let pool = db.pool();
    let a = ready_clip(pool, 151, "anna", "1.mp4").await;
    let b = ready_clip(pool, 152, "ben", "2.mp4").await;
    let project = projects::create(pool, GUILD, "open", None, OWNER)
        .await
        .expect("project");
    let project = projects::set_items(pool, project.id, project.revision, &[a, b])
        .await
        .expect("items");
    assert!(projects::record_export(pool, project.id, &[a, b], OWNER)
        .await
        .expect("export"));

    clips::withdraw(pool, a, 151).await.expect("withdraw");
    let touched = purge_clip(pool, a).await;
    assert_eq!(touched, vec![(project.id, project.revision + 1)]);
    let (row, _) = projects::get(pool, project.id).await.expect("project");
    assert_eq!(
        (row.state.as_str(), row.updated_at),
        ("open", project.updated_at)
    );
    assert!(matches!(
        projects::complete(pool, row.id, project.revision, OWNER).await,
        Err(Error::Conflict)
    ));

    assert!(!projects::record_export(pool, row.id, &[a, b], OWNER)
        .await
        .expect("package that was already loading"));
    assert!(projects::needs_recut(pool, row.id).await.expect("recut"));
    assert!(matches!(
        projects::complete(pool, row.id, row.revision, OWNER).await,
        Err(Error::RecutNeeded)
    ));

    assert!(projects::record_export(pool, row.id, &[b], OWNER)
        .await
        .expect("new package"));
    projects::complete(pool, row.id, row.revision, OWNER)
        .await
        .expect("complete");
}

#[tokio::test]
#[ignore = "needs CENTRAL_TEST_DSN scratch database"]
async fn a_clip_deleted_under_a_private_video_requires_a_recut_after_reopening_contract() {
    let db = db().await;
    let pool = db.pool();
    let a = ready_clip(pool, 161, "anna", "1.mp4").await;
    let b = ready_clip(pool, 162, "ben", "2.mp4").await;
    let (project, publication, revision) = private_publication(pool, "live", &[a, b]).await;
    clips::withdraw(pool, a, 161).await.expect("withdraw");
    purge_clip(pool, a).await;

    publications::discard(pool, publication, revision, OWNER)
        .await
        .expect("discard");
    let (row, _) = projects::get(pool, project).await.expect("project");
    assert_eq!(row.state, "completed");
    let row = projects::reopen(pool, project, row.revision, OWNER)
        .await
        .expect("reopen");
    assert!(projects::needs_recut(pool, project).await.expect("recut"));
    assert!(matches!(
        projects::complete(pool, project, row.revision, OWNER).await,
        Err(Error::RecutNeeded)
    ));
}

async fn server_and_project(pool: &PgPool, publication: i64) -> Option<(i64, Option<i64>)> {
    sqlx::query_as("SELECT guild_id, project_id FROM clip_studio.publications WHERE id = $1")
        .bind(publication)
        .fetch_optional(pool)
        .await
        .expect("publication row")
}

#[tokio::test]
#[ignore = "needs CENTRAL_TEST_DSN scratch database"]
async fn cleanup_keeps_the_server_of_a_publication_without_a_project_contract() {
    let db = db().await;
    let pool = db.pool();
    let clip = ready_clip(pool, 171, "anna", "1.mp4").await;
    let (project, publication, revision) = private_publication(pool, "alt", &[clip]).await;
    clips::withdraw(pool, clip, 171).await.expect("withdraw");
    publications::discard(pool, publication, revision, OWNER)
        .await
        .expect("discard");
    for statement in [
        "UPDATE clip_studio.projects SET completed_at = now() - interval '10 years'",
        "UPDATE clip_studio.publications
            SET created_at = now() - interval '10 years', final_path = NULL",
    ] {
        sqlx::query(statement).execute(pool).await.expect("age");
    }
    let clean = |projects: Vec<i64>, publications: Vec<i64>| Plan {
        projects,
        publications,
        ..Plan::default()
    };
    let applied = retention::apply_rows(pool, &clean(vec![project], vec![]), Utc::now())
        .await
        .expect("projects");
    assert_eq!(applied.projects, 1);
    assert_eq!(
        server_and_project(pool, publication).await,
        Some((GUILD, None))
    );
    let applied = retention::apply_rows(pool, &clean(vec![], vec![publication]), Utc::now())
        .await
        .expect("publications");
    assert_eq!(applied.publications, 1);
    assert_eq!(server_and_project(pool, publication).await, None);
}
