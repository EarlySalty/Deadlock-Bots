use super::{a, delta_web_submit as web, e, Runtime};
use a::{
    contract::{CreatorId, Credit, Error, Snowflake},
    rights::{attestation::RightsAttestation, Actor},
    store::delta_web_permissions::{check_subject, Action},
    submission::{
        self, intent, CanonicalSubmission, ReviewedAsset, ReviewedSubmission, SourceInput,
        Submission,
    },
};
use axum::{
    body::Bytes,
    extract::{Path, State},
    http::{HeaderMap, StatusCode},
    response::{IntoResponse, Response},
    routing::{get, post},
    Extension, Json, Router,
};
use e::{delta_media_submission as media, pg::Members as _};
use serde_json::{json, Value};
use sqlx::{Postgres, Transaction};
use std::sync::Arc;
use uuid::Uuid;
use web::{Configuration, Phase, PortError, Status, SubmissionPort};
#[path = "delta_web_link_import.rs"]
pub(super) mod link_import;

fn db(_: sqlx::Error) -> Error {
    Error::Storage
}
fn me(err: e::Error) -> Error {
    match err {
        e::Error::Forbidden => Error::Forbidden,
        e::Error::NotFound => Error::NotFound,
        e::Error::Conflict => Error::Rights,
        e::Error::Invalid | e::Error::Limit => Error::Media,
        _ => Error::Storage,
    }
}
fn em(err: Error) -> e::Error {
    match err {
        Error::NotFound => e::Error::NotFound,
        Error::Forbidden | Error::Unauthenticated | Error::Rights => e::Error::Forbidden,
        Error::Conflict(_) | Error::DuplicateSource => e::Error::Conflict,
        Error::Invalid | Error::Media => e::Error::Invalid,
        _ => e::Error::Storage,
    }
}
fn principal(actor: &Actor) -> e::Principal {
    e::Principal {
        guild_id: actor.guild_id.as_str().to_owned(),
        actor_id: actor.actor_id.as_str().to_owned(),
    }
}
fn attestation(i: &web::Intent) -> RightsAttestation {
    RightsAttestation {
        license_version: i.license_version.clone(),
        policy_revision: i.policy_revision,
        wording_hash: i.wording_hash.clone(),
        adult_confirmed: i.age_18,
        rights_confirmed: i.rights_confirmed,
        third_party_cleared: i.third_party_rights,
        music_cleared: i.music_cleared,
        scope_confirmed: i.scope_confirmed,
    }
}
fn media_intent(s: &intent::Snapshot) -> Result<media::Intent, Error> {
    let source = match &s.input.source {
        intent::Source::Upload { bytes, sha256 } => media::Source::Upload {
            bytes: u64::try_from(*bytes).map_err(|_| Error::Storage)?,
            sha256: sha256.clone(),
        },
        intent::Source::Twitch { canonical_uri, .. } => media::Source::Provider {
            canonical_uri: canonical_uri.clone(),
            creator: s
                .creator_id
                .strip_prefix("twitch:")
                .ok_or(Error::Rights)?
                .to_owned(),
        },
        intent::Source::Link { canonical_uri, .. } => media::Source::Link {
            canonical_uri: canonical_uri.clone(),
        },
    };
    Ok(media::Intent {
        operation: s.operation,
        revision: u64::try_from(s.revision).map_err(|_| Error::Storage)?,
        expires_at: u64::try_from(s.expires_epoch).map_err(|_| Error::Storage)?,
        actor_binding: s.actor_binding.clone(),
        actor_key_version: u32::try_from(s.actor_key_version).map_err(|_| Error::Storage)?,
        rights_binding: s.rights_binding.clone(),
        upload_id: s.upload_id,
        source,
    })
}
const RESOLVED_MEMBER_TTL: std::time::Duration = std::time::Duration::from_secs(60);
type ResolvedMembers =
    Arc<std::sync::Mutex<std::collections::HashMap<String, (std::time::Instant, Vec<String>)>>>;
