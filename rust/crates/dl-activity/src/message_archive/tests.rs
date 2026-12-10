use chrono::{DateTime, Utc};

use super::cipher::ArchiveKeyring;
use super::export::export_user_messages;
use super::store::{
    load_version, mark_deleted, record_live_message, record_revision, store_backfill_page,
    BackfillMessage, RevisionOutcome,
};

type TestResult = Result<(), Box<dyn std::error::Error>>;

const GUILD: u64 = 1;

fn keyring() -> ArchiveKeyring {
    ArchiveKeyring::from_lookup(|name| (name == "MESSAGE_ARCHIVE_KEY_V1").then(|| "ab".repeat(32)))
        .ok()
        .flatten()
        .expect("test keyring")
}

fn at(seconds: i64) -> DateTime<Utc> {
    DateTime::from_timestamp(1_788_200_000 + seconds, 0).expect("fixture timestamp")
}

fn attachment(name: &str) -> dl_discord::MessageAttachment {
    dl_discord::MessageAttachment {
        url: format!("https://cdn.example/{name}"),
        content_type: "image/png".into(),
        filename: name.into(),
    }
}

fn live_event(user_id: u64, message_id: u64, content: &str) -> dl_discord::MessageEvent {
    dl_discord::MessageEvent {
        guild_id: Some(GUILD),
        channel_id: 10,
        message_id,
        author_id: user_id,
        author_display_name: "User".into(),
        author_is_admin: false,
        author_can_manage_messages: false,
        author_can_manage_guild: false,
        author_is_staff: false,
        author_staff_status_known: true,
        content: content.into(),
        message_created_at: at(0),
        is_reply: false,
        reply_message_id: None,
        reply_channel_id: None,
        attachment_count: 1,
        image_attachment_count: 1,
        image_attachment_urls: Vec::new(),
        attachments: vec![attachment("bild.png")],
        author_created_at: 0,
        author_joined_at: None,
    }
}

fn revision(
    message_id: u64,
    content: Option<&str>,
    seconds: i64,
) -> dl_discord::MessageRevisionEvent {
    dl_discord::MessageRevisionEvent {
        guild_id: GUILD,
        channel_id: 10,
        message_id,
        author_id: Some(42),
        created_at: Some(at(0)),
        edited_at: at(seconds),
        content: content.map(str::to_owned),
        attachments: None,
    }
}

fn backfill(user_id: u64, message_id: u64, content: &str) -> BackfillMessage {
    BackfillMessage {
        channel_id: 10,
        message_id,
        user_id,
        created_at: at(-60),
        edited_at: None,
        content: content.into(),
        attachments: Vec::new(),
        is_reply: true,
    }
}

async fn opt_out(pool: &sqlx::PgPool, user_id: i64) -> TestResult {
    sqlx::query(
        "INSERT INTO core.user_privacy(user_id, opted_out, updated_at) VALUES($1, TRUE, now())",
    )
    .bind(user_id)
    .execute(pool)
    .await?;
    Ok(())
}

#[tokio::test]
async fn live_nachricht_wird_versioniert_und_als_geloescht_markiert() -> TestResult {
    let db = dl_central_db::testing::test_pool().await?;
    let keys = keyring();

    assert!(record_live_message(db.pool(), &keys, &live_event(42, 500, "erste Fassung")).await?);
    assert!(!record_live_message(db.pool(), &keys, &live_event(42, 500, "erste Fassung")).await?);
    assert_eq!(
        record_revision(db.pool(), &keys, &revision(500, Some("zweite Fassung"), 30)).await?,
        RevisionOutcome::Stored(1)
    );
    assert_eq!(
        record_revision(db.pool(), &keys, &revision(500, Some("zweite Fassung"), 40)).await?,
        RevisionOutcome::Unchanged
    );

    let original = load_version(db.pool(), &keys, GUILD, 500, 0)
        .await?
        .expect("original");
    let edit = load_version(db.pool(), &keys, GUILD, 500, 1)
        .await?
        .expect("edit");
    assert_eq!(original.content, "erste Fassung");
    assert_eq!(edit.content, "zweite Fassung");
    assert_eq!(edit.attachments, original.attachments);
    assert_eq!(original.attachments[0].filename, "bild.png");

    let stored: Vec<u8> = sqlx::query_scalar(
        "SELECT ciphertext FROM activity.message_archive_versions WHERE message_id = 500 AND version = 0",
    )
    .fetch_one(db.pool())
    .await?;
    assert!(!stored
        .windows("erste Fassung".len())
        .any(|window| window == "erste Fassung".as_bytes()));

    let deleted = dl_discord::MessageDeleteEvent {
        guild_id: GUILD,
        channel_id: 10,
        message_ids: vec![500, 501],
        deleted_at: at(90),
    };
    assert_eq!(mark_deleted(db.pool(), &deleted).await?, 1);
    assert_eq!(mark_deleted(db.pool(), &deleted).await?, 0);
    let deleted_at: Option<DateTime<Utc>> = sqlx::query_scalar(
        "SELECT deleted_at FROM activity.message_archive WHERE message_id = 500",
    )
    .fetch_one(db.pool())
    .await?;
    assert_eq!(deleted_at, Some(at(90)));
    Ok(())
}

