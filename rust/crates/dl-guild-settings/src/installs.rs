use chrono::{DateTime, Utc};
use dl_core::feature_key::FeatureKey;
use sqlx::{PgConnection, PgPool, Postgres, Transaction};

use crate::{person, Notice, StoreError};

const SELECT_LOCKED: &str =
    "SELECT guild_id, is_home, status, previous_status, name, owner_id, installed_by, \
     first_installed_at, last_joined_at, unavailable_since, removed_at, delete_after, \
     deletion_requested_by, deletion_requested_at, owner_paused_at, owner_pause_reason, \
     owner_stopped_at, owner_stop_reason \
     FROM core.guild_installs WHERE guild_id = $1 FOR UPDATE";

#[derive(Clone, Debug, sqlx::FromRow, PartialEq, Eq)]
pub struct Install {
    pub guild_id: i64,
    pub is_home: bool,
    pub status: String,
    pub previous_status: Option<String>,
    pub name: Option<String>,
    pub owner_id: Option<i64>,
    pub installed_by: Option<i64>,
    pub first_installed_at: DateTime<Utc>,
    pub last_joined_at: Option<DateTime<Utc>>,
    pub unavailable_since: Option<DateTime<Utc>>,
    pub removed_at: Option<DateTime<Utc>>,
    pub delete_after: Option<DateTime<Utc>>,
    pub deletion_requested_by: Option<i64>,
    pub deletion_requested_at: Option<DateTime<Utc>>,
    pub owner_paused_at: Option<DateTime<Utc>>,
    pub owner_pause_reason: Option<String>,
    pub owner_stopped_at: Option<DateTime<Utc>>,
    pub owner_stop_reason: Option<String>,
}

#[derive(Clone)]
pub struct InstallService {
    pool: PgPool,
}

impl InstallService {
    pub fn new(pool: PgPool) -> Self {
        Self { pool }
    }

    pub async fn load(&self, guild_id: i64) -> Result<Option<Install>, StoreError> {
        Ok(sqlx::query_as(
            "SELECT guild_id, is_home, status, previous_status, name, owner_id, installed_by, \
             first_installed_at, last_joined_at, unavailable_since, removed_at, delete_after, \
             deletion_requested_by, deletion_requested_at, owner_paused_at, owner_pause_reason, \
             owner_stopped_at, owner_stop_reason \
             FROM core.guild_installs WHERE guild_id = $1",
        )
        .bind(guild_id)
        .fetch_optional(&self.pool)
        .await?)
    }

    pub async fn observe_present(
        &self,
        guild_id: i64,
        owner_id: Option<i64>,
    ) -> Result<Option<Install>, StoreError> {
        self.arrive(guild_id, owner_id, None, "observe_present", true)
            .await
    }

    pub async fn complete_oauth(
        &self,
        guild_id: i64,
        user_id: i64,
    ) -> Result<Option<Install>, StoreError> {
        self.arrive(guild_id, None, Some(user_id), "complete_oauth", false)
            .await
    }

    async fn arrive(
        &self,
        guild_id: i64,
        owner_id: Option<i64>,
        installer: Option<i64>,
        cause: &'static str,
        present: bool,
    ) -> Result<Option<Install>, StoreError> {
        let mut tx = self.pool.begin().await?;
        let owner = person::storable(&mut tx, owner_id).await?;
        let owner_hidden = owner_id.is_some() && owner.is_none();
        let installer = person::storable(&mut tx, installer).await?;
        let created = sqlx::query(
            "INSERT INTO core.guild_installs (guild_id, owner_id, installed_by, last_joined_at) \
             SELECT $1, $2, $3, now() WHERE $1 <> core.home_guild_id() \
             ON CONFLICT (guild_id) DO NOTHING",
        )
        .bind(guild_id)
        .bind(owner)
        .bind(installer)
        .execute(&mut *tx)
        .await?
        .rows_affected()
            == 1;
        if created {
            create_feature_rows(&mut tx, guild_id).await?;
            let install = finish(tx, guild_id).await?;
            tracing::info!(
                guild_id,
                from = "none",
                to = "pending_setup",
                cause,
                "guild_lifecycle"
            );
            return Ok(install);
        }
        let restored = sqlx::query(
            "UPDATE core.guild_installs SET status = previous_status, previous_status = NULL, \
             removed_at = NULL, delete_after = NULL, deletion_requested_by = NULL, \
             deletion_requested_at = NULL, installed_by = $2, last_joined_at = now() \
             WHERE guild_id = $1 AND NOT is_home AND status = 'removed'",
        )
        .bind(guild_id)
        .bind(installer)
        .execute(&mut *tx)
        .await?
        .rows_affected()
            == 1;
        sqlx::query(
            "UPDATE core.guild_installs SET \
             owner_id = CASE WHEN $5 THEN NULL ELSE COALESCE($2, owner_id) END, \
             installed_by = COALESCE(installed_by, $3), \
             unavailable_since = CASE WHEN $4 THEN NULL ELSE unavailable_since END \
             WHERE guild_id = $1 AND status IN ('pending_setup', 'active')",
        )
        .bind(guild_id)
        .bind(owner)
        .bind(installer)
        .bind(present)
        .bind(owner_hidden)
        .execute(&mut *tx)
        .await?;
        let install = finish(tx, guild_id).await?;
        if let Some(row) = install.as_ref().filter(|_| restored) {
            tracing::info!(
                guild_id,
                from = "removed",
                to = row.status,
                cause,
                "guild_lifecycle"
            );
        }
        Ok(install)
    }