#[derive(Clone)]
struct Policy {
    runtime: Runtime,
    resolved: ResolvedMembers,
}
impl Policy {
    async fn resolve(&self, p: &e::Principal) -> Result<(), Error> {
        if p.guild_id != self.runtime.guild || !self.runtime.active() {
            return Err(Error::Forbidden);
        }
        let id = p
            .actor_id
            .strip_prefix("discord:")
            .filter(|x| e::snowflake(x))
            .ok_or(Error::Forbidden)?;
        let m = self
            .runtime
            .members
            .fresh(&p.guild_id, id)
            .await
            .map_err(me)?;
        let now = std::time::Instant::now();
        let mut map = self.resolved.lock().map_err(|_| Error::Storage)?;
        map.retain(|_, (at, _)| now.duration_since(*at) < RESOLVED_MEMBER_TTL);
        map.insert(p.actor_id.clone(), (now, m.roles));
        Ok(())
    }
    async fn resolve_review(&self, reviewer: &e::Principal, op: Uuid) -> Result<(), Error> {
        self.resolve(reviewer).await?;
        let mut tx = self.runtime.pool.begin().await.map_err(db)?;
        let creator = intent::review_subject(&mut tx, &reviewer.guild_id, op).await?;
        tx.rollback().await.map_err(db)?;
        self.resolve(&e::Principal {
            guild_id: reviewer.guild_id.clone(),
            actor_id: creator,
        })
        .await
    }
    fn resolved_roles(&self, actor_id: &str) -> Result<Vec<String>, Error> {
        let map = self.resolved.lock().map_err(|_| Error::Storage)?;
        match map.get(actor_id) {
            Some((at, roles)) if at.elapsed() < RESOLVED_MEMBER_TTL => Ok(roles.clone()),
            _ => Err(Error::Forbidden),
        }
    }
    async fn lock(&self) -> Result<Transaction<'static, Postgres>, Error> {
        self.open(false).await
    }
    async fn snapshot(&self) -> Result<Transaction<'static, Postgres>, Error> {
        self.open(true).await
    }
    async fn open(&self, read_only: bool) -> Result<Transaction<'static, Postgres>, Error> {
        let mut tx = self.runtime.pool.begin().await.map_err(db)?;
        sqlx::query(if read_only {
            "SET TRANSACTION READ ONLY"
        } else {
            "SELECT community_clips.lock_privacy_fence()"
        })
        .execute(&mut *tx)
        .await
        .map_err(db)?;
        let on: bool = sqlx::query_scalar(if read_only {
            "SELECT enabled FROM community_clips.guild_settings WHERE guild_id=$1"
        } else {
            "SELECT enabled FROM community_clips.guild_settings WHERE guild_id=$1 FOR UPDATE"
        })
        .bind(&self.runtime.guild)
        .fetch_optional(&mut *tx)
        .await
        .map_err(db)?
        .ok_or(Error::NotFound)?;
        if !self.runtime.active() || !on {
            return Err(Error::Forbidden);
        }
        Ok(tx)
    }
    async fn member_actor(&self, p: &e::Principal) -> Result<Actor, Error> {
        if p.guild_id != self.runtime.guild || !self.runtime.active() {
            return Err(Error::Forbidden);
        }
        let id = p
            .actor_id
            .strip_prefix("discord:")
            .filter(|x| e::snowflake(x))
            .ok_or(Error::Forbidden)?;
        let roles = self.resolved_roles(&p.actor_id)?;
        Ok(Actor {
            guild_id: Snowflake::try_from(p.guild_id.clone()).map_err(|_| Error::Forbidden)?,
            actor_id: CreatorId::try_from(p.actor_id.clone()).map_err(|_| Error::Forbidden)?,
            discord_user_id: Some(
                Snowflake::try_from(id.to_owned()).map_err(|_| Error::Forbidden)?,
            ),
            creator_id: None,
            roles: roles
                .into_iter()
                .map(Snowflake::try_from)
                .collect::<Result<_, _>>()
                .map_err(|_| Error::Storage)?,
            member: true,
            dashboard_read: false,
            auto_eligible: false,
        })
    }
    async fn actor(&self, p: &e::Principal) -> Result<Actor, Error> {
        self.resolve(p).await?;
        let mut actor = self.member_actor(p).await?;
        let id = p
            .actor_id
            .strip_prefix("discord:")
            .ok_or(Error::Forbidden)?;
        let linked:Vec<String>=sqlx::query_scalar("SELECT DISTINCT platform_user_id FROM core.discord_platform_connections WHERE discord_id=$1 AND platform='twitch' AND verified ORDER BY platform_user_id LIMIT 2").bind(id.parse::<i64>().map_err(|_|Error::Forbidden)?).fetch_all(&self.runtime.pool).await.map_err(db)?;
        let creator_id = if linked.len() == 1 {
            Some(CreatorId::try_from(format!("twitch:{}", linked[0])).map_err(|_| Error::Storage)?)
        } else {
            None
        };
        actor.creator_id = creator_id;
        Ok(actor)
    }
    async fn pending(
        &self,
        tx: &mut Transaction<'_, Postgres>,
        p: &e::Principal,
        op: Uuid,
    ) -> Result<intent::Snapshot, Error> {
        let actor = self.member_actor(p).await?;
        match intent::current(tx, &actor, op).await? {
            intent::Status::Pending(s) => Ok(*s),
            _ => Err(Error::Rights),
        }
    }
    async fn reviewer(
        &self,
        tx: &mut Transaction<'_, Postgres>,
        p: &e::Principal,
        op: Uuid,
        asset: Uuid,
        action: Action,
    ) -> Result<(Actor, intent::Snapshot), Error> {
        let actor = self.member_actor(p).await?;
        let roles: Vec<String> = actor.roles.iter().map(|v| v.as_str().to_owned()).collect();
        check_subject(
            tx,
            &p.guild_id,
            p.actor_id
                .strip_prefix("discord:")
                .ok_or(Error::Forbidden)?,
            &roles,
            action,
        )
        .await?;
        let creator = intent::review_subject(tx, &p.guild_id, op).await?;
        if creator == p.actor_id {
            return Err(Error::Forbidden);
        }
        let s = self
            .pending(
                tx,
                &e::Principal {
                    guild_id: p.guild_id.clone(),
                    actor_id: creator,
                },
                op,
            )
            .await?;
        let ok:bool=sqlx::query_scalar("SELECT EXISTS(SELECT 1 FROM community_clips.web_media_receipts w WHERE guild_id=$1 AND operation_id=$2 AND asset_ref=$3 AND intent_revision=$4 AND actor_binding=$5 AND rights_binding=$6 AND consumed_at IS NULL AND NOT EXISTS(SELECT 1 FROM community_clips.media_retired r WHERE r.guild_id=w.guild_id AND r.asset_ref=w.asset_ref::text))").bind(&p.guild_id).bind(op).bind(asset).bind(s.revision).bind(&s.actor_binding).bind(&s.rights_binding).fetch_one(&mut **tx).await.map_err(db)?;
        if !ok {
            return Err(Error::NotFound);
        }
        Ok((actor, s))
    }
}
#[async_trait::async_trait]
impl media::IntentPolicy for Policy {
    async fn prepare(&self, p: &e::Principal) -> e::Result<()> {
        self.resolve(p).await.map_err(em)
    }
    async fn prepare_review(&self, reviewer: &e::Principal, op: Uuid) -> e::Result<()> {
        self.resolve_review(reviewer, op).await.map_err(em)
    }
    async fn current(
        &self,
        tx: &mut Transaction<'_, Postgres>,
        p: &e::Principal,
        op: Uuid,
    ) -> e::Result<media::Intent> {
        media_intent(&self.pending(tx, p, op).await.map_err(em)?).map_err(em)
    }
    async fn bind_upload(
        &self,
        tx: &mut Transaction<'_, Postgres>,
        p: &e::Principal,
        op: Uuid,
        upload: Uuid,
    ) -> e::Result<()> {
        let actor = self.member_actor(p).await.map_err(em)?;
        intent::bind_upload_locked(tx, &actor, op, upload)
            .await
            .map_err(em)
    }
    async fn review(
        &self,
        tx: &mut Transaction<'_, Postgres>,
        p: &e::Principal,
        op: Uuid,
        asset: Uuid,
    ) -> e::Result<(media::Intent, u32, String)> {
        let (actor, s) = self
            .reviewer(tx, p, op, asset, Action::Approve)
            .await
            .map_err(em)?;
        let (v, b) = intent::reviewer_binding(&p.guild_id, &actor, op, asset).map_err(em)?;
        Ok((
            media_intent(&s).map_err(em)?,
            u32::try_from(v).map_err(|_| e::Error::Storage)?,
            b,
        ))
    }
}
struct Consume {
    policy: Policy,
    verified: media::VerifiedReceipt,
}
#[async_trait::async_trait]
impl ReviewedSubmission for Consume {
    async fn consume(
        &self,
        tx: &mut Transaction<'_, Postgres>,
        actor: &Actor,
        operation: Uuid,
        creator: &str,
        proof: &RightsAttestation,
        resolved: &CanonicalSubmission,
        grant: Uuid,
        clip: Uuid,
    ) -> Result<ReviewedAsset, Error> {
        let s = self
            .policy
            .pending(tx, &principal(actor), operation)
            .await?;
        if creator != s.creator_id
            || proof != &s.input.attestation
            || serde_json::to_value(&resolved.credit).map_err(|_| Error::Invalid)?
                != serde_json::to_value(&s.input.credit).map_err(|_| Error::Invalid)?
        {
            return Err(Error::Rights);
        }
        let i = media_intent(&s)?;
        media::consume_reviewed(tx, actor.guild_id.as_str(), &i, &self.verified, grant, clip)
            .await
            .map_err(me)?;
        let asset = self.verified.receipt();
        Ok(ReviewedAsset {
            asset: asset.asset,
            digest: asset.digest.clone(),
            bytes: asset.bytes,
            width: asset.width,
            height: asset.height,
            duration_ms: asset.duration_ms,
        })
    }
}
#[derive(Clone)]
pub(super) struct Binding {
    policy: Policy,
    api: media::SubmissionApi,
    authority: Arc<media::PgSubmissionAuthority>,
    stalled: Stalled,
}
type IntentOwner = (Option<String>, Option<Uuid>, Option<Uuid>, Option<Uuid>);
async fn accepted_current(
    conn: &mut sqlx::PgConnection,
    guild: &str,
    op: Uuid,
    grant: Uuid,
    clip: Uuid,
) -> Result<bool, Error> {
    sqlx::query_scalar("SELECT EXISTS(SELECT 1 FROM community_clips.web_media_receipts w JOIN community_clips.guild_clips c ON (c.guild_id,c.clip_id,c.grant_id)=(w.guild_id,w.consumed_clip,w.consumed_grant) JOIN community_clips.effective_grants g ON (g.guild_id,g.grant_id)=(c.guild_id,c.grant_id) JOIN community_clips.submission_intents i ON (i.guild_id,i.operation_id)=(w.guild_id,w.operation_id) WHERE w.guild_id=$1 AND w.operation_id=$2 AND w.consumed_clip=$3 AND w.consumed_grant=$4 AND i.actor_binding=w.actor_binding AND i.actor_key_version=w.actor_key_version AND i.rights_binding=w.rights_binding AND i.revision=w.intent_revision AND i.consumed_clip=w.consumed_clip AND i.consumed_grant=w.consumed_grant AND w.consumed_at IS NOT NULL AND c.rights='active' AND g.status='active' AND NOT EXISTS(SELECT 1 FROM community_clips.media_retired r WHERE r.guild_id=w.guild_id AND r.asset_ref=w.asset_ref::text))")
        .bind(guild)
        .bind(op)
        .bind(clip)
        .bind(grant)
        .fetch_one(conn)
        .await
        .map_err(db)
}
impl Binding {
    pub(super) fn from_config(runtime: Runtime) -> Result<Option<Self>, Error> {
        if !super::super::super::env_bool_default("COMMUNITY_CLIPS_WEB_SUBMISSIONS_ENABLED", false)
            || !runtime.active()
        {
            return Ok(None);
        }
        let signer = super::super::super::operating_value("CCS_WEB_RECEIPT_SIGNING_KEY")
            .ok_or(Error::Storage)?;
        let (version, value) = signer.split_once(':').ok_or(Error::Storage)?;
        let version = version.parse::<u32>().map_err(|_| Error::Storage)?;
        let raw = hex::decode(value).map_err(|_| Error::Storage)?;
        let keys =
            super::super::super::operating_value("CCS_WEB_INTENT_KEYS").ok_or(Error::Storage)?;
        for entry in keys.split(';').skip(1) {
            let (_, value) = entry.split_once(':').ok_or(Error::Storage)?;
            if hex::decode(value).map_err(|_| Error::Storage)? == raw {
                return Err(Error::Storage);
            }
        }
        Self::new(
            runtime,
            Arc::new(media::ReceiptSigner::new(version, raw).map_err(me)?),
        )
        .map(Some)
    }
    pub(super) fn new(runtime: Runtime, signer: Arc<media::ReceiptSigner>) -> Result<Self, Error> {
        let policy = Policy {
            runtime: runtime.clone(),
            resolved: Arc::default(),
        };
        let authority = Arc::new(
            media::PgSubmissionAuthority::new(
                runtime.pool.clone(),
                tokio::runtime::Handle::current(),
                Arc::new(policy.clone()),
                runtime.guild.clone(),
            )
            .map_err(me)?,
        );
        let api = media::SubmissionApi {
            worker: runtime.worker.clone(),
            authority: authority.clone(),
            providers: runtime.providers.clone(),
            fetch: Arc::new(e::ingress::PinnedHttps),
            signer,
        };
        Ok(Self {
            policy,
            api,
            authority,
            stalled: Stalled::default(),
        })
    }
    async fn media_call<T: Send + 'static>(
        &self,
        f: impl FnOnce(media::SubmissionApi) -> e::Result<T> + Send + 'static,
    ) -> Result<T, PortError> {
        let api = self.api.clone();
        e::pg::spawn_blocking_scoped(move || f(api))
            .await
            .map_err(|_| Error::Storage)?
            .map_err(|e| match e {
                e::Error::Busy => PortError::Busy,
                e::Error::Limit => PortError::Limit,
                other => PortError::Contract(me(other)),
            })
    }
    fn upload_status(op: Uuid, v: &e::store::UploadStatus) -> Result<Status, PortError> {
        if v.chunk_bytes == 0 || v.chunk_bytes > e::store::CHUNK_BYTES {
            return Err(Error::Storage.into());
        }
        Ok(Status {
            operation_id: op,
            phase: if v.completed.is_some() {
                Phase::Processing
            } else {
                Phase::Uploading
            },
            offset: v.offset.to_string(),
            chunk_bytes: u32::try_from(v.chunk_bytes).map_err(|_| Error::Storage)?,
            reason_code: None,
        })
    }
    fn phase(op: Uuid, phase: Phase, bytes: i64) -> Result<Status, PortError> {
        if bytes < 0 {
            return Err(Error::Storage.into());
        }
        Ok(Status {
            operation_id: op,
            phase,
            offset: bytes.to_string(),
            chunk_bytes: 0,
            reason_code: None,
        })
    }
    async fn snapshot(
        &self,
        p: &e::Principal,
        op: Uuid,
    ) -> Result<(intent::Status, Option<(Uuid, i64, bool)>), Error> {
        self.policy.resolve(p).await?;
        let mut tx = self.policy.lock().await?;
        let actor = self.policy.member_actor(p).await?;
        let state = intent::current(&mut tx, &actor, op).await?;
        let receipt=match &state{
   intent::Status::Pending(s)=>sqlx::query_as("SELECT asset_ref,bytes,reviewed_at IS NOT NULL FROM community_clips.web_media_receipts w WHERE guild_id=$1 AND operation_id=$2 AND actor_binding=$3 AND rights_binding=$4 AND intent_revision=$5 AND consumed_at IS NULL AND NOT EXISTS(SELECT 1 FROM community_clips.media_retired r WHERE r.guild_id=w.guild_id AND r.asset_ref=w.asset_ref::text)").bind(&p.guild_id).bind(op).bind(&s.actor_binding).bind(&s.rights_binding).bind(s.revision).fetch_optional(&mut *tx).await.map_err(db)?,
   intent::Status::Accepted{grant,clip}=>{
       if !accepted_current(&mut tx,&p.guild_id,op,*grant,*clip).await? {return Err(Error::Rights);}
       None
   },
  };
        tx.commit().await.map_err(db)?;
        Ok((state, receipt))
    }
    async fn finalize(
        &self,
        actor: &Actor,
        op: Uuid,
        s: intent::Snapshot,
        asset: Uuid,
        bytes: i64,
    ) -> Result<Status, PortError> {
        let p = principal(actor);
        let verified = self
            .media_call(move |api| {
                let token = api.reviewed_receipt(&p, op, asset)?;
                api.verify_reviewed_receipt(&p, op, asset, &token)
            })
            .await?;
        let (provider, source_id, uri, broadcaster, upload) = match s.input.source {
            intent::Source::Upload { .. } => (
                "upload",
                asset.to_string(),
                None,
                None,
                Some(s.upload_id.ok_or(Error::Rights)?),
            ),
            intent::Source::Link { .. } => ("upload", asset.to_string(), None, None, None),
            intent::Source::Twitch {
                source_id,
                canonical_uri,
            } => (
                "twitch",
                source_id,
                Some(canonical_uri),
                Some(
                    Snowflake::try_from(
                        s.creator_id
                            .strip_prefix("twitch:")
                            .ok_or(Error::Rights)?
                            .to_owned(),
                    )
                    .map_err(|_| Error::Rights)?,
                ),
                None,
            ),
        };
        let input = Submission {
            source: SourceInput {
                provider: provider.into(),
                source_id: None,
                url: uri.clone(),
                upload_id: upload,
            },
            credit: s.input.credit.clone(),
            rights_confirmation: true,
            license_version: s.input.attestation.license_version.clone(),
        };
        let receipt = verified.receipt();
        let created_at = match &receipt.source_created_at {
            Some(value) if provider == "twitch" => chrono::DateTime::parse_from_rfc3339(value)
                .map_err(|_| Error::Media)?
                .with_timezone(&chrono::Utc),
            None if provider == "upload" => s.created_at,
            _ => return Err(Error::Media.into()),
        };
        let resolved = CanonicalSubmission {
            provider: provider.into(),
            source_id,
            broadcaster_id: broadcaster,
            game_id: a::rights::DEADLOCK_GAME_ID.into(),
            created_at,
            title: "Community-Original".into(),
            source_uri: uri,
            duration_ms: Some(receipt.duration_ms),
            credit: s.input.credit,
        };
        submission::submit_attested(
            &self.policy.runtime.pool,
            actor,
            &op.to_string(),
            op,
            &input,
            resolved,
            &s.input.attestation,
            &Consume {
                policy: self.policy.clone(),
                verified,
            },
        )
        .await?;
        Self::phase(op, Phase::Accepted, bytes)
    }
}
const FINALIZE_EVERY: std::time::Duration = std::time::Duration::from_secs(60);
const FINALIZE_BACKOFF_MAX: std::time::Duration = std::time::Duration::from_secs(30 * 60);
const FINALIZE_BATCH: i64 = 20;
const FINALIZE_FORGET: std::time::Duration = std::time::Duration::from_secs(2 * 60 * 60);
type Backoff = std::collections::HashMap<Uuid, (u32, std::time::Instant)>;
type Stalled = Arc<std::sync::Mutex<Backoff>>;
impl Binding {
    async fn submitter(&self, op: Uuid) -> Result<Option<(e::Principal, Option<Uuid>)>, Error> {
        let runtime = &self.policy.runtime;
        let mut tx = self.policy.snapshot().await?;
        let row: Option<IntentOwner> = sqlx::query_as("SELECT actor_id,reimport_generation,consumed_grant,consumed_clip FROM community_clips.submission_intents WHERE guild_id=$1 AND operation_id=$2")
            .bind(&runtime.guild).bind(op).fetch_optional(&mut *tx).await.map_err(db)?;
        let (actor_id, generation, grant, clip) = row.ok_or(Error::NotFound)?;
        if let (Some(grant), Some(clip)) = (grant, clip) {
            if !accepted_current(&mut tx, &runtime.guild, op, grant, clip).await? {
                return Err(Error::Rights);
            }
            tx.commit().await.map_err(db)?;
            return Ok(None);
        }
        tx.commit().await.map_err(db)?;
        let actor_id = actor_id.ok_or(Error::Rights)?;
        if !actor_id.strip_prefix("discord:").is_some_and(e::snowflake) {
            return Err(Error::Rights);
        }
        Ok(Some((
            e::Principal {
                guild_id: runtime.guild.clone(),
                actor_id,
            },
            generation,
        )))
    }
    pub(super) async fn finalize_reviewed(&self, op: Uuid) -> Result<Status, PortError> {
        let Some((submitter, scope)) = self.submitter(op).await? else {
            return Self::phase(op, Phase::Accepted, 0);
        };
        let id = submitter
            .actor_id
            .strip_prefix("discord:")
            .ok_or(Error::Rights)?
            .to_owned();
        let member = match e::pg::request_member(&submitter.guild_id, &id) {
            Some(member) => member,
            None => self
                .policy
                .runtime
                .members
                .fresh(&submitter.guild_id, &id)
                .await
                .map_err(me)?,
        };
        e::pg::with_request_member(
            submitter.guild_id.clone(),
            id,
            member,
            self.finalize_scoped(op, submitter, scope),
        )
        .await
    }
    async fn finalize_scoped(
        &self,
        op: Uuid,
        submitter: e::Principal,
        scope: Option<Uuid>,
    ) -> Result<Status, PortError> {
        let actor = self.policy.actor(&submitter).await?;
        intent::require_session_scope(&self.policy.runtime.pool, &actor, op, scope).await?;
        match self.snapshot(&submitter, op).await? {
            (intent::Status::Pending(s), Some((asset, bytes, true))) => {
                self.finalize(&actor, op, *s, asset, bytes).await
            }
            (intent::Status::Pending(_), _) => Err(Error::Rights.into()),
            (intent::Status::Accepted { .. }, _) => Self::phase(op, Phase::Accepted, 0),
        }
    }
    async fn reviewed_pending(&self, skip: &[Uuid]) -> Result<Vec<Uuid>, Error> {
        sqlx::query_scalar("SELECT i.operation_id FROM community_clips.submission_intents i JOIN community_clips.web_media_receipts w USING(guild_id,operation_id) WHERE i.guild_id=$1 AND i.consumed_at IS NULL AND i.cancelled_at IS NULL AND i.expires_epoch>extract(epoch from clock_timestamp()) AND i.actor_binding=w.actor_binding AND i.rights_binding=w.rights_binding AND i.revision=w.intent_revision AND w.reviewed_at IS NOT NULL AND w.consumed_at IS NULL AND NOT (i.operation_id=ANY($2)) AND NOT EXISTS(SELECT 1 FROM community_clips.media_retired r WHERE r.guild_id=w.guild_id AND r.asset_ref=w.asset_ref::text) ORDER BY w.reviewed_at,i.operation_id LIMIT $3")
            .bind(&self.policy.runtime.guild)
            .bind(skip)
            .bind(FINALIZE_BATCH)
            .fetch_all(&self.policy.runtime.pool)
            .await
            .map_err(db)
    }
    fn due(&self, now: std::time::Instant) -> Vec<Uuid> {
        let Ok(mut backoff) = self.stalled.lock() else {
            return Vec::new();
        };
        backoff.retain(|_, (_, at)| now.saturating_duration_since(*at) < FINALIZE_FORGET);
        backoff
            .iter()
            .filter(|(_, (_, at))| *at > now)
            .map(|(op, _)| *op)
            .collect()
    }
    fn record(&self, op: Uuid, failed: bool, now: std::time::Instant) -> u32 {
        let Ok(mut backoff) = self.stalled.lock() else {
            return 0;
        };
        if !failed {
            backoff.remove(&op);
            return 0;
        }
        let attempts = backoff.get(&op).map_or(0, |(n, _)| *n).saturating_add(1);
        backoff.insert(op, (attempts, now + finalize_delay(attempts)));
        attempts
    }
    fn is_stalled(&self, op: Uuid) -> bool {
        self.stalled.lock().is_ok_and(|b| b.contains_key(&op))
    }
    async fn finalize_round(&self) {
        let now = std::time::Instant::now();
        let skip = self.due(now);
        let ops = match self.reviewed_pending(&skip).await {
            Ok(ops) => ops,
            Err(_) => {
                tracing::warn!("CCS reviewed submission sweep unavailable");
                return;
            }
        };
        for op in ops {
            let result = self.finalize_reviewed(op).await;
            let attempts = self.record(op, result.is_err(), now);
            if let Err(err) = result {
                tracing::warn!(operation = %op, attempts, reason = finalize_reason(&err), "CCS reviewed submission not finalized");
            }
        }
    }
    pub(super) fn spawn_finalizer(&self) {
        let me = self.clone();
        tokio::spawn(async move {
            let mut clock = tokio::time::interval(FINALIZE_EVERY);
            clock.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
            loop {
                clock.tick().await;
                me.finalize_round().await;
            }
        });
    }
    async fn intent_configuration(
        &self,
        actor: &Actor,
        scope: Option<Uuid>,
    ) -> Result<intent::Configuration, PortError> {
        Ok(match scope {
            Some(g) => intent::configuration_reimport(&self.policy.runtime.pool, actor, g).await?,
            None => intent::configuration(&self.policy.runtime.pool, actor).await?,
        })
    }
    fn link_imports(&self, cfg: &intent::Configuration) -> bool {
        cfg.allow_link && cfg.allow_upload && self.policy.runtime.worker.store.admits_new()
    }
    async fn link_status(&self, p: &e::Principal, op: Uuid) -> Result<Status, PortError> {
        let failure = link_import::failure_code(&self.policy.runtime.pool, &p.guild_id, op).await?;
        Ok(Status {
            operation_id: op,
            phase: if failure.is_some() {
                Phase::Failed
            } else {
                Phase::Processing
            },
            offset: "0".into(),
            chunk_bytes: 0,
            reason_code: failure,
        })
    }
}
#[async_trait::async_trait]
impl SubmissionPort for Binding {
    fn reviewer_router(&self) -> Router {
        reviewer_router(self.clone())
    }
    async fn configuration(
        &self,
        actor: &Actor,
        scope: Option<Uuid>,
    ) -> Result<Configuration, PortError> {
        let actor = self.policy.actor(&principal(actor)).await?;
        let cfg = self.intent_configuration(&actor, scope).await?;
        let links = self.link_imports(&cfg);
        let url: String = sqlx::query_scalar(
            "SELECT license_url FROM community_clips.discord_config WHERE guild_id=$1",
        )
        .bind(actor.guild_id.as_str())
        .fetch_optional(&self.policy.runtime.pool)
        .await
        .map_err(db)?
        .ok_or(Error::Rights)?;
        Ok(Configuration {
            license_version: cfg.license_version,
            license_url: url,
            policy_revision: cfg.license_policy_revision,
            wording_hash: cfg.wording_hash,
            max_upload_bytes: u64::try_from(cfg.max_upload_bytes)
                .map_err(|_| Error::Storage)?
                .min(self.policy.runtime.worker.store.max_upload())
                .to_string(),
            providers: if links {
                vec![
                    web::Provider::Twitch,
                    web::Provider::Youtube,
                    web::Provider::Medal,
                ]
            } else if cfg.allow_twitch
                && self.policy.runtime.worker.store.admits_new()
                && actor
                    .creator_id
                    .as_ref()
                    .and_then(|c| c.as_str().strip_prefix("twitch:"))
                    .is_some_and(|id| {
                        self.api
                            .providers
                            .supports_creator(e::ingress::Provider::Twitch, id)
                    })
            {
                vec![web::Provider::Twitch]
            } else {
                vec![]
            },
            file_upload: cfg.allow_upload && self.policy.runtime.worker.store.admits_new(),
        })
    }
    async fn begin(
        &self,
        actor: &Actor,
        i: web::Intent,
        scope: Option<Uuid>,
    ) -> Result<Status, PortError> {
        let actor = self.policy.actor(&principal(actor)).await?;
        let cfg = self.configuration(&actor, scope).await?;
        web::validate(&i, &cfg)?;
        let links = self.link_imports(&self.intent_configuration(&actor, scope).await?);
        let proof = attestation(&i);
        let op = i.operation_id;
        let source = match i.source {
            web::Source::File {
                size_bytes, sha256, ..
            } => intent::Source::Upload {
                bytes: size_bytes.parse::<i64>().map_err(|_| Error::Invalid)?,
                sha256,
            },
            web::Source::Link { provider, url } if links => link_import::source(provider, &url)?,
            web::Source::Link {
                provider: web::Provider::Twitch,
                url,
            } => {
                let reference = e::ingress::provider_reference(&url).map_err(me)?;
                if reference.provider != e::ingress::Provider::Twitch {
                    return Err(Error::Forbidden.into());
                }
                intent::Source::Twitch {
                    canonical_uri: format!("https://clips.twitch.tv/{}", reference.source_id),
                    source_id: reference.source_id,
                }
            }
            _ => return Err(Error::Forbidden.into()),
        };
        let input = intent::Input {
            source,
            credit: if i.credit_opt_out {
                Credit::OptedOut
            } else {
                Credit::Named {
                    name: i.credit_name,
                    platform: i.credit_platform,
                    profile_url: None,
                }
            },
            attestation: proof,
        };
        match scope {
            Some(g) => {
                intent::begin_reimport(&self.policy.runtime.pool, &actor, op, input, g).await?
            }
            None => intent::begin(&self.policy.runtime.pool, &actor, op, input).await?,
        };
        let p = principal(&actor);
        let (state, receipt) = self.snapshot(&p, op).await?;
        if receipt.is_some() || matches!(&state, intent::Status::Accepted { .. }) {
            return self.status(&actor, op, scope).await;
        }
        if let intent::Status::Pending(s) = &state {
            if matches!(&s.input.source, intent::Source::Link { .. }) {
                return self.link_status(&p, op).await;
            }
            if matches!(&s.input.source, intent::Source::Twitch { .. }) {
                if !self.api.providers.supports_creator(
                    e::ingress::Provider::Twitch,
                    s.creator_id.strip_prefix("twitch:").ok_or(Error::Rights)?,
                ) {
                    return Err(Error::Forbidden.into());
                }
                return Self::phase(op, Phase::Processing, 0);
            }
        }
        let v = self.media_call(move |api| api.begin_file(&p, op)).await?;
        Self::upload_status(op, &v)
    }
    async fn status(
        &self,
        actor: &Actor,
        op: Uuid,
        scope: Option<Uuid>,
    ) -> Result<Status, PortError> {
        intent::require_session_scope(&self.policy.runtime.pool, actor, op, scope).await?;
        let p = principal(actor);
        let (state, receipt) = self.snapshot(&p, op).await?;
        if matches!(state, intent::Status::Accepted { .. }) {
            return Self::phase(op, Phase::Accepted, 0);
        }
        if let Some((_, bytes, reviewed)) = receipt {
            return Self::phase(
                op,
                if reviewed {
                    Phase::Reviewed
                } else {
                    Phase::Quarantined
                },
                bytes,
            );
        }
        if matches!(&state, intent::Status::Pending(s) if matches!(&s.input.source, intent::Source::Link{..}))
        {
            return self.link_status(&p, op).await;
        }
        if matches!(&state, intent::Status::Pending(s) if matches!(&s.input.source, intent::Source::Twitch{..}))
        {
            return Self::phase(op, Phase::Processing, 0);
        }
        let v = self.media_call(move |api| api.file_status(&p, op)).await?;
        if matches!(&state,intent::Status::Pending(s) if s.upload_id.is_some_and(|id|id!=v.upload_id))
        {
            return Err(Error::Rights.into());
        }
        Self::upload_status(op, &v)
    }
    async fn chunk(
        &self,
        actor: &Actor,
        op: Uuid,
        offset: u64,
        bytes: Bytes,
        scope: Option<Uuid>,
    ) -> Result<Status, PortError> {
        intent::require_session_scope(&self.policy.runtime.pool, actor, op, scope).await?;
        let p = principal(actor);
        let (state, receipt) = self.snapshot(&p, op).await?;
        let intent::Status::Pending(s) = state else {
            return Err(Error::Rights.into());
        };
        if !matches!(&s.input.source, intent::Source::Upload { .. }) || receipt.is_some() {
            return Err(Error::Rights.into());
        }
        let expected = s.upload_id.ok_or(Error::Rights)?;
        let v = self
            .media_call(move |api| {
                if api.file_status(&p, op)?.upload_id != expected {
                    return Err(e::Error::Forbidden);
                }
                api.append_file(&p, op, offset, &bytes)
            })
            .await?;
        if v.upload_id != expected {
            return Err(Error::Rights.into());
        }
        Self::upload_status(op, &v)
    }
    async fn complete(
        &self,
        actor: &Actor,
        op: Uuid,
        scope: Option<Uuid>,
    ) -> Result<Status, PortError> {
        intent::require_session_scope(&self.policy.runtime.pool, actor, op, scope).await?;
        let actor = self.policy.actor(&principal(actor)).await?;
        let p = principal(&actor);
        let (state, receipt) = self.snapshot(&p, op).await?;
        let intent::Status::Pending(s) = state else {
            return Self::phase(op, Phase::Accepted, 0);
        };
        if let Some((asset, bytes, reviewed)) = receipt {
            if reviewed {
                return self.finalize(&actor, op, *s, asset, bytes).await;
            }
            return Self::phase(op, Phase::Quarantined, bytes);
        }
        if matches!(s.input.source, intent::Source::Link { .. }) {
            return self.link_status(&p, op).await;
        }
        if matches!(s.input.source, intent::Source::Twitch { .. }) {
            self.media_call(move |api| api.import_provider(&p, op))
                .await?;
        } else {
            let expected = s.upload_id.ok_or(Error::Rights)?;
            self.media_call(move |api| {
                if api.file_status(&p, op)?.upload_id != expected {
                    return Err(e::Error::Forbidden);
                }
                api.complete_file(&p, op)
            })
            .await?;
        }
        self.status(&actor, op, scope).await
    }
}
fn finalize_delay(attempts: u32) -> std::time::Duration {
    FINALIZE_EVERY
        .saturating_mul(2u32.saturating_pow(attempts.min(6)))
        .min(FINALIZE_BACKOFF_MAX)
}
fn finalize_reason(err: &PortError) -> &'static str {
    match err {
        PortError::Busy => "media_busy",
        PortError::Limit => "limit",
        PortError::Contract(Error::Storage) => "unavailable",
        PortError::Contract(Error::Forbidden | Error::Unauthenticated) => "submitter_not_member",
        PortError::Contract(_) => "refused",
    }
}
fn response(result: Result<Value, Error>) -> Response {
    match result {
        Ok(v) => Json(json!({"data":v})).into_response(),
        Err(e) => (
            StatusCode::from_u16(e.status()).unwrap_or(StatusCode::SERVICE_UNAVAILABLE),
            Json(e.body(Uuid::new_v4().to_string())),
        )
            .into_response(),
    }
}
async fn list_review(
    State(b): State<Binding>,
    Extension(s): Extension<a::dashboard::VerifiedSession>,
) -> Response {
    let result=async{
        let p=principal(&s.actor);b.policy.resolve(&p).await?;let mut tx=b.policy.lock().await?;
        let actor=b.policy.member_actor(&p).await?;let roles:Vec<String>=actor.roles.iter().map(|v|v.as_str().to_owned()).collect();
        check_subject(&mut tx,&p.guild_id,p.actor_id.strip_prefix("discord:").ok_or(Error::Forbidden)?,&roles,Action::Review).await?;
        let mut items:Vec<Value>=sqlx::query_scalar("SELECT jsonb_build_object('operation_id',i.operation_id,'created_at',i.created_at,'reviewed',w.reviewed_at IS NOT NULL,'size_bytes',w.bytes::text,'duration_ms',w.duration_ms) FROM community_clips.submission_intents i JOIN community_clips.web_media_receipts w USING(guild_id,operation_id) WHERE i.guild_id=$1 AND i.consumed_at IS NULL AND i.cancelled_at IS NULL AND i.expires_epoch>extract(epoch from clock_timestamp()) AND i.actor_binding=w.actor_binding AND i.rights_binding=w.rights_binding AND w.consumed_at IS NULL AND NOT EXISTS(SELECT 1 FROM community_clips.media_retired r WHERE r.guild_id=w.guild_id AND r.asset_ref=w.asset_ref::text) ORDER BY i.created_at LIMIT 101")
            .bind(&p.guild_id).fetch_all(&mut *tx).await.map_err(db)?;
        tx.commit().await.map_err(db)?;
        for item in &mut items {
            let stalled = item.get("operation_id").and_then(Value::as_str).and_then(|v| Uuid::parse_str(v).ok()).is_some_and(|op| b.is_stalled(op));
            if let Some(o) = item.as_object_mut() {
                o.insert("stalled".into(), Value::Bool(stalled));
            }
        }
        Ok(super::super::owner::Capped::new(items,100).json())
    }.await;
    response(result)
}
struct PreviewGate {
    policy: Policy,
    handle: tokio::runtime::Handle,
}
impl PreviewGate {
    async fn verify(&self, c: &e::Check<'_>, read_only: bool) -> e::Result<()> {
        let mut tx = if read_only {
            self.policy.snapshot().await
        } else {
            self.policy.lock().await
        }
        .map_err(em)?;
        self.policy
            .reviewer(
                &mut tx,
                c.principal,
                c.resource,
                c.asset.ok_or(e::Error::Forbidden)?,
                Action::Review,
            )
            .await
            .map_err(em)?;
        tx.commit().await.map_err(|_| e::Error::Storage)
    }
}
impl e::Gate for PreviewGate {
    fn recheck(&self, c: &e::Check<'_>) -> e::Result<()> {
        if c.action != e::Action::Preview || c.lease.is_some() {
            return Err(e::Error::Forbidden);
        }
        self.handle.block_on(self.verify(c, true))
    }
    fn allowed(&self, c: &e::Check<'_>) -> e::Result<()> {
        if c.action != e::Action::Preview || c.lease.is_some() {
            return Err(e::Error::Forbidden);
        }
        self.handle.block_on(async {
            self.policy
                .resolve_review(c.principal, c.resource)
                .await
                .map_err(em)?;
            self.verify(c, false).await
        })
    }
}
async fn preview(
    State(b): State<Binding>,
    Extension(s): Extension<a::dashboard::VerifiedSession>,
    Path(op): Path<Uuid>,
    headers: HeaderMap,
) -> Response {
    let p = principal(&s.actor);
    let asset:Option<Uuid>=match sqlx::query_scalar("SELECT asset_ref FROM community_clips.web_media_receipts WHERE guild_id=$1 AND operation_id=$2").bind(&p.guild_id).bind(op).fetch_optional(&b.policy.runtime.pool).await{
        Ok(v)=>v,Err(_)=>return StatusCode::SERVICE_UNAVAILABLE.into_response()};
    let Some(asset) = asset else {
        return StatusCode::NOT_FOUND.into_response();
    };
    let handle = tokio::runtime::Handle::current();
    match e::pg::spawn_blocking_scoped(move || {
        let reader = b.policy.runtime.worker.store.open(
            Arc::new(PreviewGate {
                policy: b.policy.clone(),
                handle,
            }),
            e::store::Access {
                principal: p,
                action: e::Action::Preview,
                resource: op,
                revision: None,
                asset,
                lease: None,
            },
            e::store::now() + 120,
        )?;
        e::api::review_stream(reader, &headers)
    })
    .await
    {
        Ok(Ok(v)) => v,
        Ok(Err(e::Error::Busy)) => (
            StatusCode::SERVICE_UNAVAILABLE,
            [("Retry-After", "1")],
            Json(json!({"code":"media_busy"})),
        )
            .into_response(),
        Ok(Err(e::Error::Limit)) => StatusCode::PAYLOAD_TOO_LARGE.into_response(),
        Ok(Err(err)) => response(Err(me(err))),
        Err(_) => StatusCode::SERVICE_UNAVAILABLE.into_response(),
    }
}
#[derive(serde::Deserialize)]
#[serde(deny_unknown_fields)]
struct Review {
    confirmed_deadlock: bool,
}
async fn approve(
    State(b): State<Binding>,
    Extension(s): Extension<a::dashboard::VerifiedSession>,
    Path(op): Path<Uuid>,
    Json(v): Json<Review>,
) -> Response {
    let result=async{
        if !v.confirmed_deadlock{return Err(Error::Invalid);}
        let p=principal(&s.actor);b.policy.resolve_review(&p,op).await?;let mut tx=b.policy.lock().await?;
        let asset:Uuid=sqlx::query_scalar("SELECT asset_ref FROM community_clips.web_media_receipts WHERE guild_id=$1 AND operation_id=$2").bind(&p.guild_id).bind(op).fetch_optional(&mut *tx).await.map_err(db)?.ok_or(Error::NotFound)?;
        b.policy.reviewer(&mut tx,&p,op,asset,Action::Approve).await?;
        tx.commit().await.map_err(db)?;
        let auth=b.authority.clone();
        e::pg::spawn_blocking_scoped(move||auth.approve_review(&p,op,asset)).await.map_err(|_|Error::Storage)?.map_err(me)?;
        let finalizer = b.clone();
        tokio::spawn(async move {
            let result = finalizer.finalize_reviewed(op).await;
            finalizer.record(op, result.is_err(), std::time::Instant::now());
            if let Err(err) = result {
                tracing::warn!(operation = %op, reason = finalize_reason(&err), "CCS reviewed submission left for the sweep");
            }
        });
        Ok(json!({"reviewed":true}))
    }.await;
    response(result)
}
pub(super) fn reviewer_router(b: Binding) -> Router {
    Router::new()
        .route("/community-clips/review/web", get(list_review))
        .route("/community-clips/review/web/{op}/preview", get(preview))
        .route("/community-clips/review/web/{op}/approve", post(approve))
        .with_state(b)
}
#[cfg(test)]
mod finalizer_tests {
    #![allow(clippy::unwrap_used)]
    use super::{a, e, finalize_delay, intent, media, Binding, Phase, Runtime, FINALIZE_FORGET};
    use a::{
        contract::{CreatorId, Credit, Snowflake},
        rights::{attestation::RightsAttestation, Actor},
    };
    use sqlx::PgPool;
    use std::{
        sync::Arc,
        time::{Duration, Instant},
    };
    use uuid::Uuid;

