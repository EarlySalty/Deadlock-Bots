//! Durable, tenant-scoped Twitch ingress. A trusts only the dedicated service
//! boundary for canonical metadata and membership observations.
use crate::{
    contract::*,
    rights::*,
    store::{db, Store},
};
use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use sqlx::PgPool;
use uuid::Uuid;

#[derive(Debug, Clone, Deserialize, Serialize)]
pub struct ProvenSource {
    #[serde(flatten)]
    pub source: Source,
    pub grant_id: Uuid,
    pub grant_revision: u64,
    /// Optional canonical login asserted by the trusted source service, never the browser.
    pub broadcaster_login: Option<String>,
}
#[derive(Clone)]
pub struct Central {
    pub(crate) pool: PgPool,
}
impl Central {
    pub fn new(pool: PgPool) -> Self {
        Self { pool }
    }
    pub async fn observe(
        &self,
        guild: &Snowflake,
        creator: &CreatorId,
        eligible: bool,
        observed: DateTime<Utc>,
    ) -> Result<bool, Error> {
        sqlx::query_scalar("SELECT community_clips.observe_eligibility($1,$2,$3,$4)")
            .bind(guild.as_str())
            .bind(creator.as_str())
            .bind(eligible)
            .bind(observed)
            .fetch_one(&self.pool)
            .await
            .map_err(db)
    }
    pub async fn ingest(&self, event: Event, manual: bool) -> Result<Value, Error> {
        event.validate(&event.guild_id)?;
        let proof: ProvenSource =
            serde_json::from_value(event.payload.clone()).map_err(|_| Error::Invalid)?;
        if proof.grant_id.is_nil() || proof.grant_revision == 0 || event.occurred_at > Utc::now() {
            return Err(Error::Invalid);
        }
        let mut source = serde_json::to_value(&proof.source).map_err(|_| Error::Invalid)?;
        if let Some(login) = proof.broadcaster_login {
            source["broadcaster_login"] = json!(login);
        }
        let fingerprint =
            Sha256::digest(serde_json::to_vec(&(manual, &event)).map_err(|_| Error::Invalid)?)
                .to_vec();
        sqlx::query_scalar("SELECT community_clips.ingest_twitch($1,$2,$3,$4,$5,$6,$7,$8)")
            .bind(event.guild_id.as_str())
            .bind(event.event_id)
            .bind(event.request_id)
            .bind(proof.grant_id)
            .bind(i64::try_from(proof.grant_revision).map_err(|_| Error::Invalid)?)
            .bind(source)
            .bind(manual)
            .bind(fingerprint)
            .fetch_one(&self.pool)
            .await
            .map_err(db)
    }
    pub async fn self_community(&self, actor: &Actor) -> Result<Value, Error> {
        let creator = actor.creator_id.as_ref().ok_or(Error::Forbidden)?;
        let result:Option<Value>=sqlx::query_scalar("SELECT jsonb_build_object('guild_id',s.guild_id,'name',coalesce(s.community_name,s.guild_id),'enabled',s.enabled,'eligible',coalesce(e.eligible AND e.observed_at>clock_timestamp()-interval '5 minutes',false),'auto_eligible',coalesce(e.auto_eligible AND e.observed_at>clock_timestamp()-interval '5 minutes',false),'terms',CASE WHEN l.approved_at IS NOT NULL THEN jsonb_build_object('version',l.version,'text',l.wording) ELSE NULL END,'grants',coalesce((SELECT jsonb_agg(to_jsonb(g) ORDER BY g.effective_from DESC) FROM community_clips.effective_grants g WHERE g.guild_id=s.guild_id AND g.creator_id=$2),'[]'::jsonb),'usages',coalesce((SELECT jsonb_agg(jsonb_build_object('creator_id',$2,'clip_id',c.clip_id,'source_id',c.source_id,'rights',c.rights,'revision',c.revision,'uses',coalesce((SELECT jsonb_agg(p.public_url) FROM community_clips.publication_items i JOIN community_clips.publications p USING(guild_id,publication_id) WHERE i.guild_id=c.guild_id AND i.clip_id=c.clip_id AND p.state='public' AND p.public_url IS NOT NULL),'[]'::jsonb))) FROM community_clips.guild_clips c JOIN community_clips.effective_grants g USING(guild_id,grant_id) WHERE c.guild_id=s.guild_id AND g.creator_id=$2),'[]'::jsonb)) FROM community_clips.guild_settings s LEFT JOIN community_clips.creator_eligibility e ON e.guild_id=s.guild_id AND e.creator_id=$2 LEFT JOIN community_clips.license_versions l ON l.guild_id=s.guild_id AND l.version=s.current_license_version WHERE s.guild_id=$1 AND (e.creator_id IS NOT NULL OR EXISTS(SELECT 1 FROM community_clips.effective_grants g WHERE g.guild_id=s.guild_id AND g.creator_id=$2))")
        .bind(actor.guild_id.as_str()).bind(creator.as_str()).fetch_optional(&self.pool).await.map_err(db)?;
        result.ok_or(Error::NotFound)
    }
    pub async fn grant(&self, actor: &Actor, cmd: GrantCommand, key: &str) -> Result<Value, Error> {
        let grant = Store::new(self.pool.clone()).grant(actor, cmd, key).await?;
        sqlx::query_scalar("SELECT to_jsonb(g) FROM community_clips.effective_grants g WHERE guild_id=$1 AND grant_id=$2 AND creator_id=$3")
          .bind(actor.guild_id.as_str()).bind(grant).bind(actor.creator_id.as_ref().ok_or(Error::Forbidden)?.as_str())
          .fetch_optional(&self.pool).await.map_err(db)?.ok_or(Error::NotFound)
    }
    pub async fn revoke(&self, actor: &Actor, grant: Uuid, key: &str) -> Result<Value, Error> {
        Store::new(self.pool.clone())
            .revoke(actor, grant, key)
            .await?;
        Ok(json!({"revoked":true}))
    }
    pub async fn withdraw(
        &self,
        actor: &Actor,
        clip: Uuid,
        revision: u64,
        key: &str,
    ) -> Result<Value, Error> {
        let revision = Store::new(self.pool.clone())
            .withdraw_clip(actor, clip, revision, key, false)
            .await?;
        Ok(json!({"revision":revision}))
    }
}
