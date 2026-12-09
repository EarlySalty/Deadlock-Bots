use super::{audit, outbox};
use crate::model::{outbox_kind, Settings, SettingsPatch};
use crate::{Error, Result};
use sqlx::PgPool;

const SELECT: &str = "SELECT s.guild_id, s.cutter_role_id, s.mod_role_id, s.submit_channel_id,
        s.announce_channel_id, s.team_channel_id, s.community_name, s.pitch, s.invite_url,
        s.hashtags, s.license_version, l.text AS license_text, l.checkbox AS license_checkbox,
        s.enabled, s.revision";

pub async fn load(pool: &PgPool, guild_id: i64) -> Result<Option<Settings>> {
    let sql = format!(
        "{SELECT} FROM clip_studio.settings s
         LEFT JOIN clip_studio.license_versions l ON l.version = s.license_version
         WHERE s.guild_id = $1"
    );
    Ok(sqlx::query_as(&sql)
        .bind(guild_id)
        .fetch_optional(pool)
        .await?)
}

pub async fn ensure(pool: &PgPool, guild_id: i64) -> Result<Settings> {
    sqlx::query(
        "INSERT INTO clip_studio.settings (guild_id, license_version)
         SELECT $1, (SELECT version FROM clip_studio.license_versions ORDER BY created_at DESC, version DESC LIMIT 1)
         ON CONFLICT (guild_id) DO NOTHING",
    )
    .bind(guild_id)
    .execute(pool)
    .await?;
    load(pool, guild_id).await?.ok_or(Error::NotFound)
}

pub async fn update(
    pool: &PgPool,
    guild_id: i64,
    expected_revision: i64,
    patch: &SettingsPatch,
    actor_id: i64,
) -> Result<Settings> {
    let mut tx = pool.begin().await?;
    let before: Option<Option<i64>> = sqlx::query_scalar(
        "SELECT submit_channel_id FROM clip_studio.settings WHERE guild_id = $1 FOR UPDATE",
    )
    .bind(guild_id)
    .fetch_optional(&mut *tx)
    .await?;
    let sql = format!(
        "WITH s AS (
           UPDATE clip_studio.settings SET
             cutter_role_id = $3, mod_role_id = $4, submit_channel_id = $5,
             announce_channel_id = $6, team_channel_id = $7, community_name = $8,
             pitch = $9, invite_url = $10, hashtags = $11, license_version = $12,
             enabled = $13, revision = revision + 1, updated_at = now()
           WHERE guild_id = $1 AND revision = $2
           RETURNING *)
         {SELECT} FROM s LEFT JOIN clip_studio.license_versions l ON l.version = s.license_version"
    );
    let updated: Option<Settings> = sqlx::query_as(&sql)
        .bind(guild_id)
        .bind(expected_revision)
        .bind(patch.cutter_role_id)
        .bind(patch.mod_role_id)
        .bind(patch.submit_channel_id)
        .bind(patch.announce_channel_id)
        .bind(patch.team_channel_id)
        .bind(&patch.community_name)
        .bind(&patch.pitch)
        .bind(&patch.invite_url)
        .bind(&patch.hashtags)
        .bind(&patch.license_version)
        .bind(patch.enabled)
        .fetch_optional(&mut *tx)
        .await?;
    let Some(settings) = updated else {
        let exists: bool = sqlx::query_scalar(
            "SELECT EXISTS(SELECT 1 FROM clip_studio.settings WHERE guild_id = $1)",
        )
        .bind(guild_id)
        .fetch_one(&mut *tx)
        .await?;
        return Err(if exists {
            Error::Conflict
        } else {
            Error::NotFound
        });
    };
    audit::record(
        &mut *tx,
        Some(actor_id),
        "settings_updated",
        &format!("settings:{guild_id}"),
        &serde_json::json!({ "revision": settings.revision }),
    )
    .await?;
    if let Some(channel) = settings
        .submit_channel_id
        .filter(|channel| before.flatten() != Some(*channel))
    {
        outbox::enqueue_now(&mut *tx, outbox_kind::SUBMIT_PANEL, channel).await?;
    }
    tx.commit().await?;
    Ok(settings)
}