    const BOUND: &str = "abababababababababababababababababababababababababababababababab";
    const OTHER: &str = "cdcdcdcdcdcdcdcdcdcdcdcdcdcdcdcdcdcdcdcdcdcdcdcdcdcdcdcdcdcdcdcd";

    struct CleanScan;
    impl e::scan::Scanner for CleanScan {
        fn scan(&self, _: &std::path::Path, _: u64) -> e::scan::Verdict {
            e::scan::Verdict::Clean
        }
        fn available(&self) -> bool {
            true
        }
        fn scan_policy(
            &self,
            _: &std::path::Path,
            _: u64,
            _: e::scan::ScanPolicy,
        ) -> e::scan::Verdict {
            e::scan::Verdict::Clean
        }
    }

    async fn guild(pool: &PgPool) {
        sqlx::query("UPDATE community_clips.privacy_restore_fence SET blocked=false,verified_at=now(),verified_through=required_through WHERE singleton").execute(pool).await.unwrap();
        sqlx::query(
            "INSERT INTO community_clips.guild_settings(guild_id,owner_id,enabled) VALUES('123','42',true)",
        )
        .execute(pool)
        .await
        .unwrap();
        sqlx::query("INSERT INTO community_clips.submission_intent_policies(guild_id,revision,approved_at,active,max_upload_bytes,intent_ttl_seconds,allow_upload) VALUES('123',1,now(),true,1000000,3600,true)").execute(pool).await.unwrap();
    }

