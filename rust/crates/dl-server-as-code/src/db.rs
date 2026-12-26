use std::collections::hash_map::Entry;
use std::collections::HashMap;
use std::hash::Hash;

use chrono::{DateTime, Utc};
use serde_json::Value;
use sha2::{Digest, Sha256};
use sqlx::{PgPool, Postgres, Row, Transaction};

use crate::diff::{diff_json, DiffAction, DiffChange, ServerDiff};
use crate::format;
use crate::import::SnapshotImportReport;
use crate::model::{
    BotMessageSpec, CategorySpec, ChannelKind, ChannelSpec, DiscordId, DocumentedException,
    DynamicNamespace, GuildModel, NamespaceMatch, ObjectKind, OverwriteKey,
    PermissionOverwriteSpec, RoleSpec, TargetKind,
};
use crate::{bitmask_to_i64, i64_to_bitmask, i64_to_id, id_to_i64, Result, ServerAsCodeError};

pub(crate) const BULK_ROWS: usize = 500;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DiffPreview {
    pub preview_id: i64,
    pub guild_id: DiscordId,
    pub snapshot_id: Option<i64>,
    pub created_at: DateTime<Utc>,
    pub diff_hash: String,
    pub human_summary: String,
    pub diff: ServerDiff,
}

pub async fn persist_snapshot_model(
    pool: &PgPool,
    model: &GuildModel,
    source: &str,
) -> Result<SnapshotImportReport> {
    let mut tx = pool.begin().await?;
    let (snapshot_id, captured_at): (i64, DateTime<Utc>) = sqlx::query_as(
        "INSERT INTO server_config.live_snapshots (guild_id, source)
         VALUES ($1, $2)
         RETURNING snapshot_id, captured_at",
    )
    .bind(id_to_i64(model.guild_id)?)
    .bind(source)
    .fetch_one(&mut *tx)
    .await?;

    let categories = collect_rows(model.categories.values(), CategoryRow::new)?;
    insert_snapshot_categories(&mut tx, snapshot_id, captured_at, &categories).await?;
    let channels = collect_rows(model.channels.values(), ChannelRow::new)?;
    insert_snapshot_channels(&mut tx, snapshot_id, captured_at, &channels).await?;
    let roles = collect_rows(model.roles.values(), RoleRow::new)?;
    insert_snapshot_roles(&mut tx, snapshot_id, captured_at, &roles).await?;
    let overwrites = collect_rows(model.overwrites.values(), OverwriteRow::new)?;
    insert_snapshot_overwrites(&mut tx, snapshot_id, captured_at, &overwrites).await?;

    tx.commit().await?;

    Ok(SnapshotImportReport {
        snapshot_id,
        guild_id: model.guild_id,
        captured_at,
        categories: model.categories.len(),
        channels: model.channels.len(),
        roles: model.roles.len(),
        overwrites: model.overwrites.len(),
    })
}

pub async fn persist_desired_model(
    pool: &PgPool,
    model: &GuildModel,
    dynamic_namespaces: &[DynamicNamespace],
    documented_exceptions: &[DocumentedException],
) -> Result<()> {
    let mut tx = pool.begin().await?;
    let guild_i64 = id_to_i64(model.guild_id)?;

    let categories = collect_rows(model.categories.values(), CategoryRow::new)?;
    upsert_desired_categories(&mut tx, categories).await?;
    let channels = collect_rows(model.channels.values(), ChannelRow::new)?;
    upsert_desired_channels(&mut tx, channels).await?;
    let roles = collect_rows(model.roles.values(), RoleRow::new)?;
    upsert_desired_roles(&mut tx, roles).await?;
    let overwrites = collect_rows(model.overwrites.values(), OverwriteRow::new)?;
    upsert_desired_overwrites(&mut tx, overwrites).await?;
    let messages = collect_rows(model.bot_messages.values(), BotMessageRow::new)?;
    upsert_desired_bot_messages(&mut tx, messages).await?;

    delete_absent_desired_rows(&mut tx, model, guild_i64).await?;
    persist_dynamic_namespaces(&mut tx, model.guild_id, dynamic_namespaces).await?;
    persist_documented_exceptions(&mut tx, model.guild_id, documented_exceptions).await?;

    tx.commit().await?;
    Ok(())
}

pub async fn load_desired_model(pool: &PgPool, guild_id: DiscordId) -> Result<GuildModel> {
    let mut model = GuildModel::new(guild_id);
    let guild_i64 = id_to_i64(guild_id)?;

    let (categories, channels, roles) = tokio::join!(
        sqlx::query(
            "SELECT guild_id, category_id, name, position
               FROM server_config.desired_categories
              WHERE guild_id = $1
              ORDER BY category_id",
        )
        .bind(guild_i64)
        .fetch_all(pool),
        sqlx::query(
            "SELECT guild_id, channel_id, name, channel_type, topic, position, parent_category_id,
                    nsfw, bitrate, user_limit, rate_limit_per_user, default_auto_archive_duration,
                    status
               FROM server_config.desired_channels
              WHERE guild_id = $1
              ORDER BY channel_id",
        )
        .bind(guild_i64)
        .fetch_all(pool),
        sqlx::query(
            "SELECT guild_id, role_id, name, color, hoist, mentionable, managed,
                    permissions_bitmask, position
               FROM server_config.desired_roles
              WHERE guild_id = $1
              ORDER BY role_id",
        )
        .bind(guild_i64)
        .fetch_all(pool),
    );
    for row in categories? {
        let category = CategorySpec {
            guild_id: i64_to_id(row.try_get::<i64, _>("guild_id")?),
            category_id: i64_to_id(row.try_get::<i64, _>("category_id")?),
            name: row.try_get("name")?,
            position: row.try_get("position")?,
        };
        model.categories.insert(category.category_id, category);
    }

    for row in channels? {
        let channel = channel_from_row(&row)?;
        model.channels.insert(channel.channel_id, channel);
    }

    for row in roles? {
        let role = role_from_row(&row)?;
        model.roles.insert(role.role_id, role);
    }

    let (overwrites, messages) = tokio::join!(
        sqlx::query(
            "SELECT guild_id, channel_id, target_type, target_id, allow_bits, deny_bits
               FROM server_config.desired_permission_overwrites
              WHERE guild_id = $1
              ORDER BY channel_id, target_type, target_id",
        )
        .bind(guild_i64)
        .fetch_all(pool),
        sqlx::query(
            "SELECT guild_id, channel_id, message_key, message_kind, message_id, expected_hash
               FROM server_config.desired_bot_messages
              WHERE guild_id = $1
              ORDER BY channel_id, message_key",
        )
        .bind(guild_i64)
        .fetch_all(pool),
    );
    for row in overwrites? {
        let overwrite = overwrite_from_row(&row)?;
        model.overwrites.insert(overwrite.key.clone(), overwrite);
    }

    for row in messages? {
        let message = BotMessageSpec {
            guild_id: i64_to_id(row.try_get::<i64, _>("guild_id")?),
            channel_id: i64_to_id(row.try_get::<i64, _>("channel_id")?),
            message_key: row.try_get("message_key")?,
            message_kind: row.try_get("message_kind")?,
            message_id: optional_u64(row.try_get::<Option<i64>, _>("message_id")?),
            content_hash: row.try_get("expected_hash")?,
        };
        model
            .bot_messages
            .insert((message.channel_id, message.message_key.clone()), message);
    }

    Ok(model)
}

