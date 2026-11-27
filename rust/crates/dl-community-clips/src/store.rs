//! Persistence for consent and rights intents. Every operation scopes by guild.
use crate::{contract::*, rights::*};
use chrono::Utc;
use sqlx::{PgPool, Postgres, Row, Transaction};
use uuid::Uuid;

pub struct Store {
    pool: PgPool,
}
impl Store {
    pub fn new(pool: PgPool) -> Self {
        Self { pool }
    }
    pub(crate) async fn lock(
        &self,
        guild: &Snowflake,
    ) -> Result<Transaction<'static, Postgres>, Error> {
        let mut tx = self.pool.begin().await.map_err(db)?;
        sqlx::query("SELECT community_clips.lock_privacy_fence()")
            .execute(&mut *tx)
            .await
            .map_err(db)?;
        let found = sqlx::query(
            "SELECT guild_id FROM community_clips.guild_settings WHERE guild_id=$1 FOR UPDATE",
        )
        .bind(guild.as_str())
        .fetch_optional(&mut *tx)
        .await
        .map_err(db)?;
        if found.is_none() {
            return Err(Error::NotFound);
        }
        Ok(tx)
    }
    /// Shared privacy and tenant locks: readers coexist; existing exclusive
    /// writers/erasure still fence every snapshot. Never upgrade this lock.
    pub(crate) async fn read_lock(
        &self,
        guild: &Snowflake,
    ) -> Result<Transaction<'static, Postgres>, Error> {
        let mut tx = self.pool.begin().await.map_err(db)?;
        sqlx::query("SELECT community_clips.lock_privacy_read_fence()")
            .execute(&mut *tx)
            .await
            .map_err(db)?;
        let found = sqlx::query(
            "SELECT guild_id FROM community_clips.guild_settings WHERE guild_id=$1 FOR SHARE",
        )
        .bind(guild.as_str())
        .fetch_optional(&mut *tx)
        .await
        .map_err(db)?;
        if found.is_none() {
            return Err(Error::NotFound);
        }
        Ok(tx)
    }
    pub async fn grant(&self, actor: &Actor, cmd: GrantCommand, key: &str) -> Result<Uuid, Error> {
        valid_key(key)?;
        let creator = actor.creator_id.as_ref().ok_or(Error::Forbidden)?;
        if !creator.as_str().starts_with("twitch:") {
            return Err(Error::Forbidden);
        }
        let mut tx = self.lock(&actor.guild_id).await?;
        let previous = sqlx::query("SELECT grant_id,kind,creator_id,mode,license_version,history_from FROM community_clips.grant_events WHERE guild_id=$1 AND actor_id=$2 AND idempotency_key=$3")
            .bind(actor.guild_id.as_str()).bind(actor.actor_id.as_str()).bind(key)
            .fetch_optional(&mut *tx).await.map_err(db)?;
        if let Some(row) = previous {
            if !cmd.accept
                || row.get::<String, _>("kind") != "grant"
                || row.get::<String, _>("creator_id") != creator.as_str()
                || row.get::<String, _>("mode") != cmd.mode.as_str()
                || row.get::<String, _>("license_version") != cmd.license_version
                || row.get::<Option<chrono::DateTime<Utc>>, _>("history_from") != cmd.history_from
            {
                return Err(Error::Rights);
            }
            return Ok(row.get("grant_id"));
        }
        let terms: Option<String> = sqlx::query_scalar("SELECT current_license_version FROM community_clips.guild_settings WHERE guild_id=$1 AND enabled")
            .bind(actor.guild_id.as_str()).fetch_optional(&mut *tx).await.map_err(db)?.flatten();
        let terms = terms.ok_or(Error::Forbidden)?;
        let now = Utc::now();
        validate_grant(&cmd, &terms, now)?;
        let id = Uuid::new_v4();
        sqlx::query("INSERT INTO community_clips.grant_events(guild_id,event_id,grant_id,kind,creator_id,actor_id,mode,license_version,effective_from,history_from,revision,idempotency_key) VALUES($1,$2,$3,'grant',$4,$5,$6,$7,$8,$9,1,$10)")
            .bind(actor.guild_id.as_str()).bind(Uuid::new_v4()).bind(id).bind(creator.as_str()).bind(actor.actor_id.as_str())
            .bind(cmd.mode.as_str()).bind(cmd.license_version).bind(now).bind(cmd.history_from).bind(key)
            .execute(&mut *tx).await.map_err(db)?;
        tx.commit().await.map_err(db)?;
        Ok(id)
    }
    /// Self-revoke remains available even with the feature kill switch off.
    pub async fn revoke(&self, actor: &Actor, grant_id: Uuid, key: &str) -> Result<(), Error> {
        valid_key(key)?;
        let creator = actor.creator_id.as_ref().ok_or(Error::Forbidden)?;
        let mut tx = self.lock(&actor.guild_id).await?;
        let row = sqlx::query("SELECT creator_id,status FROM community_clips.effective_grants WHERE guild_id=$1 AND grant_id=$2")
            .bind(actor.guild_id.as_str()).bind(grant_id).fetch_optional(&mut *tx).await.map_err(db)?.ok_or(Error::NotFound)?;
        if row.get::<String, _>("creator_id") != creator.as_str() {
            return Err(Error::NotFound);
        }
        let previous = sqlx::query("SELECT grant_id,kind FROM community_clips.grant_events WHERE guild_id=$1 AND actor_id=$2 AND idempotency_key=$3")
            .bind(actor.guild_id.as_str()).bind(actor.actor_id.as_str()).bind(key).fetch_optional(&mut *tx).await.map_err(db)?;
        if let Some(r) = previous {
            return if r.get::<Uuid, _>("grant_id") == grant_id
                && r.get::<String, _>("kind") == "revoke"
            {
                Ok(())
            } else {
                Err(Error::Rights)
            };
        }
        if row.get::<String, _>("status") != "active" {
            return Err(Error::Rights);
        }
        sqlx::query("INSERT INTO community_clips.grant_events(guild_id,event_id,grant_id,kind,creator_id,actor_id,mode,license_version,effective_from,history_from,revision,idempotency_key,scope_source_id) SELECT guild_id,$3,grant_id,'revoke',creator_id,$4,mode,license_version,effective_from,history_from,2,$5,scope_source_id FROM community_clips.effective_grants WHERE guild_id=$1 AND grant_id=$2")
            .bind(actor.guild_id.as_str()).bind(grant_id).bind(Uuid::new_v4()).bind(actor.actor_id.as_str()).bind(key)
            .execute(&mut *tx).await.map_err(db)?;
        tx.commit().await.map_err(db)
    }
    /// Clip-level withdrawal is available to the licensor even when disabled.
    /// Incident blocking requires the configured owner or narrow moderator.
    pub async fn withdraw_clip(
        &self,
        actor: &Actor,
        clip: Uuid,
        revision: u64,
        key: &str,
        block: bool,
    ) -> Result<u64, Error> {
        valid_key(key)?;
        let mut tx = self.lock(&actor.guild_id).await?;
        let row = sqlx::query("SELECT c.revision,c.rights,g.creator_id,s.enabled,s.owner_id,s.moderator_role_id,s.cutter_role_id FROM community_clips.guild_clips c JOIN community_clips.effective_grants g USING(guild_id,grant_id) JOIN community_clips.guild_settings s USING(guild_id) WHERE c.guild_id=$1 AND c.clip_id=$2")
            .bind(actor.guild_id.as_str()).bind(clip).fetch_optional(&mut *tx).await.map_err(db)?.ok_or(Error::NotFound)?;
        let own = actor
            .creator_id
            .as_ref()
            .is_some_and(|id| id.as_str() == row.get::<String, _>("creator_id"));
        if block || !own {
            let policy = Policy {
                guild_id: actor.guild_id.clone(),
                enabled: row.get("enabled"),
                owner: Snowflake::try_from(row.get::<String, _>("owner_id"))
                    .map_err(|_| Error::Storage)?,
                moderator: role(row.get("moderator_role_id"))?,
                cutter: role(row.get("cutter_role_id"))?,
            };
            authorize(&policy, actor, Operation::Incident)?;
        }
        let expected = i64::try_from(revision).map_err(|_| Error::Invalid)?;
        let operation = if block { "block" } else { "withdraw" };
        let previous=sqlx::query("SELECT operation,subject_id,expected_revision,result_revision FROM community_clips.command_receipts WHERE guild_id=$1 AND actor_id=$2 AND idempotency_key=$3")
            .bind(actor.guild_id.as_str()).bind(actor.actor_id.as_str()).bind(key).fetch_optional(&mut *tx).await.map_err(db)?;
        if let Some(r) = previous {
            if r.get::<String, _>("operation") != operation
                || r.get::<Uuid, _>("subject_id") != clip
                || r.get::<i64, _>("expected_revision") != expected
            {
                return Err(Error::Rights);
            }
            return u64::try_from(r.get::<i64, _>("result_revision")).map_err(|_| Error::Storage);
        }
        cas(
            revision,
            u64::try_from(row.get::<i64, _>("revision")).map_err(|_| Error::Storage)?,
        )?;
        let next: Option<i64> =
            sqlx::query_scalar("SELECT community_clips.withdraw_clip($1,$2,$3,$4,$5,$6)")
                .bind(actor.guild_id.as_str())
                .bind(clip)
                .bind(expected)
                .bind(actor.actor_id.as_str())
                .bind(Uuid::new_v4().to_string())
                .bind(block)
                .fetch_one(&mut *tx)
                .await
                .map_err(db)?;
        let next = next.ok_or(Error::Rights)?;
        sqlx::query("INSERT INTO community_clips.command_receipts VALUES($1,$2,$3,$4,$5,$6,$7)")
            .bind(actor.guild_id.as_str())
            .bind(actor.actor_id.as_str())
            .bind(key)
            .bind(operation)
            .bind(clip)
            .bind(expected)
            .bind(next)
            .execute(&mut *tx)
            .await
            .map_err(db)?;
        tx.commit().await.map_err(db)?;
        u64::try_from(next).map_err(|_| Error::Storage)
    }
    /// The caller persists the intent and commits in this same transaction.
    /// Never hold this transaction over an external effect.
    pub async fn project_gate(
        &self,
        actor: &Actor,
        project: Uuid,
        revision: u64,
        op: Operation,
    ) -> Result<Transaction<'_, Postgres>, Error> {
        if !matches!(op, Operation::Download | Operation::Publish) {
            return Err(Error::Forbidden);
        }
        let mut tx = self.lock(&actor.guild_id).await?;
        let row = sqlx::query("SELECT enabled,owner_id,moderator_role_id,cutter_role_id FROM community_clips.guild_settings WHERE guild_id=$1")
            .bind(actor.guild_id.as_str()).fetch_one(&mut *tx).await.map_err(db)?;
        let policy = Policy {
            guild_id: actor.guild_id.clone(),
            enabled: row.get("enabled"),
            owner: Snowflake::try_from(row.get::<String, _>("owner_id"))
                .map_err(|_| Error::Storage)?,
            moderator: role(row.get("moderator_role_id"))?,
            cutter: role(row.get("cutter_role_id"))?,
        };
        authorize(&policy, actor, op)?;
        let current: i64 = sqlx::query_scalar(
            "SELECT revision FROM community_clips.projects WHERE guild_id=$1 AND project_id=$2",
        )
        .bind(actor.guild_id.as_str())
        .bind(project)
        .fetch_optional(&mut *tx)
        .await
        .map_err(db)?
        .ok_or(Error::NotFound)?;
        cas(
            revision,
            u64::try_from(current).map_err(|_| Error::Storage)?,
        )?;
        let allowed: bool = sqlx::query_scalar("SELECT community_clips.project_use_gate($1,$2,$3)")
            .bind(actor.guild_id.as_str())
            .bind(project)
            .bind(current)
            .fetch_one(&mut *tx)
            .await
            .map_err(db)?;
        if !allowed {
            return Err(Error::Rights);
        }
        Ok(tx)
    }
}
pub(crate) fn role(s: Option<String>) -> Result<Option<Snowflake>, Error> {
    s.map(|s| Snowflake::try_from(s).map_err(|_| Error::Storage))
        .transpose()
}
pub(crate) fn valid_key(key: &str) -> Result<(), Error> {
    if key.is_empty() || key.len() > 128 || !key.bytes().all(|b| b.is_ascii_graphic()) {
        Err(Error::Invalid)
    } else {
        Ok(())
    }
}
pub(crate) fn db(err: sqlx::Error) -> Error {
    if let Some(e) = err.as_database_error() {
        if matches!(e.code().as_deref(), Some("22023" | "22003" | "22P02")) {
            return Error::Invalid;
        }
        if matches!(e.code().as_deref(), Some("23505" | "23514" | "23503")) {
            return Error::Rights;
        }
    }
    Error::Storage
}
