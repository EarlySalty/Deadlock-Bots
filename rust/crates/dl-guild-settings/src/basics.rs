use chrono::{DateTime, Utc};
use serde_json::{Map, Value};
use sqlx::{PgConnection, PgPool};

use crate::change_log::{self, Change};
use crate::error::invalid_field;
use crate::store::Editor;
use crate::{person, Notice, StoreError};

#[derive(Clone, Debug, Default, sqlx::FromRow, PartialEq, Eq)]
pub struct Basics {
    pub revision: i64,
    pub language: Option<String>,
    pub language_confirmed_at: Option<DateTime<Utc>>,
    pub time_zone: Option<String>,
    pub community_name: Option<String>,
    pub invite_url: Option<String>,
    pub admin_channel_id: Option<i64>,
    pub mod_role_ids: Option<Vec<i64>>,
    pub setup_completed_at: Option<DateTime<Utc>>,
}

#[derive(Clone, Debug, Default)]
pub struct BasicsPatch {
    pub language: Option<Option<String>>,
    pub confirm_language: bool,
    pub time_zone: Option<Option<String>>,
    pub community_name: Option<Option<String>>,
    pub invite_url: Option<Option<String>>,
    pub admin_channel_id: Option<Option<i64>>,
    pub mod_role_ids: Option<Option<Vec<i64>>>,
}

impl Basics {
    pub fn effective_time_zone(&self) -> &str {
        match (&self.time_zone, self.language.as_deref()) {
            (Some(zone), _) => zone,
            (None, Some("de")) => "Europe/Berlin",
            (None, _) => "UTC",
        }
    }

    fn patched(&self, patch: &BasicsPatch) -> Self {
        let patch = patch.clone();
        Self {
            language: patch.language.unwrap_or_else(|| self.language.clone()),
            time_zone: patch.time_zone.unwrap_or_else(|| self.time_zone.clone()),
            community_name: patch
                .community_name
                .unwrap_or_else(|| self.community_name.clone()),
            invite_url: patch.invite_url.unwrap_or_else(|| self.invite_url.clone()),
            admin_channel_id: patch.admin_channel_id.unwrap_or(self.admin_channel_id),
            mod_role_ids: patch
                .mod_role_ids
                .unwrap_or_else(|| self.mod_role_ids.clone()),
            ..self.clone()
        }
    }

    fn fields(&self) -> Map<String, Value> {
        [
            ("language", Value::from(self.language.clone())),
            ("time_zone", Value::from(self.time_zone.clone())),
            ("community_name", Value::from(self.community_name.clone())),
            ("invite_url", Value::from(self.invite_url.clone())),
            ("admin_channel_id", Value::from(self.admin_channel_id)),
            ("mod_role_ids", Value::from(self.mod_role_ids.clone())),
        ]
        .into_iter()
        .map(|(name, value)| (name.to_owned(), value))
        .collect()
    }
}

fn validate(next: &Basics) -> Result<(), StoreError> {
    if let Some(zone) = &next.time_zone {
        zone.parse::<chrono_tz::Tz>()
            .map_err(|_| StoreError::invalid("time_zone"))?;
    }
    for (name, text) in [
        ("community_name", &next.community_name),
        ("invite_url", &next.invite_url),
    ] {
        if text.as_ref().is_some_and(|text| text.contains('\0')) {
            return Err(StoreError::invalid(name));
        }
    }
    Ok(())
}

pub async fn load(pool: &PgPool, guild_id: i64) -> Result<Option<Basics>, StoreError> {
    Ok(sqlx::query_as(
        "SELECT revision, language, language_confirmed_at, time_zone, community_name, invite_url, \
         admin_channel_id, mod_role_ids, setup_completed_at \
         FROM core.guild_settings WHERE guild_id = $1",
    )
    .bind(guild_id)
    .fetch_optional(pool)
    .await?)
}

pub(crate) async fn require_install(
    conn: &mut PgConnection,
    guild_id: i64,
) -> Result<(), StoreError> {
    let installed: Option<i64> = sqlx::query_scalar(
        "SELECT guild_id FROM core.guild_installs \
         WHERE guild_id = $1 AND status <> 'deleting' FOR SHARE",
    )
    .bind(guild_id)
    .fetch_optional(conn)
    .await?;
    installed.map(|_| ()).ok_or(StoreError::NotFound)
}

pub async fn update(
    pool: &PgPool,
    guild_id: i64,
    expected_revision: i64,
    patch: &BasicsPatch,
    editor: Editor,
) -> Result<Basics, StoreError> {
    let mut tx = pool.begin().await?;
    let editor = Editor {
        actor_id: person::storable(&mut tx, editor.actor_id).await?,
        ..editor
    };
    require_install(&mut tx, guild_id).await?;
    sqlx::query(
        "INSERT INTO core.guild_settings (guild_id) VALUES ($1) ON CONFLICT (guild_id) DO NOTHING",
    )
    .bind(guild_id)
    .execute(&mut *tx)
    .await
    .map_err(|error| invalid_field(error, "guild_settings"))?;
    let current: Basics = sqlx::query_as(
        "SELECT revision, language, language_confirmed_at, time_zone, community_name, invite_url, \
         admin_channel_id, mod_role_ids, setup_completed_at \
         FROM core.guild_settings WHERE guild_id = $1 FOR UPDATE",
    )
    .bind(guild_id)
    .fetch_one(&mut *tx)
    .await?;
    if current.revision != expected_revision {
        tracing::info!(guild_id, feature = "basics", "guild_settings_conflict");
        return Err(StoreError::Conflict {
            current: current.revision,
        });
    }
    let next = current.patched(patch);
    validate(&next)?;
    let saved: Basics = sqlx::query_as(
        "UPDATE core.guild_settings SET language = $2, time_zone = $3, community_name = $4, \
         invite_url = $5, admin_channel_id = $6, mod_role_ids = $7, \
         language_confirmed_at = CASE WHEN $8 THEN now() ELSE language_confirmed_at END, \
         revision = revision + 1, updated_by = $9, updated_at = now() \
         WHERE guild_id = $1 \
         RETURNING revision, language, language_confirmed_at, time_zone, community_name, invite_url, \
         admin_channel_id, mod_role_ids, setup_completed_at",
    )
    .bind(guild_id)
    .bind(&next.language)
    .bind(&next.time_zone)
    .bind(&next.community_name)
    .bind(&next.invite_url)
    .bind(next.admin_channel_id)
    .bind(&next.mod_role_ids)
    .bind(patch.confirm_language)
    .bind(editor.actor_id)
    .fetch_one(&mut *tx)
    .await
    .map_err(|error| invalid_field(error, "guild_settings"))?;
    let old = current.fields();
    let changes: Vec<Change> = saved
        .fields()
        .into_iter()
        .filter(|(name, value)| old.get(name) != Some(value))
        .map(|(name, value)| Change {
            old: old.get(&name).cloned().unwrap_or(Value::Null),
            new: value,
            setting: name,
        })
        .collect();
    change_log::record(&mut tx, guild_id, None, &changes, editor, saved.revision).await?;
    Notice::guild(guild_id).send(&mut tx).await?;
    tx.commit().await?;
    tracing::info!(
        guild_id,
        feature = "basics",
        revision = saved.revision,
        source = editor.source.as_str(),
        "guild_settings_changed"
    );
    Ok(saved)
}