pub async fn load_snapshot_model(pool: &PgPool, snapshot_id: i64) -> Result<GuildModel> {
    let guild_id = sqlx::query_scalar::<_, i64>(
        "SELECT guild_id FROM server_config.live_snapshots WHERE snapshot_id = $1",
    )
    .bind(snapshot_id)
    .fetch_optional(pool)
    .await?
    .ok_or(ServerAsCodeError::SnapshotNotFound(snapshot_id))?;

    let mut model = GuildModel::new(i64_to_id(guild_id));

    let (categories, channels, roles) = tokio::join!(
        sqlx::query(
            "SELECT guild_id, category_id, name, position
               FROM server_config.live_snapshot_categories
              WHERE snapshot_id = $1
              ORDER BY category_id",
        )
        .bind(snapshot_id)
        .fetch_all(pool),
        sqlx::query(
            "SELECT guild_id, channel_id, name, channel_type, topic, position, parent_category_id,
                    nsfw, bitrate, user_limit, rate_limit_per_user, default_auto_archive_duration,
                    status
               FROM server_config.live_snapshot_channels
              WHERE snapshot_id = $1
              ORDER BY channel_id",
        )
        .bind(snapshot_id)
        .fetch_all(pool),
        sqlx::query(
            "SELECT guild_id, role_id, name, color, hoist, mentionable, managed,
                    permissions_bitmask, position
               FROM server_config.live_snapshot_roles
              WHERE snapshot_id = $1
              ORDER BY role_id",
        )
        .bind(snapshot_id)
        .fetch_all(pool),
    );
    for row in categories? {
        let category = CategorySpec {
            guild_id: i64_to_id(row.try_get::<i64, _>("guild_id")?),
            category_id: i64_to_id(row.try_get::<i64, _>("category_id")?),
            name: row.try_get("name")?,
            position: row.try_get("position")?,
        };
        model.categories.insert(category.category_id, category);
    }

    for row in channels? {
        let channel = channel_from_row(&row)?;
        model.channels.insert(channel.channel_id, channel);
    }

    for row in roles? {
        let role = role_from_row(&row)?;
        model.roles.insert(role.role_id, role);
    }

    let (overwrites, messages) = tokio::join!(
        sqlx::query(
            "SELECT guild_id, channel_id, target_type, target_id, allow_bits, deny_bits
               FROM server_config.live_snapshot_permission_overwrites
              WHERE snapshot_id = $1
              ORDER BY channel_id, target_type, target_id",
        )
        .bind(snapshot_id)
        .fetch_all(pool),
        sqlx::query(
            "SELECT guild_id, channel_id, message_key, message_kind, message_id, observed_hash
               FROM server_config.live_snapshot_bot_messages
              WHERE snapshot_id = $1
              ORDER BY channel_id, message_key",
        )
        .bind(snapshot_id)
        .fetch_all(pool),
    );
    for row in overwrites? {
        let overwrite = overwrite_from_row(&row)?;
        model.overwrites.insert(overwrite.key.clone(), overwrite);
    }

    for row in messages? {
        let message = BotMessageSpec {
            guild_id: i64_to_id(row.try_get::<i64, _>("guild_id")?),
            channel_id: i64_to_id(row.try_get::<i64, _>("channel_id")?),
            message_key: row.try_get("message_key")?,
            message_kind: row.try_get("message_kind")?,
            message_id: optional_u64(row.try_get::<Option<i64>, _>("message_id")?),
            content_hash: row.try_get("observed_hash")?,
        };
        model
            .bot_messages
            .insert((message.channel_id, message.message_key.clone()), message);
    }

    Ok(model)
}

pub async fn load_dynamic_namespaces(
    pool: &PgPool,
    guild_id: DiscordId,
) -> Result<Vec<DynamicNamespace>> {
    let rows = sqlx::query(
        "SELECT namespace_id, namespace_key, system_name, match_rule_type, match_rule::text AS match_rule
           FROM server_config.dynamic_namespaces
          WHERE guild_id = $1 AND active
          ORDER BY namespace_key",
    )
    .bind(id_to_i64(guild_id)?)
    .fetch_all(pool)
    .await?;

    rows.into_iter()
        .map(|row| {
            let rule_type: String = row.try_get("match_rule_type")?;
            let rule_text: String = row.try_get("match_rule")?;
            let rule_json: Value = serde_json::from_str(&rule_text)?;
            Ok(DynamicNamespace {
                namespace_id: Some(row.try_get("namespace_id")?),
                namespace_key: row.try_get("namespace_key")?,
                system_name: row.try_get("system_name")?,
                match_rule: namespace_match_from_db(&rule_type, &rule_json)?,
            })
        })
        .collect()
}

pub async fn load_documented_exceptions(
    pool: &PgPool,
    guild_id: DiscordId,
) -> Result<Vec<DocumentedException>> {
    let rows = sqlx::query(
        "SELECT exception_id, exception_key, object_kind, channel_id, target_type, target_id,
                allow_bits, deny_bits, reason
           FROM server_config.documented_exceptions
          WHERE guild_id = $1 AND active
          ORDER BY exception_key",
    )
    .bind(id_to_i64(guild_id)?)
    .fetch_all(pool)
    .await?;

    rows.into_iter()
        .map(|row| {
            let target_type: Option<String> = row.try_get("target_type")?;
            Ok(DocumentedException {
                exception_id: Some(row.try_get("exception_id")?),
                exception_key: row.try_get("exception_key")?,
                object_kind: ObjectKind::from_db(
                    row.try_get::<String, _>("object_kind")?.as_str(),
                )?,
                channel_id: optional_u64(row.try_get::<Option<i64>, _>("channel_id")?),
                target_kind: target_type
                    .as_deref()
                    .map(TargetKind::from_db)
                    .transpose()?,
                target_id: optional_u64(row.try_get::<Option<i64>, _>("target_id")?),
                allow_bits: optional_bitmask(row.try_get::<Option<i64>, _>("allow_bits")?),
                deny_bits: optional_bitmask(row.try_get::<Option<i64>, _>("deny_bits")?),
                reason: row.try_get("reason")?,
            })
        })
        .collect()
}

pub async fn persist_diff_preview(
    pool: &PgPool,
    snapshot_id: Option<i64>,
    diff: &ServerDiff,
    created_by_user_id: Option<DiscordId>,
) -> Result<DiffPreview> {
    let diff_json = serde_json::to_string(diff)?;
    let diff_hash = diff_hash(diff)?;
    let human_summary = format::human_summary(diff);
    let (preview_id, created_snapshot_id, created_at): (i64, Option<i64>, DateTime<Utc>) =
        sqlx::query_as(
            "INSERT INTO server_config.diff_previews
         (guild_id, snapshot_id, diff_hash, diff_json, human_summary, created_by_user_id)
         VALUES ($1, $2, $3, $4::text::jsonb, $5, $6)
         ON CONFLICT (guild_id, diff_hash)
         DO UPDATE SET snapshot_id = EXCLUDED.snapshot_id,
                       diff_json = EXCLUDED.diff_json,
                       human_summary = EXCLUDED.human_summary,
                       created_by_user_id = EXCLUDED.created_by_user_id,
                       created_at = now()
         RETURNING preview_id, snapshot_id, created_at",
        )
        .bind(id_to_i64(diff.guild_id)?)
        .bind(snapshot_id)
        .bind(&diff_hash)
        .bind(diff_json)
        .bind(&human_summary)
        .bind(optional_id(created_by_user_id)?)
        .fetch_one(pool)
        .await?;

    Ok(DiffPreview {
        preview_id,
        guild_id: diff.guild_id,
        snapshot_id: created_snapshot_id,
        created_at,
        diff_hash,
        human_summary,
        diff: diff.clone(),
    })
}

pub(crate) async fn load_preview(pool: &PgPool, preview_id: i64) -> Result<DiffPreview> {
    let row = sqlx::query(
        "SELECT preview_id, guild_id, snapshot_id, diff_hash, diff_json::text AS diff_json, human_summary
                , created_at
           FROM server_config.diff_previews
          WHERE preview_id = $1",
    )
    .bind(preview_id)
    .fetch_optional(pool)
    .await?
    .ok_or(ServerAsCodeError::PreviewNotFound(preview_id))?;

    let diff_json: String = row.try_get("diff_json")?;
    let diff = serde_json::from_str(&diff_json)?;
    let stored_hash: String = row.try_get("diff_hash")?;
    let recomputed_hash = diff_hash(&diff)?;
    if stored_hash != recomputed_hash {
        return Err(ServerAsCodeError::DiffHashMismatch {
            expected: stored_hash,
            actual: recomputed_hash,
        });
    }
    Ok(DiffPreview {
        preview_id: row.try_get("preview_id")?,
        guild_id: i64_to_id(row.try_get::<i64, _>("guild_id")?),
        snapshot_id: row.try_get("snapshot_id")?,
        created_at: row.try_get("created_at")?,
        diff_hash: stored_hash,
        human_summary: row.try_get("human_summary")?,
        diff,
    })
}

