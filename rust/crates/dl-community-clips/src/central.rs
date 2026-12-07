use crate::{
    contract::*,
    rights::*,
    store::{db, Store},
};
use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use sqlx::{Acquire, PgPool};
use uuid::Uuid;

#[derive(Debug, Clone, Deserialize, Serialize)]
pub struct ProvenSource {
    #[serde(flatten)]
    pub source: Source,
    pub grant_id: Uuid,
    pub grant_revision: u64,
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
        let store = Store::new(self.pool.clone());
        let mut tx = store.lock(&event.guild_id).await?;
        crate::rights::attestation::require_grant(&mut tx, event.guild_id.as_str(), proof.grant_id)
            .await?;
        let result: Value =
            sqlx::query_scalar("SELECT community_clips.ingest_twitch($1,$2,$3,$4,$5,$6,$7,$8)")
                .bind(event.guild_id.as_str())
                .bind(event.event_id)
                .bind(event.request_id)
                .bind(proof.grant_id)
                .bind(i64::try_from(proof.grant_revision).map_err(|_| Error::Invalid)?)
                .bind(source)
                .bind(manual)
                .bind(fingerprint)
                .fetch_one(&mut *tx)
                .await
                .map_err(db)?;
        tx.commit().await.map_err(db)?;
        Ok(result)
    }
    pub async fn self_community(&self, actor: &Actor) -> Result<Value, Error> {
        let creator = actor.creator_id.as_ref().ok_or(Error::Forbidden)?;
        self.self_community_for(actor, &[creator.as_str().to_owned()])
            .await
    }
    pub async fn self_community_for(
        &self,
        actor: &Actor,
        subjects: &[String],
    ) -> Result<Value, Error> {
        let creator = actor.creator_id.as_ref().ok_or(Error::Forbidden)?;
        if subjects.first().map(String::as_str) != Some(creator.as_str()) {
            return Err(Error::Forbidden);
        }
        let store = Store::new(self.pool.clone());
        let mut tx = store.read_lock(&actor.guild_id).await?;
        let ready: bool = sqlx::query_scalar("SELECT community_clips.privacy_restore_ready()")
            .fetch_one(&mut *tx)
            .await
            .map_err(db)?;
        if !ready {
            return Err(Error::Forbidden);
        }
        let result:Option<Value>=sqlx::query_scalar("SELECT jsonb_build_object('guild_id',s.guild_id,'name',coalesce(s.community_name,s.guild_id),'enabled',s.enabled,'eligible',coalesce(e.eligible AND e.observed_at>clock_timestamp()-interval '5 minutes',false),'auto_eligible',coalesce(e.auto_eligible AND e.observed_at>clock_timestamp()-interval '5 minutes',false),'terms',CASE WHEN l.approved_at IS NOT NULL AND community_clips.privacy_restore_ready() THEN (SELECT jsonb_build_object('version',l.version,'text',l.wording,'policy_revision',p.revision,'wording_hash',encode(p.wording_hash,'hex')) FROM community_clips.grant_attestation_policies p WHERE p.guild_id=s.guild_id AND p.license_version=l.version AND p.active AND p.approved_at IS NOT NULL AND p.revoked_at IS NULL AND p.wording_hash=l.wording_hash) ELSE NULL END,'grants',coalesce((SELECT jsonb_agg(to_jsonb(g)||jsonb_build_object('ingest_current',g.ingest_current AND community_clips.grant_attestation_ok(g.guild_id,g.grant_id),'evidence',community_clips.grant_evidence_descriptor(g.guild_id,g.grant_id)) ORDER BY g.effective_from DESC) FROM community_clips.effective_grants g WHERE g.guild_id=s.guild_id AND g.creator_id=ANY($2)),'[]'::jsonb),'usages',coalesce((SELECT jsonb_agg(jsonb_build_object('creator_id',g.creator_id,'clip_id',c.clip_id,'source_id',c.source_id,'title',NULLIF(src.title,'[redacted]'),'poster',(src.blob_ref IS NOT NULL AND c.asset='ready' AND c.rights='active' AND g.status='active' AND NOT EXISTS(SELECT 1 FROM community_clips.media_retired t WHERE t.guild_id=c.guild_id AND t.asset_ref=src.blob_ref)),'created_at',src.created_at,'rights',c.rights,'revision',c.revision,'uses',coalesce((SELECT jsonb_agg(p.public_url) FROM community_clips.publication_items i JOIN community_clips.publications p USING(guild_id,publication_id) WHERE i.guild_id=c.guild_id AND i.clip_id=c.clip_id AND p.state='public' AND p.public_url IS NOT NULL),'[]'::jsonb)) ORDER BY src.created_at DESC NULLS LAST,c.clip_id) FROM community_clips.guild_clips c JOIN community_clips.effective_grants g USING(guild_id,grant_id) LEFT JOIN community_clips.sources src ON src.guild_id=c.guild_id AND src.provider=c.provider AND src.source_id=c.source_id WHERE c.guild_id=s.guild_id AND g.creator_id=ANY($2)),'[]'::jsonb)) FROM community_clips.guild_settings s LEFT JOIN LATERAL (SELECT x.creator_id,x.eligible,x.auto_eligible,x.observed_at FROM community_clips.creator_eligibility x WHERE x.guild_id=s.guild_id AND x.creator_id=ANY($2) ORDER BY (x.eligible AND x.observed_at>clock_timestamp()-interval '5 minutes') DESC,x.observed_at DESC,x.creator_id LIMIT 1) e ON true LEFT JOIN community_clips.license_versions l ON l.guild_id=s.guild_id AND l.version=s.current_license_version WHERE s.guild_id=$1 AND (e.creator_id IS NOT NULL OR EXISTS(SELECT 1 FROM community_clips.effective_grants g WHERE g.guild_id=s.guild_id AND g.creator_id=ANY($2)))")
        .bind(actor.guild_id.as_str()).bind(subjects).fetch_optional(&mut *tx).await.map_err(db)?;
        let mut result = result.ok_or(Error::NotFound)?;
        if let Some(grants) = result["grants"].as_array_mut() {
            for grant in grants {
                if grant["ingest_current"].as_bool() == Some(true) {
                    let id: Uuid = serde_json::from_value(grant["grant_id"].clone())
                        .map_err(|_| Error::Storage)?;
                    let mut check = tx.begin().await.map_err(db)?;
                    match crate::rights::attestation::require_grant(
                        &mut check,
                        actor.guild_id.as_str(),
                        id,
                    )
                    .await
                    {
                        Ok(()) => check.commit().await.map_err(db)?,
                        Err(_) => {
                            check.rollback().await.map_err(db)?;
                            grant["ingest_current"] = json!(false);
                            grant["evidence"] = Value::Null;
                        }
                    }
                }
            }
        }
        tx.commit().await.map_err(db)?;
        Ok(result)
    }
    pub async fn grant(
        &self,
        _actor: &Actor,
        _cmd: GrantCommand,
        _key: &str,
    ) -> Result<Value, Error> {
        Err(Error::Rights)
    }
    pub async fn grant_attested(
        &self,
        actor: &Actor,
        cmd: GrantCommand,
        key: &str,
        attestation: &crate::rights::attestation::RightsAttestation,
    ) -> Result<Value, Error> {
        crate::store::valid_key(key)?;
        let creator = actor.creator_id.as_ref().ok_or(Error::Forbidden)?;
        if !creator.as_str().starts_with("twitch:") || !actor.member {
            return Err(Error::Forbidden);
        }
        let g = actor.guild_id.as_str();
        let store = Store::new(self.pool.clone());
        let mut tx = store.lock(&actor.guild_id).await?;
        validate_grant(&cmd, &attestation.license_version, Utc::now())?;
        attestation
            .require_current(&mut tx, g, &cmd.license_version)
            .await?;
        let fingerprint =
            Sha256::digest(serde_json::to_vec(&(&cmd, attestation)).map_err(|_| Error::Invalid)?)
                .to_vec();
        let previous:Option<(Uuid,Vec<u8>)>=sqlx::query_as("SELECT e.grant_id,a.fingerprint FROM community_clips.grant_events e
         JOIN community_clips.grant_attestations a USING(guild_id,event_id)
         WHERE e.guild_id=$1 AND e.actor_id=$2 AND e.creator_id=$3 AND e.idempotency_key=$4 AND e.kind='grant'")
         .bind(g).bind(actor.actor_id.as_str()).bind(creator.as_str()).bind(key)
         .fetch_optional(&mut *tx).await.map_err(db)?;
        let grant = if let Some((id, old)) = previous {
            if old != fingerprint {
                return Err(Error::Rights);
            }
            crate::rights::attestation::require_grant(&mut tx, g, id).await?;
            let current: bool = sqlx::query_scalar(
                "SELECT EXISTS(
              SELECT 1 FROM community_clips.effective_grants a
              JOIN community_clips.creator_eligibility e USING(guild_id,creator_id)
              WHERE a.guild_id=$1 AND a.grant_id=$2 AND a.ingest_current
              AND e.eligible AND e.observed_at>clock_timestamp()-interval '5 minutes')",
            )
            .bind(g)
            .bind(id)
            .fetch_one(&mut *tx)
            .await
            .map_err(db)?;
            if !current {
                return Err(Error::Rights);
            }
            id
        } else {
            let event = Uuid::new_v4();
            let grant = Uuid::new_v4();
            sqlx::query("INSERT INTO community_clips.grant_events(guild_id,event_id,grant_id,kind,creator_id,actor_id,mode,license_version,effective_from,history_from,revision,idempotency_key) VALUES($1,$2,$3,'grant',$4,$5,$6,$7,clock_timestamp(),$8,1,$9)")
             .bind(g).bind(event).bind(grant).bind(creator.as_str()).bind(actor.actor_id.as_str()).bind(cmd.mode.as_str())
             .bind(&cmd.license_version).bind(cmd.history_from).bind(key).execute(&mut *tx).await.map_err(db)?;
            attestation.record(&mut tx, g, event, &fingerprint).await?;
            grant
        };
        crate::rights::attestation::require_grant(&mut tx, g, grant).await?;
        let result = sqlx::query_scalar("SELECT to_jsonb(g)||jsonb_build_object('ingest_current',g.ingest_current AND community_clips.grant_attestation_ok(g.guild_id,g.grant_id),'evidence',community_clips.grant_evidence_descriptor(g.guild_id,g.grant_id)) FROM community_clips.effective_grants g WHERE guild_id=$1 AND grant_id=$2 AND creator_id=$3")
          .bind(actor.guild_id.as_str()).bind(grant).bind(actor.creator_id.as_ref().ok_or(Error::Forbidden)?.as_str())
          .fetch_optional(&mut *tx).await.map_err(db)?.ok_or(Error::NotFound)?;
        tx.commit().await.map_err(db)?;
        Ok(result)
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