    pub async fn setup_complete(&self, guild_id: i64, user_id: i64) -> Result<Install, StoreError> {
        let mut tx = self.pool.begin().await?;
        let editor = person::storable(&mut tx, Some(user_id)).await?;
        let activated = sqlx::query(
            "UPDATE core.guild_installs SET status = 'active' \
             WHERE guild_id = $1 AND status = 'pending_setup'",
        )
        .bind(guild_id)
        .execute(&mut *tx)
        .await?
        .rows_affected()
            == 1;
        if activated {
            sqlx::query(
                "INSERT INTO core.guild_settings (guild_id, setup_completed_at, updated_by) \
                 VALUES ($1, now(), $2) ON CONFLICT (guild_id) DO UPDATE SET \
                 setup_completed_at = COALESCE(core.guild_settings.setup_completed_at, now()), \
                 updated_by = EXCLUDED.updated_by, updated_at = now(), \
                 revision = core.guild_settings.revision + 1",
            )
            .bind(guild_id)
            .bind(editor)
            .execute(&mut *tx)
            .await?;
        }
        let install = finish(tx, guild_id).await?.ok_or(StoreError::NotFound)?;
        if activated {
            tracing::info!(
                guild_id,
                from = "pending_setup",
                to = "active",
                cause = "setup_complete",
                "guild_lifecycle"
            );
        }
        Ok(install)
    }

    pub async fn request_deletion(
        &self,
        guild_id: i64,
        user_id: i64,
    ) -> Result<Install, StoreError> {
        let mut tx = self.pool.begin().await?;
        refuse_home(&mut tx, guild_id, "request_deletion").await?;
        let requester = person::storable(&mut tx, Some(user_id)).await?;
        sqlx::query(
            "UPDATE core.guild_installs SET \
             deletion_requested_by = COALESCE(deletion_requested_by, $2), \
             deletion_requested_at = COALESCE(deletion_requested_at, now()) \
             WHERE guild_id = $1 AND NOT is_home",
        )
        .bind(guild_id)
        .bind(requester)
        .execute(&mut *tx)
        .await?;
        finish(tx, guild_id).await?.ok_or(StoreError::NotFound)
    }

    pub async fn set_owner_paused(
        &self,
        guild_id: i64,
        paused: bool,
        reason: Option<&str>,
    ) -> Result<Install, StoreError> {
        let mut tx = self.pool.begin().await?;
        sqlx::query(
            "UPDATE core.guild_installs SET \
             owner_paused_at = CASE WHEN $2 THEN COALESCE(owner_paused_at, now()) END, \
             owner_pause_reason = CASE WHEN $2 THEN $3 END \
             WHERE guild_id = $1",
        )
        .bind(guild_id)
        .bind(paused)
        .bind(reason)
        .execute(&mut *tx)
        .await?;
        finish(tx, guild_id).await?.ok_or(StoreError::NotFound)
    }

    pub async fn set_owner_stopped(
        &self,
        guild_id: i64,
        stopped: bool,
        reason: Option<&str>,
    ) -> Result<Install, StoreError> {
        let mut tx = self.pool.begin().await?;
        sqlx::query(
            "UPDATE core.guild_installs SET \
             owner_stopped_at = CASE WHEN $2 THEN COALESCE(owner_stopped_at, now()) END, \
             owner_stop_reason = CASE WHEN $2 THEN $3 END \
             WHERE guild_id = $1",
        )
        .bind(guild_id)
        .bind(stopped)
        .bind(reason)
        .execute(&mut *tx)
        .await?;
        finish(tx, guild_id).await?.ok_or(StoreError::NotFound)
    }