pub(crate) async fn preview_is_expired(
    pool: &PgPool,
    preview_id: i64,
    max_age_minutes: i64,
) -> Result<bool> {
    let expired = sqlx::query_scalar(
        "SELECT (now() - created_at) > ($2::double precision * interval '1 minute') AS preview_expired
           FROM server_config.diff_previews
          WHERE preview_id = $1",
    )
    .bind(preview_id)
    .bind(max_age_minutes as f64)
    .fetch_optional(pool)
    .await?
    .ok_or(ServerAsCodeError::PreviewNotFound(preview_id))?;
    Ok(expired)
}

pub(crate) fn diff_hash(diff: &ServerDiff) -> Result<String> {
    let json = serde_json::to_vec(diff)?;
    let digest = Sha256::digest(json);
    Ok(hex::encode(digest))
}

pub(crate) async fn record_created_object_id(
    pool: &PgPool,
    change: &DiffChange,
    created_id: DiscordId,
) -> Result<()> {
    if change.action != DiffAction::Create || change.object.object_id == created_id {
        return Ok(());
    }

    let guild_id = id_to_i64(change.object.guild_id)?;
    let old_id = id_to_i64(change.object.object_id)?;
    let new_id = id_to_i64(created_id)?;
    let mut tx = pool.begin().await?;

    match change.object.kind {
        ObjectKind::Category => {
            sqlx::query(
                "UPDATE server_config.desired_categories
                    SET category_id = $3,
                        updated_at = now()
                  WHERE guild_id = $1 AND category_id = $2",
            )
            .bind(guild_id)
            .bind(old_id)
            .bind(new_id)
            .execute(&mut *tx)
            .await?;
            sqlx::query(
                "UPDATE server_config.desired_channels
                    SET parent_category_id = $3,
                        updated_at = now()
                  WHERE guild_id = $1 AND parent_category_id = $2",
            )
            .bind(guild_id)
            .bind(old_id)
            .bind(new_id)
            .execute(&mut *tx)
            .await?;
            sqlx::query(
                "UPDATE server_config.desired_permission_overwrites
                    SET channel_id = $3,
                        updated_at = now()
                  WHERE guild_id = $1 AND channel_id = $2",
            )
            .bind(guild_id)
            .bind(old_id)
            .bind(new_id)
            .execute(&mut *tx)
            .await?;
        }
        ObjectKind::Channel => {
            sqlx::query(
                "UPDATE server_config.desired_channels
                    SET channel_id = $3,
                        updated_at = now()
                  WHERE guild_id = $1 AND channel_id = $2",
            )
            .bind(guild_id)
            .bind(old_id)
            .bind(new_id)
            .execute(&mut *tx)
            .await?;
            sqlx::query(
                "UPDATE server_config.desired_permission_overwrites
                    SET channel_id = $3,
                        updated_at = now()
                  WHERE guild_id = $1 AND channel_id = $2",
            )
            .bind(guild_id)
            .bind(old_id)
            .bind(new_id)
            .execute(&mut *tx)
            .await?;
            sqlx::query(
                "UPDATE server_config.desired_bot_messages
                    SET channel_id = $3,
                        updated_at = now()
                  WHERE guild_id = $1 AND channel_id = $2",
            )
            .bind(guild_id)
            .bind(old_id)
            .bind(new_id)
            .execute(&mut *tx)
            .await?;
        }
        ObjectKind::Role => {
            sqlx::query(
                "UPDATE server_config.desired_roles
                    SET role_id = $3,
                        updated_at = now()
                  WHERE guild_id = $1 AND role_id = $2",
            )
            .bind(guild_id)
            .bind(old_id)
            .bind(new_id)
            .execute(&mut *tx)
            .await?;
            sqlx::query(
                "UPDATE server_config.desired_permission_overwrites
                    SET target_id = $3,
                        updated_at = now()
                  WHERE guild_id = $1 AND target_type = 'role' AND target_id = $2",
            )
            .bind(guild_id)
            .bind(old_id)
            .bind(new_id)
            .execute(&mut *tx)
            .await?;
        }
        ObjectKind::PermissionOverwrite | ObjectKind::BotMessage => {}
    }

    tx.commit().await?;
    Ok(())
}

pub async fn adopt_change(
    pool: &PgPool,
    snapshot_id: i64,
    change: &DiffChange,
    adopted_by_user_id: Option<DiscordId>,
) -> Result<()> {
    let mut tx = pool.begin().await?;
    match change.action {
        DiffAction::Create => delete_desired_object(&mut tx, change).await?,
        DiffAction::Update | DiffAction::Delete => {
            upsert_actual_as_desired(&mut tx, change).await?
        }
    }

    sqlx::query(
        "INSERT INTO server_config.adoption_events
         (guild_id, snapshot_id, adopted_by_user_id, object_kind, object_id, adopted_diff)
         VALUES ($1, $2, $3, $4, $5, $6::text::jsonb)",
    )
    .bind(id_to_i64(change.object.guild_id)?)
    .bind(snapshot_id)
    .bind(optional_id(adopted_by_user_id)?)
    .bind(change.object.kind.as_db())
    .bind(id_to_i64(change.object.object_id)?)
    .bind(serde_json::to_string(&diff_json(change))?)
    .execute(&mut *tx)
    .await?;

    tx.commit().await?;
    Ok(())
}

async fn upsert_actual_as_desired(
    tx: &mut sqlx::Transaction<'_, sqlx::Postgres>,
    change: &DiffChange,
) -> Result<()> {
    let Some(actual) = &change.actual else {
        return Ok(());
    };
    match change.object.kind {
        ObjectKind::Category => {
            let spec: CategorySpec = serde_json::from_value(actual.clone())?;
            sqlx::query(
                "INSERT INTO server_config.desired_categories
                 (guild_id, category_id, name, position)
                 VALUES ($1, $2, $3, $4)
                 ON CONFLICT (guild_id, category_id)
                 DO UPDATE SET name = EXCLUDED.name,
                               position = EXCLUDED.position,
                               updated_at = now()",
            )
            .bind(id_to_i64(spec.guild_id)?)
            .bind(id_to_i64(spec.category_id)?)
            .bind(spec.name)
            .bind(spec.position)
            .execute(&mut **tx)
            .await?;
        }
        ObjectKind::Channel => {
            let spec: ChannelSpec = serde_json::from_value(actual.clone())?;
            upsert_desired_channels(tx, vec![ChannelRow::new(&spec)?]).await?;
        }
        ObjectKind::Role => {
            let spec: RoleSpec = serde_json::from_value(actual.clone())?;
            sqlx::query(
                "INSERT INTO server_config.desired_roles
                 (guild_id, role_id, name, color, hoist, mentionable, managed, permissions_bitmask, position)
                 VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9)
                 ON CONFLICT (guild_id, role_id)
                 DO UPDATE SET name = EXCLUDED.name,
                               color = EXCLUDED.color,
                               hoist = EXCLUDED.hoist,
                               mentionable = EXCLUDED.mentionable,
                               managed = EXCLUDED.managed,
                               permissions_bitmask = EXCLUDED.permissions_bitmask,
                               position = EXCLUDED.position,
                               updated_at = now()",
            )
            .bind(id_to_i64(spec.guild_id)?)
            .bind(id_to_i64(spec.role_id)?)
            .bind(spec.name)
            .bind(spec.color)
            .bind(spec.hoist)
            .bind(spec.mentionable)
            .bind(spec.managed)
            .bind(bitmask_to_i64(spec.permissions_bitmask)?)
            .bind(spec.position)
            .execute(&mut **tx)
            .await?;
        }
        ObjectKind::PermissionOverwrite => {
            let spec: PermissionOverwriteSpec = serde_json::from_value(actual.clone())?;
            sqlx::query(
                "INSERT INTO server_config.desired_permission_overwrites
                 (guild_id, channel_id, target_type, target_id, allow_bits, deny_bits)
                 VALUES ($1, $2, $3, $4, $5, $6)
                 ON CONFLICT (guild_id, channel_id, target_type, target_id)
                 DO UPDATE SET allow_bits = EXCLUDED.allow_bits,
                               deny_bits = EXCLUDED.deny_bits,
                               updated_at = now()",
            )
            .bind(id_to_i64(spec.guild_id)?)
            .bind(id_to_i64(spec.key.channel_id)?)
            .bind(spec.key.target_kind.as_db())
            .bind(id_to_i64(spec.key.target_id)?)
            .bind(bitmask_to_i64(spec.allow_bits)?)
            .bind(bitmask_to_i64(spec.deny_bits)?)
            .execute(&mut **tx)
            .await?;
        }
        ObjectKind::BotMessage => {
            let spec: BotMessageSpec = serde_json::from_value(actual.clone())?;
            sqlx::query(
                "INSERT INTO server_config.desired_bot_messages
                 (guild_id, channel_id, message_key, message_kind, message_id, expected_hash)
                 VALUES ($1, $2, $3, $4, $5, $6)
                 ON CONFLICT (guild_id, channel_id, message_key)
                 DO UPDATE SET message_kind = EXCLUDED.message_kind,
                               message_id = EXCLUDED.message_id,
                               expected_hash = EXCLUDED.expected_hash,
                               updated_at = now()",
            )
            .bind(id_to_i64(spec.guild_id)?)
            .bind(id_to_i64(spec.channel_id)?)
            .bind(spec.message_key)
            .bind(spec.message_kind)
            .bind(optional_id(spec.message_id)?)
            .bind(spec.content_hash)
            .execute(&mut **tx)
            .await?;
        }
    }
    Ok(())
}