    async fn licensed(pool: &PgPool) {
        sqlx::query("INSERT INTO community_clips.license_versions VALUES('123','fixture','synthetic fixture',sha256(convert_to('synthetic fixture','UTF8')),now())").execute(pool).await.unwrap();
        sqlx::query("INSERT INTO community_clips.grant_attestation_policies(guild_id,license_version,revision,wording_hash,approved_at,active) SELECT guild_id,version,1,wording_hash,now(),true FROM community_clips.license_versions WHERE guild_id='123'").execute(pool).await.unwrap();
        sqlx::query("UPDATE community_clips.guild_settings SET current_license_version='fixture' WHERE guild_id='123'").execute(pool).await.unwrap();
    }

    async fn pending(pool: &PgPool, rights: &str, reviewed: bool) -> (Uuid, Uuid) {
        let op = Uuid::new_v4();
        let asset = Uuid::new_v4();
        sqlx::query("INSERT INTO community_clips.submission_intents(guild_id,operation_id,policy_revision,expires_epoch,actor_key_version,actor_binding,creator_key_version,creator_binding,rights_binding,actor_id,creator_id,input) VALUES('123',$1,1,extract(epoch from clock_timestamp())::bigint+3600,1,$2,1,$2,$2,'discord:501','discord:501','{}')")
            .bind(op).bind(BOUND).execute(pool).await.unwrap();
        sqlx::query("INSERT INTO community_clips.web_media_receipts(guild_id,operation_id,intent_revision,actor_key_version,actor_binding,rights_binding,provenance,provider,scan_policy,source_id,asset_ref,digest,bytes,duration_ms,width,height,expires_epoch,reviewed_at,reviewer_key_version,reviewer_binding) VALUES('123',$1,1,1,$2,$3,$2,'upload','reputation_required',$4::text,$4,$2,1,1,1280,720,extract(epoch from clock_timestamp())::bigint+3600,CASE WHEN $5 THEN clock_timestamp() END,CASE WHEN $5 THEN 1 END,CASE WHEN $5 THEN $2 END)")
            .bind(op).bind(BOUND).bind(rights).bind(asset).bind(reviewed).execute(pool).await.unwrap();
        (op, asset)
    }