    pub async fn mark_unavailable(&self, guild_id: i64) -> Result<Option<Install>, StoreError> {
        let mut tx = self.pool.begin().await?;
        sqlx::query(
            "UPDATE core.guild_installs SET unavailable_since = COALESCE(unavailable_since, now()) \
             WHERE guild_id = $1 AND status IN ('pending_setup', 'active')",
        )
        .bind(guild_id)
        .execute(&mut *tx)
        .await?;
        finish(tx, guild_id).await
    }

    pub async fn clear_unavailable(&self, guild_id: i64) -> Result<Option<Install>, StoreError> {
        let mut tx = self.pool.begin().await?;
        sqlx::query("UPDATE core.guild_installs SET unavailable_since = NULL WHERE guild_id = $1")
            .bind(guild_id)
            .execute(&mut *tx)
            .await?;
        finish(tx, guild_id).await
    }

    pub async fn observe_removed(&self, guild_id: i64) -> Result<Option<Install>, StoreError> {
        let mut tx = self.pool.begin().await?;
        refuse_home(&mut tx, guild_id, "observe_removed").await?;
        let from: Option<String> = sqlx::query_scalar(
            "UPDATE core.guild_installs SET status = 'removed', previous_status = status, \
             removed_at = now(), delete_after = now() + interval '720 hours', \
             unavailable_since = NULL \
             WHERE guild_id = $1 AND NOT is_home AND status IN ('pending_setup', 'active') \
             RETURNING previous_status",
        )
        .bind(guild_id)
        .fetch_optional(&mut *tx)
        .await?;
        if from.is_some() {
            close_waiting_jobs(&mut tx, guild_id).await?;
        }
        let install = finish(tx, guild_id).await?;
        if let Some(from) = from {
            tracing::info!(
                guild_id,
                from,
                to = "removed",
                cause = "observe_removed",
                "guild_lifecycle"
            );
        }
        Ok(install)
    }
}

async fn refuse_home(
    conn: &mut PgConnection,
    guild_id: i64,
    path: &'static str,
) -> Result<(), StoreError> {
    let home: bool = sqlx::query_scalar(
        "SELECT $1 = core.home_guild_id() OR EXISTS \
         (SELECT 1 FROM core.guild_installs WHERE guild_id = $1 AND is_home)",
    )
    .bind(guild_id)
    .fetch_one(conn)
    .await?;
    if home {
        tracing::error!(path, "home_deletion_blocked");
        return Err(StoreError::HomeProtected);
    }
    Ok(())
}

async fn close_waiting_jobs(conn: &mut PgConnection, guild_id: i64) -> Result<(), StoreError> {
    sqlx::query(
        "UPDATE bot.action_outbox SET status = 'suppressed', suppress_reason = 'guild_removed' \
         WHERE guild_id = $1 AND status = 'pending'",
    )
    .bind(guild_id)
    .execute(conn)
    .await?;
    Ok(())
}

async fn create_feature_rows(conn: &mut PgConnection, guild_id: i64) -> Result<(), StoreError> {
    let (keys, enabled): (Vec<&str>, Vec<bool>) = FeatureKey::ALL
        .iter()
        .filter(|feature| feature.has_feature_row())
        .map(|feature| (feature.as_str(), feature.enabled_after_setup()))
        .unzip();
    sqlx::query(
        "INSERT INTO guild_config.feature (guild_id, feature, enabled) \
         SELECT $1, f.feature, f.enabled FROM UNNEST($2::text[], $3::bool[]) AS f(feature, enabled) \
         ON CONFLICT (guild_id, feature) DO NOTHING",
    )
    .bind(guild_id)
    .bind(keys)
    .bind(enabled)
    .execute(conn)
    .await?;
    Ok(())
}

async fn finish(
    mut tx: Transaction<'_, Postgres>,
    guild_id: i64,
) -> Result<Option<Install>, StoreError> {
    let install: Option<Install> = sqlx::query_as(SELECT_LOCKED)
        .bind(guild_id)
        .fetch_optional(&mut *tx)
        .await?;
    Notice::guild(guild_id).send(&mut tx).await?;
    tx.commit().await?;
    Ok(install)
}