async fn delete_desired_object(
    tx: &mut sqlx::Transaction<'_, sqlx::Postgres>,
    change: &DiffChange,
) -> Result<()> {
    match change.object.kind {
        ObjectKind::Category => {
            sqlx::query(
                "DELETE FROM server_config.desired_permission_overwrites overwrites
                  USING server_config.desired_channels channels
                 WHERE overwrites.guild_id = channels.guild_id
                   AND overwrites.channel_id = channels.channel_id
                   AND channels.guild_id = $1
                   AND channels.parent_category_id = $2",
            )
            .bind(id_to_i64(change.object.guild_id)?)
            .bind(id_to_i64(change.object.object_id)?)
            .execute(&mut **tx)
            .await?;
            sqlx::query(
                "DELETE FROM server_config.desired_bot_messages messages
                  USING server_config.desired_channels channels
                 WHERE messages.guild_id = channels.guild_id
                   AND messages.channel_id = channels.channel_id
                   AND channels.guild_id = $1
                   AND channels.parent_category_id = $2",
            )
            .bind(id_to_i64(change.object.guild_id)?)
            .bind(id_to_i64(change.object.object_id)?)
            .execute(&mut **tx)
            .await?;
            sqlx::query(
                "DELETE FROM server_config.desired_channels
                  WHERE guild_id = $1 AND parent_category_id = $2",
            )
            .bind(id_to_i64(change.object.guild_id)?)
            .bind(id_to_i64(change.object.object_id)?)
            .execute(&mut **tx)
            .await?;
            sqlx::query(
                "DELETE FROM server_config.desired_categories WHERE guild_id = $1 AND category_id = $2",
            )
            .bind(id_to_i64(change.object.guild_id)?)
            .bind(id_to_i64(change.object.object_id)?)
            .execute(&mut **tx)
            .await?;
        }
        ObjectKind::Channel => {
            sqlx::query(
                "DELETE FROM server_config.desired_permission_overwrites
                  WHERE guild_id = $1 AND channel_id = $2",
            )
            .bind(id_to_i64(change.object.guild_id)?)
            .bind(id_to_i64(change.object.object_id)?)
            .execute(&mut **tx)
            .await?;
            sqlx::query(
                "DELETE FROM server_config.desired_bot_messages
                  WHERE guild_id = $1 AND channel_id = $2",
            )
            .bind(id_to_i64(change.object.guild_id)?)
            .bind(id_to_i64(change.object.object_id)?)
            .execute(&mut **tx)
            .await?;
            sqlx::query(
                "DELETE FROM server_config.desired_channels WHERE guild_id = $1 AND channel_id = $2",
            )
            .bind(id_to_i64(change.object.guild_id)?)
            .bind(id_to_i64(change.object.object_id)?)
            .execute(&mut **tx)
            .await?;
        }
        ObjectKind::Role => {
            sqlx::query(
                "DELETE FROM server_config.desired_permission_overwrites
                  WHERE guild_id = $1 AND target_type = 'role' AND target_id = $2",
            )
            .bind(id_to_i64(change.object.guild_id)?)
            .bind(id_to_i64(change.object.object_id)?)
            .execute(&mut **tx)
            .await?;
            sqlx::query(
                "DELETE FROM server_config.desired_roles WHERE guild_id = $1 AND role_id = $2",
            )
            .bind(id_to_i64(change.object.guild_id)?)
            .bind(id_to_i64(change.object.object_id)?)
            .execute(&mut **tx)
            .await?;
        }
        ObjectKind::PermissionOverwrite => {
            let Some(target_kind) = change.object.target_kind else {
                return Ok(());
            };
            let Some(target_id) = change.object.target_id else {
                return Ok(());
            };
            sqlx::query(
                "DELETE FROM server_config.desired_permission_overwrites
                  WHERE guild_id = $1 AND channel_id = $2 AND target_type = $3 AND target_id = $4",
            )
            .bind(id_to_i64(change.object.guild_id)?)
            .bind(id_to_i64(change.object.object_id)?)
            .bind(target_kind.as_db())
            .bind(id_to_i64(target_id)?)
            .execute(&mut **tx)
            .await?;
        }
        ObjectKind::BotMessage => {
            let Some(message_key) = &change.object.message_key else {
                return Ok(());
            };
            sqlx::query(
                "DELETE FROM server_config.desired_bot_messages
                  WHERE guild_id = $1 AND channel_id = $2 AND message_key = $3",
            )
            .bind(id_to_i64(change.object.guild_id)?)
            .bind(id_to_i64(change.object.object_id)?)
            .bind(message_key)
            .execute(&mut **tx)
            .await?;
        }
    }
    Ok(())
}

fn collect_rows<S, R>(
    specs: impl IntoIterator<Item = S>,
    row: impl Fn(S) -> Result<R>,
) -> Result<Vec<R>> {
    specs.into_iter().map(row).collect()
}

pub(crate) fn column<'a, R, V>(rows: &'a [R], value: impl Fn(&'a R) -> V) -> Vec<V> {
    rows.iter().map(value).collect()
}

pub(crate) fn last_wins<R, K: Eq + Hash>(rows: Vec<R>, key: impl Fn(&R) -> K) -> Vec<R> {
    let mut positions = HashMap::with_capacity(rows.len());
    let mut unique = Vec::with_capacity(rows.len());
    for row in rows {
        match positions.entry(key(&row)) {
            Entry::Occupied(position) => unique[*position.get()] = row,
            Entry::Vacant(position) => {
                position.insert(unique.len());
                unique.push(row);
            }
        }
    }
    unique
}

struct CategoryRow<'a> {
    guild_id: i64,
    category_id: i64,
    name: &'a str,
    position: i32,
}

impl<'a> CategoryRow<'a> {
    fn new(spec: &'a CategorySpec) -> Result<Self> {
        Ok(Self {
            guild_id: id_to_i64(spec.guild_id)?,
            category_id: id_to_i64(spec.category_id)?,
            name: &spec.name,
            position: spec.position,
        })
    }
}