    fn actor(id: &str) -> Actor {
        Actor {
            guild_id: Snowflake::try_from("123".to_owned()).unwrap(),
            actor_id: CreatorId::try_from(format!("discord:{id}")).unwrap(),
            discord_user_id: Some(Snowflake::try_from(id.to_owned()).unwrap()),
            creator_id: None,
            roles: vec![],
            member: true,
            dashboard_read: false,
            auto_eligible: false,
        }
    }

    async fn as_member<F: std::future::Future>(id: &str, f: F) -> F::Output {
        e::pg::with_request_member(
            "123".into(),
            id.into(),
            e::pg::Member {
                roles: vec![],
                dashboard_read: false,
            },
            f,
        )
        .await
    }

    fn binding(pool: &PgPool, root: &std::path::Path, store: Option<e::store::Store>) -> Binding {
        let mut runtime = Runtime::for_router_test(pool.clone(), "123", root).unwrap();
        if let Some(store) = store {
            runtime.worker = Arc::new(e::worker::MediaWorker {
                store,
                probe: e::probe::Sandbox {
                    timeout_seconds: 20,
                },
            });
        }
        Binding::new(
            runtime,
            Arc::new(media::ReceiptSigner::new(1, vec![7; 32]).unwrap()),
        )
        .unwrap()
    }