#[tokio::test]
async fn opt_out_nutzer_wird_weder_live_noch_nachgeholt_gespeichert() -> TestResult {
    let db = dl_central_db::testing::test_pool().await?;
    let keys = keyring();
    opt_out(db.pool(), 77).await?;

    assert!(!record_live_message(db.pool(), &keys, &live_event(77, 700, "geheim")).await?);
    let outcome = store_backfill_page(db.pool(), &keys, GUILD, &[backfill(77, 701, "alt")]).await?;
    assert_eq!(
        (
            outcome.archived,
            outcome.metadata_inserted,
            outcome.opted_out
        ),
        (0, 0, 1)
    );

    let rows: (i64, i64) = sqlx::query_as(
        "SELECT (SELECT COUNT(*) FROM activity.message_archive), (SELECT COUNT(*) FROM activity.message_metadata_events)",
    )
    .fetch_one(db.pool())
    .await?;
    assert_eq!(rows, (0, 0));
    Ok(())
}

#[tokio::test]
async fn nachholen_zaehlt_vorhandene_metadaten_nicht_doppelt() -> TestResult {
    let db = dl_central_db::testing::test_pool().await?;
    let keys = keyring();
    sqlx::query(
        r#"
        INSERT INTO activity.message_metadata_events(
            user_id, guild_id, channel_id, message_id, occurred_at,
            message_length, has_attachment, attachment_count, is_reply
        )
        VALUES (42, 1, 10, 800, now(), 5, false, 0, false)
        "#,
    )
    .execute(db.pool())
    .await?;
    sqlx::query(
        "INSERT INTO activity.message_activity(user_id, guild_id, message_count) VALUES (42, 1, 3)",
    )
    .execute(db.pool())
    .await?;

    let page = [backfill(42, 800, "schon da"), backfill(43, 801, "neu")];
    let first = store_backfill_page(db.pool(), &keys, GUILD, &page).await?;
    let second = store_backfill_page(db.pool(), &keys, GUILD, &page).await?;
    assert_eq!((first.archived, first.metadata_inserted), (2, 1));
    assert_eq!((second.archived, second.metadata_inserted), (0, 0));

    let counts: (i64, i64, i64, i64) = sqlx::query_as(
        r#"
        SELECT (SELECT COUNT(*) FROM activity.message_metadata_events),
               (SELECT COUNT(*) FROM activity.message_archive WHERE source = 'backfill'),
               (SELECT SUM(message_count)::BIGINT FROM activity.message_activity),
               (SELECT COUNT(*) FROM activity.journey_events)
        "#,
    )
    .fetch_one(db.pool())
    .await?;
    assert_eq!(counts, (2, 2, 3, 0));
    let restored = load_version(db.pool(), &keys, GUILD, 801, 0)
        .await?
        .expect("backfill version");
    assert_eq!(restored.content, "neu");
    Ok(())
}

#[tokio::test]
async fn auskunft_enthaelt_entschluesselte_versionen_nur_des_autors() -> TestResult {
    let db = dl_central_db::testing::test_pool().await?;
    let keys = keyring();
    record_live_message(db.pool(), &keys, &live_event(42, 900, "meine Nachricht")).await?;
    record_revision(db.pool(), &keys, &revision(900, Some("bearbeitet"), 30)).await?;
    record_live_message(db.pool(), &keys, &live_event(43, 901, "fremd")).await?;

    let exported = export_user_messages(db.pool(), Some(&keys), 42).await?;
    assert_eq!(exported.len(), 1);
    let versions = exported[0]["versions"].as_array().expect("versions");
    let texts: Vec<&str> = versions
        .iter()
        .filter_map(|version| version["inhalt"]["content"].as_str())
        .collect();
    assert_eq!(texts, vec!["meine Nachricht", "bearbeitet"]);
    assert_eq!(
        versions[0]["inhalt"]["attachments"][0]["filename"],
        "bild.png"
    );

    let without_key = export_user_messages(db.pool(), None, 42).await?;
    let first = &without_key[0]["versions"][0]["inhalt"];
    assert_eq!(first["status"], "schluessel_fehlt");
    assert!(first["content"].is_null());
    Ok(())
}