struct ChannelRow<'a> {
    guild_id: i64,
    channel_id: i64,
    name: &'a str,
    channel_type: &'a str,
    topic: Option<&'a str>,
    position: i32,
    parent_category_id: Option<i64>,
    nsfw: bool,
    bitrate: Option<i32>,
    user_limit: Option<i32>,
    rate_limit_per_user: Option<i32>,
    default_auto_archive_duration: Option<i32>,
    status: Option<&'a str>,
}

impl<'a> ChannelRow<'a> {
    fn new(spec: &'a ChannelSpec) -> Result<Self> {
        Ok(Self {
            guild_id: id_to_i64(spec.guild_id)?,
            channel_id: id_to_i64(spec.channel_id)?,
            name: &spec.name,
            channel_type: spec.kind.as_db(),
            topic: spec.topic.as_deref(),
            position: spec.position,
            parent_category_id: optional_id(spec.parent_category_id)?,
            nsfw: spec.nsfw,
            bitrate: spec.bitrate,
            user_limit: spec.user_limit,
            rate_limit_per_user: spec.rate_limit_per_user,
            default_auto_archive_duration: spec.default_auto_archive_duration,
            status: spec.status.as_deref(),
        })
    }
}

struct RoleRow<'a> {
    guild_id: i64,
    role_id: i64,
    name: &'a str,
    color: i32,
    hoist: bool,
    mentionable: bool,
    managed: bool,
    permissions_bitmask: i64,
    position: i32,
}

impl<'a> RoleRow<'a> {
    fn new(spec: &'a RoleSpec) -> Result<Self> {
        Ok(Self {
            guild_id: id_to_i64(spec.guild_id)?,
            role_id: id_to_i64(spec.role_id)?,
            name: &spec.name,
            color: spec.color,
            hoist: spec.hoist,
            mentionable: spec.mentionable,
            managed: spec.managed,
            permissions_bitmask: bitmask_to_i64(spec.permissions_bitmask)?,
            position: spec.position,
        })
    }
}

struct OverwriteRow<'a> {
    guild_id: i64,
    channel_id: i64,
    target_type: &'a str,
    target_id: i64,
    allow_bits: i64,
    deny_bits: i64,
}

impl<'a> OverwriteRow<'a> {
    fn new(spec: &'a PermissionOverwriteSpec) -> Result<Self> {
        Ok(Self {
            guild_id: id_to_i64(spec.guild_id)?,
            channel_id: id_to_i64(spec.key.channel_id)?,
            target_type: spec.key.target_kind.as_db(),
            target_id: id_to_i64(spec.key.target_id)?,
            allow_bits: bitmask_to_i64(spec.allow_bits)?,
            deny_bits: bitmask_to_i64(spec.deny_bits)?,
        })
    }
}

struct BotMessageRow<'a> {
    guild_id: i64,
    channel_id: i64,
    message_key: &'a str,
    message_kind: &'a str,
    message_id: Option<i64>,
    expected_hash: Option<&'a str>,
}

impl<'a> BotMessageRow<'a> {
    fn new(spec: &'a BotMessageSpec) -> Result<Self> {
        Ok(Self {
            guild_id: id_to_i64(spec.guild_id)?,
            channel_id: id_to_i64(spec.channel_id)?,
            message_key: &spec.message_key,
            message_kind: &spec.message_kind,
            message_id: optional_id(spec.message_id)?,
            expected_hash: spec.content_hash.as_deref(),
        })
    }
}