    fn video(root: &std::path::Path) -> Vec<u8> {
        let path = root.join("fixture.mp4");
        assert!(std::process::Command::new("/usr/bin/ffmpeg")
            .args([
                "-v",
                "error",
                "-f",
                "lavfi",
                "-i",
                "color=size=1280x720:rate=10:color=blue",
                "-t",
                "0.3",
                "-c:v",
                "libx264",
                "-threads",
                "1",
                "-pix_fmt",
                "yuv420p",
                "-y"
            ])
            .arg(&path)
            .status()
            .unwrap()
            .success());
        std::fs::read(&path).unwrap()
    }

    async fn upload(b: &Binding, op: Uuid, bytes: Vec<u8>) -> Uuid {
        let api = b.api.clone();
        let p = e::Principal {
            guild_id: "123".into(),
            actor_id: "discord:501".into(),
        };
        as_member(
            "501",
            e::pg::spawn_blocking_scoped(move || {
                api.begin_file(&p, op)?;
                api.append_file(&p, op, 0, &bytes)?;
                api.complete_file(&p, op)
            }),
        )
        .await
        .unwrap()
        .unwrap()
        .asset_ref
    }

    async fn approve(pool: &PgPool, op: Uuid, asset: Uuid) {
        let (version, binding) = intent::reviewer_binding("123", &actor("42"), op, asset).unwrap();
        let n = sqlx::query("UPDATE community_clips.web_media_receipts SET reviewed_at=clock_timestamp(),reviewer_key_version=$3,reviewer_binding=$4 WHERE guild_id='123' AND operation_id=$1 AND asset_ref=$2 AND reviewed_at IS NULL")
            .bind(op)
            .bind(asset)
            .bind(version)
            .bind(binding)
            .execute(pool)
            .await
            .unwrap()
            .rows_affected();
        assert_eq!(n, 1);
    }