async fn insert_snapshot_categories(
    tx: &mut Transaction<'_, Postgres>,
    snapshot_id: i64,
    captured_at: DateTime<Utc>,
    rows: &[CategoryRow<'_>],
) -> Result<()> {
    for rows in rows.chunks(BULK_ROWS) {
        sqlx::query(
            "INSERT INTO server_config.live_snapshot_categories
             (snapshot_id, captured_at, guild_id, category_id, name, position)
             SELECT $1::bigint, $2::timestamptz, input.*
               FROM UNNEST($3::bigint[], $4::bigint[], $5::text[], $6::integer[])
                 AS input(guild_id, category_id, name, position)",
        )
        .bind(snapshot_id)
        .bind(captured_at)
        .bind(column(rows, |row| row.guild_id))
        .bind(column(rows, |row| row.category_id))
        .bind(column(rows, |row| row.name))
        .bind(column(rows, |row| row.position))
        .execute(&mut **tx)
        .await?;
    }
    Ok(())
}

async fn insert_snapshot_channels(
    tx: &mut Transaction<'_, Postgres>,
    snapshot_id: i64,
    captured_at: DateTime<Utc>,
    rows: &[ChannelRow<'_>],
) -> Result<()> {
    for rows in rows.chunks(BULK_ROWS) {
        sqlx::query(
            "INSERT INTO server_config.live_snapshot_channels
             (snapshot_id, captured_at, guild_id, channel_id, name, channel_type, topic, position,
               parent_category_id, nsfw, bitrate, user_limit, rate_limit_per_user,
               default_auto_archive_duration, status)
             SELECT $1::bigint, $2::timestamptz, input.*
               FROM UNNEST($3::bigint[], $4::bigint[], $5::text[], $6::text[], $7::text[],
                 $8::integer[], $9::bigint[], $10::boolean[], $11::integer[], $12::integer[],
                 $13::integer[], $14::integer[], $15::text[])
                 AS input(guild_id, channel_id, name, channel_type, topic, position,
                   parent_category_id, nsfw, bitrate, user_limit, rate_limit_per_user,
                   default_auto_archive_duration, status)",
        )
        .bind(snapshot_id)
        .bind(captured_at)
        .bind(column(rows, |row| row.guild_id))
        .bind(column(rows, |row| row.channel_id))
        .bind(column(rows, |row| row.name))
        .bind(column(rows, |row| row.channel_type))
        .bind(column(rows, |row| row.topic))
        .bind(column(rows, |row| row.position))
        .bind(column(rows, |row| row.parent_category_id))
        .bind(column(rows, |row| row.nsfw))
        .bind(column(rows, |row| row.bitrate))
        .bind(column(rows, |row| row.user_limit))
        .bind(column(rows, |row| row.rate_limit_per_user))
        .bind(column(rows, |row| row.default_auto_archive_duration))
        .bind(column(rows, |row| row.status))
        .execute(&mut **tx)
        .await?;
    }
    Ok(())
}

async fn insert_snapshot_roles(
    tx: &mut Transaction<'_, Postgres>,
    snapshot_id: i64,
    captured_at: DateTime<Utc>,
    rows: &[RoleRow<'_>],
) -> Result<()> {
    for rows in rows.chunks(BULK_ROWS) {
        sqlx::query(
            "INSERT INTO server_config.live_snapshot_roles
             (snapshot_id, captured_at, guild_id, role_id, name, color, hoist, mentionable,
               managed, permissions_bitmask, position)
             SELECT $1::bigint, $2::timestamptz, input.*
               FROM UNNEST($3::bigint[], $4::bigint[], $5::text[], $6::integer[], $7::boolean[],
                 $8::boolean[], $9::boolean[], $10::bigint[], $11::integer[])
                 AS input(guild_id, role_id, name, color, hoist, mentionable, managed,
                   permissions_bitmask, position)",
        )
        .bind(snapshot_id)
        .bind(captured_at)
        .bind(column(rows, |row| row.guild_id))
        .bind(column(rows, |row| row.role_id))
        .bind(column(rows, |row| row.name))
        .bind(column(rows, |row| row.color))
        .bind(column(rows, |row| row.hoist))
        .bind(column(rows, |row| row.mentionable))
        .bind(column(rows, |row| row.managed))
        .bind(column(rows, |row| row.permissions_bitmask))
        .bind(column(rows, |row| row.position))
        .execute(&mut **tx)
        .await?;
    }
    Ok(())
}

async fn insert_snapshot_overwrites(
    tx: &mut Transaction<'_, Postgres>,
    snapshot_id: i64,
    captured_at: DateTime<Utc>,
    rows: &[OverwriteRow<'_>],
) -> Result<()> {
    for rows in rows.chunks(BULK_ROWS) {
        sqlx::query(
            "INSERT INTO server_config.live_snapshot_permission_overwrites
             (snapshot_id, captured_at, guild_id, channel_id, target_type, target_id, allow_bits, deny_bits)
             SELECT $1::bigint, $2::timestamptz, input.*
               FROM UNNEST($3::bigint[], $4::bigint[], $5::text[], $6::bigint[], $7::bigint[],
                 $8::bigint[])
                 AS input(guild_id, channel_id, target_type, target_id, allow_bits, deny_bits)",
        )
        .bind(snapshot_id)
        .bind(captured_at)
        .bind(column(rows, |row| row.guild_id))
        .bind(column(rows, |row| row.channel_id))
        .bind(column(rows, |row| row.target_type))
        .bind(column(rows, |row| row.target_id))
        .bind(column(rows, |row| row.allow_bits))
        .bind(column(rows, |row| row.deny_bits))
        .execute(&mut **tx)
        .await?;
    }
    Ok(())
}

async fn upsert_desired_categories(
    tx: &mut Transaction<'_, Postgres>,
    rows: Vec<CategoryRow<'_>>,
) -> Result<()> {
    let rows = last_wins(rows, |row| (row.guild_id, row.category_id));
    for rows in rows.chunks(BULK_ROWS) {
        sqlx::query(
            "INSERT INTO server_config.desired_categories
             (guild_id, category_id, name, position)
             SELECT input.*
               FROM UNNEST($1::bigint[], $2::bigint[], $3::text[], $4::integer[])
                 AS input(guild_id, category_id, name, position)
             ON CONFLICT (guild_id, category_id)
             DO UPDATE SET name = EXCLUDED.name,
                           position = EXCLUDED.position,
                           updated_at = now()",
        )
        .bind(column(rows, |row| row.guild_id))
        .bind(column(rows, |row| row.category_id))
        .bind(column(rows, |row| row.name))
        .bind(column(rows, |row| row.position))
        .execute(&mut **tx)
        .await?;
    }
    Ok(())
}

async fn upsert_desired_channels(
    tx: &mut Transaction<'_, Postgres>,
    rows: Vec<ChannelRow<'_>>,
) -> Result<()> {
    let rows = last_wins(rows, |row| (row.guild_id, row.channel_id));
    for rows in rows.chunks(BULK_ROWS) {
        sqlx::query(
            "INSERT INTO server_config.desired_channels
             (guild_id, channel_id, name, channel_type, topic, position, parent_category_id, nsfw,
               bitrate, user_limit, rate_limit_per_user, default_auto_archive_duration, status)
             SELECT input.*
               FROM UNNEST($1::bigint[], $2::bigint[], $3::text[], $4::text[], $5::text[],
                 $6::integer[], $7::bigint[], $8::boolean[], $9::integer[], $10::integer[],
                 $11::integer[], $12::integer[], $13::text[])
                 AS input(guild_id, channel_id, name, channel_type, topic, position,
                   parent_category_id, nsfw, bitrate, user_limit, rate_limit_per_user,
                   default_auto_archive_duration, status)
             ON CONFLICT (guild_id, channel_id)
             DO UPDATE SET name = EXCLUDED.name,
                           channel_type = EXCLUDED.channel_type,
                           topic = EXCLUDED.topic,
                           position = EXCLUDED.position,
                           parent_category_id = EXCLUDED.parent_category_id,
                           nsfw = EXCLUDED.nsfw,
                           bitrate = EXCLUDED.bitrate,
                           user_limit = EXCLUDED.user_limit,
                           rate_limit_per_user = EXCLUDED.rate_limit_per_user,
                           default_auto_archive_duration = EXCLUDED.default_auto_archive_duration,
                           status = EXCLUDED.status,
                           updated_at = now()",
        )
        .bind(column(rows, |row| row.guild_id))
        .bind(column(rows, |row| row.channel_id))
        .bind(column(rows, |row| row.name))
        .bind(column(rows, |row| row.channel_type))
        .bind(column(rows, |row| row.topic))
        .bind(column(rows, |row| row.position))
        .bind(column(rows, |row| row.parent_category_id))
        .bind(column(rows, |row| row.nsfw))
        .bind(column(rows, |row| row.bitrate))
        .bind(column(rows, |row| row.user_limit))
        .bind(column(rows, |row| row.rate_limit_per_user))
        .bind(column(rows, |row| row.default_auto_archive_duration))
        .bind(column(rows, |row| row.status))
        .execute(&mut **tx)
        .await?;
    }
    Ok(())
}

async fn upsert_desired_roles(
    tx: &mut Transaction<'_, Postgres>,
    rows: Vec<RoleRow<'_>>,
) -> Result<()> {
    let rows = last_wins(rows, |row| (row.guild_id, row.role_id));
    for rows in rows.chunks(BULK_ROWS) {
        sqlx::query(
            "INSERT INTO server_config.desired_roles
             (guild_id, role_id, name, color, hoist, mentionable, managed, permissions_bitmask,
               position)
             SELECT input.*
               FROM UNNEST($1::bigint[], $2::bigint[], $3::text[], $4::integer[], $5::boolean[],
                 $6::boolean[], $7::boolean[], $8::bigint[], $9::integer[])
                 AS input(guild_id, role_id, name, color, hoist, mentionable, managed,
                   permissions_bitmask, position)
             ON CONFLICT (guild_id, role_id)
             DO UPDATE SET name = EXCLUDED.name,
                           color = EXCLUDED.color,
                           hoist = EXCLUDED.hoist,
                           mentionable = EXCLUDED.mentionable,
                           managed = EXCLUDED.managed,
                           permissions_bitmask = EXCLUDED.permissions_bitmask,
                           position = EXCLUDED.position,
                           updated_at = now()",
        )
        .bind(column(rows, |row| row.guild_id))
        .bind(column(rows, |row| row.role_id))
        .bind(column(rows, |row| row.name))
        .bind(column(rows, |row| row.color))
        .bind(column(rows, |row| row.hoist))
        .bind(column(rows, |row| row.mentionable))
        .bind(column(rows, |row| row.managed))
        .bind(column(rows, |row| row.permissions_bitmask))
        .bind(column(rows, |row| row.position))
        .execute(&mut **tx)
        .await?;
    }
    Ok(())
}

async fn upsert_desired_overwrites(
    tx: &mut Transaction<'_, Postgres>,
    rows: Vec<OverwriteRow<'_>>,
) -> Result<()> {
    let rows = last_wins(rows, |row| {
        (row.guild_id, row.channel_id, row.target_type, row.target_id)
    });
    for rows in rows.chunks(BULK_ROWS) {
        sqlx::query(
            "INSERT INTO server_config.desired_permission_overwrites
             (guild_id, channel_id, target_type, target_id, allow_bits, deny_bits)
             SELECT input.*
               FROM UNNEST($1::bigint[], $2::bigint[], $3::text[], $4::bigint[], $5::bigint[],
                 $6::bigint[])
                 AS input(guild_id, channel_id, target_type, target_id, allow_bits, deny_bits)
             ON CONFLICT (guild_id, channel_id, target_type, target_id)
             DO UPDATE SET allow_bits = EXCLUDED.allow_bits,
                           deny_bits = EXCLUDED.deny_bits,
                           updated_at = now()",
        )
        .bind(column(rows, |row| row.guild_id))
        .bind(column(rows, |row| row.channel_id))
        .bind(column(rows, |row| row.target_type))
        .bind(column(rows, |row| row.target_id))
        .bind(column(rows, |row| row.allow_bits))
        .bind(column(rows, |row| row.deny_bits))
        .execute(&mut **tx)
        .await?;
    }
    Ok(())
}

async fn upsert_desired_bot_messages(
    tx: &mut Transaction<'_, Postgres>,
    rows: Vec<BotMessageRow<'_>>,
) -> Result<()> {
    let rows = last_wins(rows, |row| (row.guild_id, row.channel_id, row.message_key));
    for rows in rows.chunks(BULK_ROWS) {
        sqlx::query(
            "INSERT INTO server_config.desired_bot_messages
             (guild_id, channel_id, message_key, message_kind, message_id, expected_hash)
             SELECT input.*
               FROM UNNEST($1::bigint[], $2::bigint[], $3::text[], $4::text[], $5::bigint[],
                 $6::text[])
                 AS input(guild_id, channel_id, message_key, message_kind, message_id,
                   expected_hash)
             ON CONFLICT (guild_id, channel_id, message_key)
             DO UPDATE SET message_kind = EXCLUDED.message_kind,
                           message_id = EXCLUDED.message_id,
                           expected_hash = EXCLUDED.expected_hash,
                           updated_at = now()",
        )
        .bind(column(rows, |row| row.guild_id))
        .bind(column(rows, |row| row.channel_id))
        .bind(column(rows, |row| row.message_key))
        .bind(column(rows, |row| row.message_kind))
        .bind(column(rows, |row| row.message_id))
        .bind(column(rows, |row| row.expected_hash))
        .execute(&mut **tx)
        .await?;
    }
    Ok(())
}

async fn delete_absent_desired_rows(
    tx: &mut sqlx::Transaction<'_, sqlx::Postgres>,
    model: &GuildModel,
    guild_i64: i64,
) -> Result<()> {
    let category_ids = ids_to_i64(model.categories.keys().copied())?;
    sqlx::query(
        "DELETE FROM server_config.desired_categories
          WHERE guild_id = $1
            AND NOT (category_id = ANY($2::bigint[]))",
    )
    .bind(guild_i64)
    .bind(&category_ids)
    .execute(&mut **tx)
    .await?;

    let channel_ids = ids_to_i64(model.channels.keys().copied())?;
    sqlx::query(
        "DELETE FROM server_config.desired_channels
          WHERE guild_id = $1
            AND NOT (channel_id = ANY($2::bigint[]))",
    )
    .bind(guild_i64)
    .bind(&channel_ids)
    .execute(&mut **tx)
    .await?;

    let role_ids = ids_to_i64(model.roles.keys().copied())?;
    sqlx::query(
        "DELETE FROM server_config.desired_roles
          WHERE guild_id = $1
            AND NOT (role_id = ANY($2::bigint[]))",
    )
    .bind(guild_i64)
    .bind(&role_ids)
    .execute(&mut **tx)
    .await?;

    let mut overwrite_channel_ids = Vec::new();
    let mut overwrite_target_types = Vec::new();
    let mut overwrite_target_ids = Vec::new();
    for key in model.overwrites.keys() {
        overwrite_channel_ids.push(id_to_i64(key.channel_id)?);
        overwrite_target_types.push(key.target_kind.as_db().to_string());
        overwrite_target_ids.push(id_to_i64(key.target_id)?);
    }
    sqlx::query(
        "DELETE FROM server_config.desired_permission_overwrites desired
          WHERE guild_id = $1
            AND NOT EXISTS (
                SELECT 1
                  FROM unnest($2::bigint[], $3::text[], $4::bigint[])
                       AS keep(channel_id, target_type, target_id)
                 WHERE keep.channel_id = desired.channel_id
                   AND keep.target_type = desired.target_type
                   AND keep.target_id = desired.target_id
            )",
    )
    .bind(guild_i64)
    .bind(&overwrite_channel_ids)
    .bind(&overwrite_target_types)
    .bind(&overwrite_target_ids)
    .execute(&mut **tx)
    .await?;

    let mut message_channel_ids = Vec::new();
    let mut message_keys = Vec::new();
    for (channel_id, message_key) in model.bot_messages.keys() {
        message_channel_ids.push(id_to_i64(*channel_id)?);
        message_keys.push(message_key.clone());
    }
    sqlx::query(
        "DELETE FROM server_config.desired_bot_messages desired
          WHERE guild_id = $1
            AND NOT EXISTS (
                SELECT 1
                  FROM unnest($2::bigint[], $3::text[]) AS keep(channel_id, message_key)
                 WHERE keep.channel_id = desired.channel_id
                   AND keep.message_key = desired.message_key
            )",
    )
    .bind(guild_i64)
    .bind(&message_channel_ids)
    .bind(&message_keys)
    .execute(&mut **tx)
    .await?;

    Ok(())
}

async fn persist_dynamic_namespaces(
    tx: &mut sqlx::Transaction<'_, sqlx::Postgres>,
    guild_id: DiscordId,
    namespaces: &[DynamicNamespace],
) -> Result<()> {
    let guild_i64 = id_to_i64(guild_id)?;
    let namespace_keys: Vec<_> = namespaces
        .iter()
        .map(|namespace| namespace.namespace_key.clone())
        .collect();
    sqlx::query(
        "UPDATE server_config.dynamic_namespaces
            SET active = false,
                updated_at = now()
          WHERE guild_id = $1
            AND NOT (namespace_key = ANY($2::text[]))",
    )
    .bind(guild_i64)
    .bind(&namespace_keys)
    .execute(&mut **tx)
    .await?;

    let rows = collect_rows(namespaces, |namespace| {
        let (rule_type, rule_json) = namespace_match_to_db(&namespace.match_rule)?;
        Ok(NamespaceRow {
            namespace_key: &namespace.namespace_key,
            system_name: &namespace.system_name,
            rule_type,
            rule_json: rule_json.to_string(),
        })
    })?;
    let rows = last_wins(rows, |row| row.namespace_key);
    for rows in rows.chunks(BULK_ROWS) {
        sqlx::query(
            "INSERT INTO server_config.dynamic_namespaces
             (guild_id, namespace_key, system_name, object_kind, match_rule_type, match_rule, foreign_writer, active)
             SELECT $1::bigint, namespace_key, system_name, 'channel', rule_type,
               rule_json::jsonb, system_name, true
               FROM UNNEST($2::text[], $3::text[], $4::text[], $5::text[])
                 WITH ORDINALITY
                 AS input(namespace_key, system_name, rule_type, rule_json, row_order)
              ORDER BY row_order
             ON CONFLICT (guild_id, namespace_key)
             DO UPDATE SET system_name = EXCLUDED.system_name,
                           object_kind = EXCLUDED.object_kind,
                           match_rule_type = EXCLUDED.match_rule_type,
                           match_rule = EXCLUDED.match_rule,
                           foreign_writer = EXCLUDED.foreign_writer,
                           active = true,
                           updated_at = now()",
        )
        .bind(guild_i64)
        .bind(column(rows, |row| row.namespace_key))
        .bind(column(rows, |row| row.system_name))
        .bind(column(rows, |row| row.rule_type))
        .bind(column(rows, |row| row.rule_json.as_str()))
        .execute(&mut **tx)
        .await?;
    }
    Ok(())
}

struct NamespaceRow<'a> {
    namespace_key: &'a str,
    system_name: &'a str,
    rule_type: &'static str,
    rule_json: String,
}

struct ExceptionRow<'a> {
    exception_key: &'a str,
    exception_type: &'static str,
    object_kind: &'static str,
    channel_id: Option<i64>,
    target_type: Option<&'static str>,
    target_id: Option<i64>,
    allow_bits: Option<i64>,
    deny_bits: Option<i64>,
    reason: &'a str,
}

impl<'a> ExceptionRow<'a> {
    fn new(exception: &'a DocumentedException) -> Result<Self> {
        Ok(Self {
            exception_key: &exception.exception_key,
            exception_type: exception_type(exception),
            object_kind: exception.object_kind.as_db(),
            channel_id: optional_id(exception.channel_id)?,
            target_type: exception.target_kind.map(TargetKind::as_db),
            target_id: optional_id(exception.target_id)?,
            allow_bits: optional_bitmask_i64(exception.allow_bits)?,
            deny_bits: optional_bitmask_i64(exception.deny_bits)?,
            reason: &exception.reason,
        })
    }
}

async fn persist_documented_exceptions(
    tx: &mut sqlx::Transaction<'_, sqlx::Postgres>,
    guild_id: DiscordId,
    exceptions: &[DocumentedException],
) -> Result<()> {
    let guild_i64 = id_to_i64(guild_id)?;
    let exception_keys: Vec<_> = exceptions
        .iter()
        .map(|exception| exception.exception_key.clone())
        .collect();
    sqlx::query(
        "UPDATE server_config.documented_exceptions
            SET active = false,
                updated_at = now()
          WHERE guild_id = $1
            AND NOT (exception_key = ANY($2::text[]))",
    )
    .bind(guild_i64)
    .bind(&exception_keys)
    .execute(&mut **tx)
    .await?;

    let rows = last_wins(collect_rows(exceptions, ExceptionRow::new)?, |row| {
        row.exception_key
    });
    for rows in rows.chunks(BULK_ROWS) {
        sqlx::query(
            "INSERT INTO server_config.documented_exceptions
             (guild_id, exception_key, exception_type, object_kind, object_id, channel_id, target_type,
              target_id, allow_bits, deny_bits, reason, active)
             SELECT $1::bigint, exception_key, exception_type, object_kind, channel_id,
                    channel_id, target_type, target_id, allow_bits, deny_bits, reason, true
               FROM UNNEST($2::text[], $3::text[], $4::text[], $5::bigint[], $6::text[],
                           $7::bigint[], $8::bigint[], $9::bigint[], $10::text[])
                 WITH ORDINALITY
                 AS input(exception_key, exception_type, object_kind, channel_id, target_type,
                          target_id, allow_bits, deny_bits, reason, row_order)
              ORDER BY row_order
             ON CONFLICT (guild_id, exception_key)
             DO UPDATE SET exception_type = EXCLUDED.exception_type,
                           object_kind = EXCLUDED.object_kind,
                           object_id = EXCLUDED.object_id,
                           channel_id = EXCLUDED.channel_id,
                           target_type = EXCLUDED.target_type,
                           target_id = EXCLUDED.target_id,
                           allow_bits = EXCLUDED.allow_bits,
                           deny_bits = EXCLUDED.deny_bits,
                           reason = EXCLUDED.reason,
                           active = true,
                           updated_at = now()",
        )
        .bind(guild_i64)
        .bind(column(rows, |row| row.exception_key))
        .bind(column(rows, |row| row.exception_type))
        .bind(column(rows, |row| row.object_kind))
        .bind(column(rows, |row| row.channel_id))
        .bind(column(rows, |row| row.target_type))
        .bind(column(rows, |row| row.target_id))
        .bind(column(rows, |row| row.allow_bits))
        .bind(column(rows, |row| row.deny_bits))
        .bind(column(rows, |row| row.reason))
        .execute(&mut **tx)
        .await?;
    }
    Ok(())
}

fn channel_from_row(row: &sqlx::postgres::PgRow) -> Result<ChannelSpec> {
    Ok(ChannelSpec {
        guild_id: i64_to_id(row.try_get::<i64, _>("guild_id")?),
        channel_id: i64_to_id(row.try_get::<i64, _>("channel_id")?),
        name: row.try_get("name")?,
        kind: ChannelKind::from_db(row.try_get::<String, _>("channel_type")?.as_str()),
        topic: row.try_get("topic")?,
        position: row.try_get("position")?,
        parent_category_id: optional_u64(row.try_get::<Option<i64>, _>("parent_category_id")?),
        nsfw: row.try_get("nsfw")?,
        bitrate: row.try_get("bitrate")?,
        user_limit: row.try_get("user_limit")?,
        rate_limit_per_user: row.try_get("rate_limit_per_user")?,
        default_auto_archive_duration: row.try_get("default_auto_archive_duration")?,
        status: row.try_get("status")?,
    })
}

fn role_from_row(row: &sqlx::postgres::PgRow) -> Result<RoleSpec> {
    Ok(RoleSpec {
        guild_id: i64_to_id(row.try_get::<i64, _>("guild_id")?),
        role_id: i64_to_id(row.try_get::<i64, _>("role_id")?),
        name: row.try_get("name")?,
        color: row.try_get("color")?,
        hoist: row.try_get("hoist")?,
        mentionable: row.try_get("mentionable")?,
        managed: row.try_get("managed")?,
        permissions_bitmask: i64_to_bitmask(row.try_get("permissions_bitmask")?),
        position: row.try_get("position")?,
    })
}

fn overwrite_from_row(row: &sqlx::postgres::PgRow) -> Result<PermissionOverwriteSpec> {
    let target_kind = TargetKind::from_db(row.try_get::<String, _>("target_type")?.as_str())?;
    Ok(PermissionOverwriteSpec {
        guild_id: i64_to_id(row.try_get::<i64, _>("guild_id")?),
        key: OverwriteKey {
            channel_id: i64_to_id(row.try_get::<i64, _>("channel_id")?),
            target_kind,
            target_id: i64_to_id(row.try_get::<i64, _>("target_id")?),
        },
        allow_bits: i64_to_bitmask(row.try_get("allow_bits")?),
        deny_bits: i64_to_bitmask(row.try_get("deny_bits")?),
    })
}

fn namespace_match_from_db(rule_type: &str, rule_json: &Value) -> Result<NamespaceMatch> {
    match rule_type {
        "parent_category" => Ok(NamespaceMatch::ParentCategory(json_id(
            rule_json,
            "parent_category_id",
        )?)),
        "name_prefix" => Ok(NamespaceMatch::NamePrefix(json_string(
            rule_json, "prefix",
        )?)),
        "name_pattern" => Ok(NamespaceMatch::NamePattern(json_string(
            rule_json, "pattern",
        )?)),
        "channel_id" => Ok(NamespaceMatch::ChannelId(json_id(rule_json, "channel_id")?)),
        other => Err(ServerAsCodeError::UnknownChannelKind(other.to_string())),
    }
}

fn json_id(value: &Value, key: &str) -> Result<u64> {
    if let Some(id) = value.get(key).and_then(Value::as_u64) {
        return Ok(id);
    }
    if let Some(id) = value
        .get(key)
        .and_then(Value::as_str)
        .and_then(|value| value.parse::<u64>().ok())
    {
        return Ok(id);
    }
    Ok(0)
}

fn json_string(value: &Value, key: &str) -> Result<String> {
    Ok(value
        .get(key)
        .and_then(Value::as_str)
        .unwrap_or_default()
        .to_string())
}

fn namespace_match_to_db(match_rule: &NamespaceMatch) -> Result<(&'static str, Value)> {
    match match_rule {
        NamespaceMatch::ParentCategory(parent_category_id) => Ok((
            "parent_category",
            serde_json::json!({ "parent_category_id": *parent_category_id }),
        )),
        NamespaceMatch::NamePrefix(prefix) => {
            Ok(("name_prefix", serde_json::json!({ "prefix": prefix })))
        }
        NamespaceMatch::NamePattern(pattern) => {
            Ok(("name_pattern", serde_json::json!({ "pattern": pattern })))
        }
        NamespaceMatch::ChannelId(channel_id) => Ok((
            "channel_id",
            serde_json::json!({ "channel_id": *channel_id }),
        )),
    }
}

fn exception_type(exception: &DocumentedException) -> &'static str {
    match exception.object_kind {
        ObjectKind::PermissionOverwrite => "permission_overwrite",
        ObjectKind::Category => "category",
        ObjectKind::Channel => "channel",
        ObjectKind::Role => "role",
        ObjectKind::BotMessage => "bot_message",
    }
}

fn ids_to_i64(ids: impl IntoIterator<Item = u64>) -> Result<Vec<i64>> {
    ids.into_iter().map(id_to_i64).collect()
}

fn optional_id(value: Option<u64>) -> Result<Option<i64>> {
    value.map(id_to_i64).transpose()
}

fn optional_u64(value: Option<i64>) -> Option<u64> {
    value.map(i64_to_id)
}

fn optional_bitmask(value: Option<i64>) -> Option<u64> {
    value.map(i64_to_bitmask)
}

fn optional_bitmask_i64(value: Option<u64>) -> Result<Option<i64>> {
    value.map(bitmask_to_i64).transpose()
}