    async fn counts(pool: &PgPool, op: Uuid) -> (i64, i64, bool, bool) {
        sqlx::query_as("SELECT (SELECT count(*) FROM community_clips.guild_clips WHERE guild_id='123'),(SELECT count(*) FROM community_clips.grant_events WHERE guild_id='123' AND idempotency_key=$2),(SELECT consumed_at IS NOT NULL FROM community_clips.submission_intents WHERE guild_id='123' AND operation_id=$1),(SELECT consumed_at IS NOT NULL FROM community_clips.web_media_receipts WHERE guild_id='123' AND operation_id=$1)")
            .bind(op)
            .bind(format!("submission:{op}"))
            .fetch_one(pool)
            .await
            .unwrap()
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    #[ignore = "requires CENTRAL_TEST_DSN; run via test-db-run"]
    async fn server_finalizes_a_reviewed_upload_once_for_a_member_submitter() {
        let _ = a::rights::evidence::initialize(
            &format!("1;1:{}", "12".repeat(32)),
            &format!("1;1:{}", "34".repeat(32)),
        );
        let _ = intent::initialize(&format!("1;1:{}", "56".repeat(32)));
        let db = dl_central_db::test_pool().await.unwrap();
        let pool = db.pool();
        guild(pool).await;
        licensed(pool).await;
        let dir = tempfile::tempdir().unwrap();
        let bytes = video(dir.path());
        let store = e::store::Store::new(dir.path().join("media"), 10_000_000, 50_000_000)
            .unwrap()
            .with_scanner(Arc::new(CleanScan));
        let b = binding(pool, dir.path(), Some(store));
        let submitter = actor("501");
        let cfg = intent::configuration(pool, &submitter).await.unwrap();
        let op = Uuid::new_v4();
        intent::begin(
            pool,
            &submitter,
            op,
            intent::Input {
                source: intent::Source::Upload {
                    bytes: i64::try_from(bytes.len()).unwrap(),
                    sha256: e::sha256(&bytes),
                },
                credit: Credit::Named {
                    name: "fixture".into(),
                    platform: "discord".into(),
                    profile_url: None,
                },
                attestation: RightsAttestation {
                    license_version: cfg.license_version.clone(),
                    policy_revision: cfg.license_policy_revision,
                    wording_hash: cfg.wording_hash.clone(),
                    adult_confirmed: true,
                    rights_confirmed: true,
                    third_party_cleared: true,
                    music_cleared: true,
                    scope_confirmed: true,
                },
            },
        )
        .await
        .unwrap();
        let asset = upload(&b, op, bytes).await;
        assert!(as_member("501", b.finalize_reviewed(op)).await.is_err());
        assert_eq!(b.reviewed_pending(&[]).await.unwrap(), Vec::<Uuid>::new());
        approve(pool, op, asset).await;
        assert_eq!(b.reviewed_pending(&[]).await.unwrap(), vec![op]);
        as_member("501", b.finalize_round()).await;
        assert!(!b.is_stalled(op));
        assert_eq!(counts(pool, op).await, (1, 1, true, true));
        assert!(b.reviewed_pending(&[]).await.unwrap().is_empty());
        let stored: (String, String, String, String) = sqlx::query_as("SELECT c.provider,c.source_id,c.asset,g.creator_id FROM community_clips.guild_clips c JOIN community_clips.effective_grants g USING(guild_id,grant_id) WHERE c.guild_id='123'")
            .fetch_one(pool)
            .await
            .unwrap();
        assert_eq!(
            stored,
            (
                "upload".into(),
                asset.to_string(),
                "ready".into(),
                "discord:501".into()
            )
        );
        let replay = as_member("501", b.finalize_reviewed(op)).await.unwrap();
        assert_eq!(replay.phase, Phase::Accepted);
        assert_eq!(counts(pool, op).await, (1, 1, true, true));
        sqlx::query(
            "INSERT INTO community_clips.media_retired(guild_id,asset_ref) VALUES('123',$1)",
        )
        .bind(asset.to_string())
        .execute(pool)
        .await
        .unwrap();
        assert!(b.finalize_reviewed(op).await.is_err());
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    #[ignore = "requires CENTRAL_TEST_DSN; run via test-db-run"]
    async fn sweep_picks_only_current_reviewed_receipts_and_backs_off_failures() {
        let db = dl_central_db::test_pool().await.unwrap();
        let pool = db.pool();
        guild(pool).await;
        let (ready, _) = pending(pool, BOUND, true).await;
        pending(pool, BOUND, false).await;
        pending(pool, OTHER, true).await;
        let (_, retired) = pending(pool, BOUND, true).await;
        sqlx::query(
            "INSERT INTO community_clips.media_retired(guild_id,asset_ref) VALUES('123',$1)",
        )
        .bind(retired.to_string())
        .execute(pool)
        .await
        .unwrap();
        let dir = tempfile::tempdir().unwrap();
        let b = binding(pool, dir.path(), None);
        assert_eq!(b.reviewed_pending(&[]).await.unwrap(), vec![ready]);
        assert!(b.reviewed_pending(&[ready]).await.unwrap().is_empty());
        let entry = |op| b.stalled.lock().unwrap().get(&op).copied();
        as_member("501", b.finalize_round()).await;
        let (attempts, first) = entry(ready).unwrap();
        assert_eq!(attempts, 1);
        assert!(b.is_stalled(ready));
        as_member("501", b.finalize_round()).await;
        assert_eq!(entry(ready), Some((1, first)));
        b.stalled.lock().unwrap().insert(ready, (1, Instant::now()));
        let before = Instant::now();
        as_member("501", b.finalize_round()).await;
        let (attempts, next) = entry(ready).unwrap();
        assert_eq!(attempts, 2);
        assert!(next >= before + finalize_delay(2));
        assert_eq!(b.due(Instant::now()), vec![ready]);
        assert!(b.due(next + FINALIZE_FORGET).is_empty());
        assert!(!b.is_stalled(ready));
        assert_eq!(b.record(ready, false, Instant::now()), 0);
        assert!(!b.is_stalled(ready));
        let consumed: bool = sqlx::query_scalar("SELECT consumed_at IS NOT NULL FROM community_clips.submission_intents WHERE guild_id='123' AND operation_id=$1")
            .bind(ready)
            .fetch_one(pool)
            .await
            .unwrap();
        assert!(!consumed);
    }

    #[test]
    fn finalize_delay_doubles_up_to_the_cap() {
        assert_eq!(finalize_delay(1), Duration::from_secs(120));
        assert_eq!(finalize_delay(2), Duration::from_secs(240));
        assert_eq!(finalize_delay(4), Duration::from_secs(960));
        assert_eq!(finalize_delay(5), Duration::from_secs(30 * 60));
        assert_eq!(finalize_delay(u32::MAX), Duration::from_secs(30 * 60));
    }
}
