use crate::{
    api::Authority,
    export::{Branding, ExportSnapshot},
    store::{now, Access, GuardedReader, Store},
    Action, Check, Error, Gate, Kind, Principal, Result,
};
use sha2::{Digest, Sha256};
use sqlx::{PgPool, Postgres, Row, Transaction};
use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use uuid::Uuid;

const MEMBER_RECHECK_WINDOW: Duration = Duration::from_secs(60);
type SeenMembers = Arc<Mutex<HashMap<(String, String), (Member, Instant)>>>;

#[derive(Clone, Debug)]
pub struct Member {
    pub roles: Vec<String>,
    pub dashboard_read: bool,
}
#[async_trait::async_trait]
pub trait Members: Send + Sync {
    async fn fresh(&self, guild: &str, discord_id: &str) -> Result<Member>;
}
#[derive(Clone)]
pub struct RequestMember {
    guild: String,
    discord_id: String,
    member: Member,
    since: Instant,
    stream: bool,
}
tokio::task_local! {
    static REQUEST_MEMBER: RequestMember;
}
pub const REQUEST_MEMBER_DEFAULT_SECS: u64 = 60;
static REQUEST_MEMBER_MAX_AGE: std::sync::OnceLock<Duration> = std::sync::OnceLock::new();
pub fn configure_request_member_max_age(age: Duration) -> bool {
    REQUEST_MEMBER_MAX_AGE.set(age).is_ok()
}
fn request_member_max_age() -> Duration {
    REQUEST_MEMBER_MAX_AGE
        .get()
        .copied()
        .unwrap_or(Duration::from_secs(REQUEST_MEMBER_DEFAULT_SECS))
}
pub async fn with_request_member<F: std::future::Future>(
    guild: String,
    discord_id: String,
    member: Member,
    f: F,
) -> F::Output {
    REQUEST_MEMBER
        .scope(
            RequestMember {
                guild,
                discord_id,
                member,
                since: Instant::now(),
                stream: false,
            },
            f,
        )
        .await
}
pub fn request_member(guild: &str, discord_id: &str) -> Option<Member> {
    REQUEST_MEMBER
        .try_with(|s| {
            (s.guild == guild
                && s.discord_id == discord_id
                && s.since.elapsed() < request_member_max_age())
            .then(|| s.member.clone())
        })
        .ok()
        .flatten()
}
pub async fn spawn_blocking_scoped<R, F>(f: F) -> std::result::Result<R, tokio::task::JoinError>
where
    R: Send + 'static,
    F: FnOnce() -> R + Send + 'static,
{
    let scope = REQUEST_MEMBER.try_with(Clone::clone).ok();
    tokio::task::spawn_blocking(move || match scope {
        Some(s) => REQUEST_MEMBER.sync_scope(s, f),
        None => f(),
    })
    .await
}
pub fn in_stream() -> bool {
    REQUEST_MEMBER.try_with(|s| s.stream).unwrap_or(false)
}
pub fn spawn_thread_scoped<F>(f: F)
where
    F: FnOnce() + Send + 'static,
{
    let scope = REQUEST_MEMBER
        .try_with(|s| RequestMember {
            stream: true,
            ..s.clone()
        })
        .ok();
    std::thread::spawn(move || match scope {
        Some(s) => REQUEST_MEMBER.sync_scope(s, f),
        None => f(),
    });
}
#[derive(Clone)]
pub struct PgAuthority {
    pool: PgPool,
    runtime: tokio::runtime::Handle,
    members: Arc<dyn Members>,
    seen: SeenMembers,
    guild: String,
    retention_policy: Option<Arc<dyn RetentionPolicy>>,
}
#[derive(Clone, Debug)]
pub struct RetentionDecision {
    pub guild: String,
    pub asset: Uuid,
    pub revision: u64,
    pub due_epoch: u64,
    pub delete: bool,
    pub hold: bool,
    pub active_project: bool,
    pub pending_ack: bool,
}
#[async_trait::async_trait]
pub trait RetentionPolicy: Send + Sync {
    async fn decision(
        &self,
        tx: &mut Transaction<'_, Postgres>,
        item: &crate::store::LocalRef,
        guild: &str,
    ) -> Result<RetentionDecision>;
}
impl RetentionDecision {
    fn permits(&self, guild: &str, asset: Uuid, at: u64) -> bool {
        self.guild == guild
            && self.asset == asset
            && self.revision > 0
            && self.due_epoch > 0
            && self.due_epoch <= at
            && self.delete
            && !self.hold
            && !self.active_project
            && !self.pending_ack
    }
}
#[derive(Clone, Debug)]
pub struct PublisherBinding {
    pub asset: Uuid,
    pub size: u64,
    pub checksum: String,
    pub expires: u64,
}
fn db(_: sqlx::Error) -> Error {
    Error::Storage
}
fn rev(v: Option<u64>) -> Result<i64> {
    i64::try_from(v.ok_or(Error::Forbidden)?).map_err(|_| Error::Invalid)
}
fn token_hash(s: &str) -> Result<Vec<u8>> {
    let u = Uuid::parse_str(s).map_err(|_| Error::Forbidden)?;
    if u.is_nil() {
        return Err(Error::Forbidden);
    }
    Ok(Sha256::digest(u.as_bytes()).to_vec())
}
fn permit(v: bool) -> Result<()> {
    if v {
        Ok(())
    } else {
        Err(Error::Forbidden)
    }
}
impl PgAuthority {
    pub fn new(
        pool: PgPool,
        runtime: tokio::runtime::Handle,
        members: Arc<dyn Members>,
        guild: String,
    ) -> Result<Self> {
        if !crate::snowflake(&guild) {
            return Err(Error::Invalid);
        }
        Ok(Self {
            pool,
            runtime,
            members,
            seen: Arc::default(),
            guild,
            retention_policy: None,
        })
    }
    pub fn with_retention_policy(mut self, policy: Arc<dyn RetentionPolicy>) -> Self {
        self.retention_policy = Some(policy);
        self
    }
    pub fn service(&self, role: &str) -> Principal {
        Principal {
            guild_id: self.guild.clone(),
            actor_id: format!("service:{role}"),
        }
    }
    fn scope(&self, p: &Principal) -> Result<()> {
        p.validate()?;
        permit(p.guild_id == self.guild)
    }
    async fn lock(&self, p: &Principal, enabled: bool) -> Result<Transaction<'static, Postgres>> {
        self.lock_mode(p, enabled, false).await
    }
    async fn lock_mode(
        &self,
        p: &Principal,
        enabled: bool,
        read: bool,
    ) -> Result<Transaction<'static, Postgres>> {
        self.scope(p)?;
        let mut tx = self.pool.begin().await.map_err(db)?;
        sqlx::query(if read {
            "SELECT community_clips.lock_privacy_read_fence()"
        } else {
            "SELECT community_clips.lock_privacy_fence()"
        })
        .execute(&mut *tx)
        .await
        .map_err(db)?;
        let on: bool = sqlx::query_scalar(if read {
            "SELECT enabled FROM community_clips.guild_settings WHERE guild_id=$1 FOR SHARE"
        } else {
            "SELECT enabled FROM community_clips.guild_settings WHERE guild_id=$1 FOR UPDATE"
        })
        .bind(&p.guild_id)
        .fetch_optional(&mut *tx)
        .await
        .map_err(db)?
        .ok_or(Error::NotFound)?;
        Self::admit(&mut tx, p, enabled, on).await?;
        Ok(tx)
    }
    async fn snapshot(
        &self,
        p: &Principal,
        enabled: bool,
    ) -> Result<Transaction<'static, Postgres>> {
        self.scope(p)?;
        let mut tx = self.pool.begin().await.map_err(db)?;
        sqlx::query("SET TRANSACTION READ ONLY")
            .execute(&mut *tx)
            .await
            .map_err(db)?;
        let on: bool = sqlx::query_scalar(
            "SELECT enabled FROM community_clips.guild_settings WHERE guild_id=$1",
        )
        .bind(&p.guild_id)
        .fetch_optional(&mut *tx)
        .await
        .map_err(db)?
        .ok_or(Error::NotFound)?;
        Self::admit(&mut tx, p, enabled, on).await?;
        Ok(tx)
    }
    async fn admit(
        tx: &mut Transaction<'static, Postgres>,
        p: &Principal,
        enabled: bool,
        on: bool,
    ) -> Result<()> {
        if enabled {
            permit(on)?;
            let ready: bool = sqlx::query_scalar("SELECT community_clips.privacy_restore_ready()")
                .fetch_one(&mut **tx)
                .await
                .map_err(db)?;
            permit(ready)?;
        }
        let erased:bool=sqlx::query_scalar("SELECT EXISTS(SELECT 1 FROM community_clips.erased_subjects WHERE subject_hash=community_clips.subject_hash($1))").bind(&p.actor_id).fetch_one(&mut **tx).await.map_err(db)?;
        permit(!erased)
    }
    async fn member(&self, p: &Principal) -> Result<Member> {
        self.scope(p)?;
        let id = p
            .actor_id
            .strip_prefix("discord:")
            .filter(|s| crate::snowflake(s))
            .ok_or(Error::Forbidden)?;
        let m = self.members.fresh(&p.guild_id, id).await?;
        let mut seen = self.seen.lock().map_err(|_| Error::Storage)?;
        seen.retain(|_, (_, at)| at.elapsed() < MEMBER_RECHECK_WINDOW);
        seen.insert(
            (p.guild_id.clone(), p.actor_id.clone()),
            (m.clone(), Instant::now()),
        );
        Ok(m)
    }
    fn recent_member(&self, p: &Principal) -> Result<Member> {
        self.scope(p)?;
        let seen = self.seen.lock().map_err(|_| Error::Storage)?;
        seen.get(&(p.guild_id.clone(), p.actor_id.clone()))
            .filter(|(_, at)| at.elapsed() < MEMBER_RECHECK_WINDOW)
            .map(|(m, _)| m.clone())
            .ok_or(Error::Forbidden)
    }
    async fn role(
        &self,
        tx: &mut Transaction<'_, Postgres>,
        p: &Principal,
        m: &Member,
        action: &str,
    ) -> Result<()> {
        let id = p
            .actor_id
            .strip_prefix("discord:")
            .ok_or(Error::Forbidden)?;
        let revision: Option<i64> =
            sqlx::query_scalar("SELECT community_clips.web_permission_revision($1,$2,$3,$4)")
                .bind(&p.guild_id)
                .bind(id)
                .bind(&m.roles)
                .bind(action)
                .fetch_one(&mut **tx)
                .await
                .map_err(db)?;
        permit(revision.is_some())
    }
    async fn project(
        &self,
        tx: &mut Transaction<'_, Postgres>,
        p: &Principal,
        id: Uuid,
        r: i64,
    ) -> Result<()> {
        let ok:bool=sqlx::query_scalar("SELECT EXISTS(SELECT 1 FROM community_clips.projects WHERE guild_id=$1 AND project_id=$2 AND state NOT IN ('blocked','published','publishing') AND community_clips.project_use_gate($1,$2,revision) AND community_clips.upload_revision_valid($1,$2,$3))").bind(&p.guild_id).bind(id).bind(r).fetch_one(&mut **tx).await.map_err(db)?;
        permit(ok)
    }
    async fn export_row(
        &self,
        tx: &mut Transaction<'_, Postgres>,
        p: &Principal,
        id: Uuid,
        revision: Option<i64>,
        asset: Option<Uuid>,
    ) -> Result<sqlx::postgres::PgRow> {
        sqlx::query("SELECT e.export_id,e.manifest_hash,e.manifest::text AS canonical_json,e.revision,floor(extract(epoch from e.expires_at))::bigint AS expires_at FROM community_clips.exports e WHERE e.guild_id=$1 AND e.export_id=$2 AND ($3::bigint IS NULL OR e.revision=$3) AND NOT e.blocked AND e.expires_at>clock_timestamp() AND e.manifest_hash=encode(sha256(convert_to(e.manifest::text,'UTF8')),'hex') AND e.manifest=community_clips.project_manifest(e.guild_id,e.project_id,e.revision) AND ($4::text IS NULL OR EXISTS(SELECT 1 FROM jsonb_array_elements(e.manifest->'items') i WHERE i->>'asset_ref'=$4))")
        .bind(&p.guild_id).bind(id).bind(revision).bind(asset.map(|u|u.to_string())).fetch_optional(&mut **tx).await.map_err(db)?.ok_or(Error::Forbidden)
    }
    async fn preview_row(
        &self,
        tx: &mut Transaction<'_, Postgres>,
        p: &Principal,
        id: Uuid,
        r: Option<i64>,
        asset: Option<Uuid>,
    ) -> Result<sqlx::postgres::PgRow> {
        sqlx::query("SELECT c.revision,s.blob_ref FROM community_clips.guild_clips c JOIN community_clips.sources s USING(guild_id,provider,source_id) JOIN community_clips.effective_grants g USING(guild_id,grant_id) WHERE c.guild_id=$1 AND c.clip_id=$2 AND ($3::bigint IS NULL OR c.revision=$3) AND ($4::text IS NULL OR s.blob_ref=$4) AND c.rights='active' AND c.asset='ready' AND g.status='active' AND community_clips.grant_attestation_ok(c.guild_id,c.grant_id) AND s.game_id='2132205352' AND least(s.width,s.height)>=720 AND greatest(s.width,s.height)>=1280 AND s.checksum ~ '^[0-9a-f]{64}$' AND NOT EXISTS(SELECT 1 FROM community_clips.media_retired t WHERE t.guild_id=c.guild_id AND t.asset_ref=s.blob_ref)")
         .bind(&p.guild_id).bind(id).bind(r).bind(asset.map(|u|u.to_string())).fetch_optional(&mut **tx).await.map_err(db)?.ok_or(Error::Forbidden)
    }
    #[allow(clippy::too_many_arguments)]
    async fn publisher_row(
        &self,
        tx: &mut Transaction<'_, Postgres>,
        p: &Principal,
        id: Uuid,
        generation: i64,
        token: &str,
        kind: Option<Kind>,
        asset: Option<Uuid>,
    ) -> Result<PublisherBinding> {
        permit(p.actor_id == "service:publisher")?;
        let k = match kind {
            Some(Kind::FinalVideo) => Some("final_video"),
            Some(Kind::Thumbnail) => Some("thumbnail"),
            Some(Kind::Original) => return Err(Error::Forbidden),
            None => None,
        };
        let allowed: bool =
            sqlx::query_scalar("SELECT community_clips.publication_use_gate($1,$2)")
                .bind(&p.guild_id)
                .bind(id)
                .fetch_one(&mut **tx)
                .await
                .map_err(db)?;
        permit(allowed)?;
        let row=sqlx::query("SELECT u.asset_ref,u.bytes,u.sha256,floor(extract(epoch from i.lease_until))::bigint AS expires FROM community_clips.publications p JOIN community_clips.publication_intents i USING(guild_id,publication_id) JOIN community_clips.verified_uploads u ON u.guild_id=i.guild_id AND ((u.upload_id=i.upload_id AND u.kind='final_video') OR (u.upload_id=i.thumbnail_upload_id AND u.kind='thumbnail')) WHERE p.guild_id=$1 AND p.publication_id=$2 AND p.lease_generation=$3 AND i.lease_token_hash=$4 AND i.lease_until>clock_timestamp() AND ((i.phase='upload' AND p.state='uploading') OR (i.phase='poll' AND p.state='processing' AND u.kind='thumbnail')) AND u.project_id=p.project_id AND community_clips.frozen_upload_matches(p.guild_id,p.project_id,u.upload_id,i.content_identity,(i.manifest->>'revision')::bigint) AND ($5::text IS NULL OR u.kind=$5) AND ($6::text IS NULL OR u.asset_ref=$6) AND NOT EXISTS(SELECT 1 FROM community_clips.media_retired r WHERE r.guild_id=u.guild_id AND r.asset_ref=u.asset_ref)")
            .bind(&p.guild_id).bind(id).bind(generation).bind(token_hash(token)?).bind(k).bind(asset.map(|u|u.to_string())).fetch_optional(&mut **tx).await.map_err(db)?.ok_or(Error::Forbidden)?;
        Ok(PublisherBinding {
            asset: Uuid::parse_str(&row.try_get::<String, _>("asset_ref").map_err(db)?)
                .map_err(|_| Error::Storage)?,
            size: u64::try_from(row.try_get::<i64, _>("bytes").map_err(db)?)
                .map_err(|_| Error::Storage)?,
            checksum: row.try_get("sha256").map_err(db)?,
            expires: u64::try_from(row.try_get::<i64, _>("expires").map_err(db)?)
                .map_err(|_| Error::Storage)?,
        })
    }
    pub fn bind_publisher(
        &self,
        guild: &str,
        id: Uuid,
        generation: i64,
        token: &str,
        kind: Kind,
    ) -> Result<PublisherBinding> {
        let p = self.service("publisher");
        permit(guild == p.guild_id)?;
        self.runtime.block_on(async {
            let mut tx = self.lock(&p, true).await?;
            let v = self
                .publisher_row(&mut tx, &p, id, generation, token, Some(kind), None)
                .await?;
            tx.commit().await.map_err(db)?;
            Ok(v)
        })
    }
    pub fn open_publisher(
        self: &Arc<Self>,
        store: &Store,
        guild: &str,
        id: Uuid,
        generation: i64,
        token: &str,
        kind: Kind,
    ) -> Result<GuardedReader> {
        let b = self.bind_publisher(guild, id, generation, token, kind)?;
        let r = store.open(
            self.clone(),
            Access {
                principal: self.service("publisher"),
                action: Action::PublishRead,
                resource: id,
                revision: Some(u64::try_from(generation).map_err(|_| Error::Forbidden)?),
                asset: b.asset,
                lease: Some(token.into()),
            },
            b.expires.min(now() + 300),
        )?;
        permit(
            r.metadata.asset_ref == b.asset
                && r.metadata.size_bytes == b.size
                && r.metadata.checksum == b.checksum,
        )?;
        Ok(r)
    }
    async fn import_allowed(
        &self,
        tx: &mut Transaction<'_, Postgres>,
        c: &Check<'_>,
    ) -> Result<()> {
        let p = c.principal;
        if p.actor_id == "service:media" {
            let r = rev(c.revision)?;
            let hash = token_hash(c.lease.ok_or(Error::Forbidden)?)?;
            let ok:bool=sqlx::query_scalar("SELECT EXISTS(SELECT 1 FROM community_clips.media_import_leases l JOIN community_clips.guild_clips c USING(guild_id,clip_id) JOIN community_clips.sources s USING(guild_id,provider,source_id) JOIN community_clips.effective_grants g USING(guild_id,grant_id) WHERE l.guild_id=$1 AND l.clip_id=$2 AND l.revision=$3 AND l.token_hash=$4 AND l.expires_at>clock_timestamp() AND (c.revision=l.revision OR (c.asset='ready' AND c.revision=l.revision+1)) AND c.rights='active' AND c.asset IN ('metadata','fetching','ready') AND g.status='active' AND community_clips.grant_attestation_ok(c.guild_id,c.grant_id) AND s.game_id='2132205352' AND ($5::text IS NULL OR (s.provider='upload' AND s.source_id=$5) OR EXISTS(SELECT 1 FROM community_clips.web_media_receipts w WHERE w.guild_id=c.guild_id AND w.consumed_clip=c.clip_id AND w.consumed_grant=c.grant_id AND w.provider=c.provider AND w.source_id=c.source_id AND w.asset_ref::text=$5 AND w.consumed_at IS NOT NULL AND NOT EXISTS(SELECT 1 FROM community_clips.media_retired z WHERE z.guild_id=w.guild_id AND z.asset_ref=w.asset_ref::text))) AND NOT EXISTS(SELECT 1 FROM community_clips.media_retired t WHERE t.guild_id=c.guild_id AND t.asset_ref IN(s.blob_ref,s.source_id)))")
            .bind(&p.guild_id).bind(c.resource).bind(r).bind(hash).bind(c.asset.map(|u|u.to_string())).fetch_one(&mut **tx).await.map_err(db)?;
            return permit(ok);
        }
        let ok:bool=sqlx::query_scalar("SELECT EXISTS(SELECT 1 FROM community_clips.media_submission_receipts r JOIN community_clips.discord_config cfg USING(guild_id) WHERE r.guild_id=$1 AND r.operation_id=$2 AND r.actor_hash=community_clips.subject_hash($3) AND r.channel_id=cfg.submit_channel_id AND cfg.readonly_verified AND (r.expires_at>clock_timestamp() OR r.asset_ref IS NOT NULL) AND ($4::uuid IS NULL OR r.asset_ref=$4) AND NOT EXISTS(SELECT 1 FROM community_clips.media_retired t WHERE t.guild_id=r.guild_id AND t.asset_ref=r.asset_ref::text))")
         .bind(&p.guild_id).bind(c.resource).bind(&p.actor_id).bind(c.asset).fetch_one(&mut **tx).await.map_err(db)?;
        permit(ok)
    }
    pub fn claim_import(&self, clip: Uuid, revision: u64) -> Result<Uuid> {
        let p = self.service("media");
        self.runtime.block_on(async{
            let mut tx=self.lock(&p,true).await?;
            let r=i64::try_from(revision).map_err(|_|Error::Invalid)?;
            let token=Uuid::new_v4();
            let row=sqlx::query("INSERT INTO community_clips.media_import_leases(guild_id,clip_id,revision,token_hash,expires_at) SELECT c.guild_id,c.clip_id,c.revision,$4,clock_timestamp()+interval '5 minutes' FROM community_clips.guild_clips c JOIN community_clips.sources s USING(guild_id,provider,source_id) JOIN community_clips.effective_grants g USING(guild_id,grant_id) WHERE c.guild_id=$1 AND c.clip_id=$2 AND c.revision=$3 AND c.rights='active' AND c.asset IN ('metadata','fetching') AND g.status='active' AND community_clips.grant_attestation_ok(c.guild_id,c.grant_id) AND s.game_id='2132205352' AND NOT EXISTS(SELECT 1 FROM community_clips.media_retired t WHERE t.guild_id=c.guild_id AND t.asset_ref IN(s.blob_ref,s.source_id)) ON CONFLICT(guild_id,clip_id) DO UPDATE SET revision=EXCLUDED.revision,token_hash=EXCLUDED.token_hash,expires_at=EXCLUDED.expires_at,generation=community_clips.media_import_leases.generation+1 WHERE community_clips.media_import_leases.expires_at<=clock_timestamp()")
            .bind(&p.guild_id).bind(clip).bind(r).bind(token_hash(&token.to_string())?).execute(&mut *tx).await.map_err(db)?;
            permit(row.rows_affected()==1)?;tx.commit().await.map_err(db)?;Ok(token)
        })
    }
    pub fn leased_source(
        &self,
        clip: Uuid,
        revision: u64,
        lease: &str,
    ) -> Result<crate::worker::Source> {
        let p = self.service("media");
        self.runtime.block_on(async {
            let mut tx=self.lock(&p,true).await?;
            self.import_allowed(&mut tx,&Check{principal:&p,action:Action::Import,resource:clip,revision:Some(revision),asset:None,lease:Some(lease)}).await?;
            let row=sqlx::query("SELECT c.clip_id,c.guild_id,c.provider,c.source_id,s.broadcaster_id,s.game_id,s.source_uri,c.grant_id,g.revision AS grant_revision,(SELECT w.asset_ref FROM community_clips.web_media_receipts w WHERE w.guild_id=c.guild_id AND w.consumed_clip=c.clip_id AND w.consumed_grant=c.grant_id AND w.provider=c.provider AND w.source_id=c.source_id AND w.consumed_at IS NOT NULL) AS accepted_asset FROM community_clips.guild_clips c JOIN community_clips.sources s USING(guild_id,provider,source_id) JOIN community_clips.effective_grants g USING(guild_id,grant_id) WHERE c.guild_id=$1 AND c.clip_id=$2")
                .bind(&p.guild_id).bind(clip).fetch_one(&mut *tx).await.map_err(db)?;
            let source=crate::worker::Source {clip_id:clip,revision,guild_id:p.guild_id.clone(),provider:row.try_get("provider").map_err(db)?,source_id:row.try_get("source_id").map_err(db)?,broadcaster_id:row.try_get("broadcaster_id").map_err(db)?,game_id:row.try_get("game_id").map_err(db)?,source_uri:row.try_get("source_uri").map_err(db)?,grant_id:row.try_get("grant_id").map_err(db)?,grant_revision:u64::try_from(row.try_get::<i64,_>("grant_revision").map_err(db)?).map_err(|_|Error::Invalid)?,accepted_asset:row.try_get("accepted_asset").map_err(db)?};
            tx.commit().await.map_err(db)?; Ok(source)
        })
    }

    pub fn begin_discord(
        &self,
        p: &Principal,
        key: &str,
        channel: &str,
        attachment: &str,
        bytes: u64,
    ) -> Result<Uuid> {
        let op = crate::worker::MediaWorker::discord_operation(key)?;
        let id = p
            .actor_id
            .strip_prefix("discord:")
            .filter(|s| crate::snowflake(s))
            .ok_or(Error::Forbidden)?;
        if !crate::snowflake(channel) || !crate::snowflake(attachment) || bytes == 0 {
            return Err(Error::Invalid);
        }
        self.runtime.block_on(async{
            self.scope(p)?;
            self.members.fresh(&p.guild_id,id).await?;
            let mut tx=self.lock(p,true).await?;
            let n=i64::try_from(bytes).map_err(|_|Error::Limit)?;
            let row=sqlx::query("INSERT INTO community_clips.media_submission_receipts(guild_id,operation_id,operation_key,actor_hash,channel_id,attachment_id,expected_bytes,expires_at) SELECT $1,$2,$3,community_clips.subject_hash($4),$5,$6,$7,clock_timestamp()+interval '10 minutes' FROM community_clips.discord_config WHERE guild_id=$1 AND submit_channel_id=$5 AND readonly_verified AND max_upload_bytes >= $7 ON CONFLICT(guild_id,operation_id) DO UPDATE SET expires_at=EXCLUDED.expires_at WHERE media_submission_receipts.actor_hash=EXCLUDED.actor_hash AND media_submission_receipts.channel_id=EXCLUDED.channel_id AND media_submission_receipts.attachment_id=EXCLUDED.attachment_id AND media_submission_receipts.expected_bytes=EXCLUDED.expected_bytes AND media_submission_receipts.operation_key=EXCLUDED.operation_key")
             .bind(&p.guild_id).bind(op).bind(key).bind(&p.actor_id).bind(channel).bind(attachment).bind(n).execute(&mut *tx).await.map_err(db)?;
            permit(row.rows_affected()==1)?;tx.commit().await.map_err(db)?;Ok(op)
        })
    }
    pub fn record_discord(&self, p: &Principal, op: Uuid, a: &crate::store::Asset) -> Result<()> {
        self.runtime.block_on(async{
            self.member(p).await?;
            let mut tx=self.lock(p,true).await?;
            self.import_allowed(&mut tx,&Check{principal:p,action:Action::Import,resource:op,revision:None,asset:None,lease:None}).await?;
            let n=i64::try_from(a.size_bytes).map_err(|_|Error::Limit)?;
            let duration=a.native.duration_ms.and_then(|d|i64::try_from(d).ok()).ok_or(Error::Invalid)?;
            let row=sqlx::query("UPDATE community_clips.media_submission_receipts SET asset_ref=$3,checksum=$4,duration_ms=$5 WHERE guild_id=$1 AND operation_id=$2 AND expected_bytes=$6 AND (asset_ref IS NULL OR (asset_ref=$3 AND checksum=$4 AND duration_ms=$5))")
              .bind(&p.guild_id).bind(op).bind(a.asset_ref).bind(&a.checksum).bind(duration).bind(n).execute(&mut *tx).await.map_err(db)?;
            permit(row.rows_affected()==1)?;tx.commit().await.map_err(db)?;Ok(())
        })
    }
    pub fn approve_deadlock(&self, reviewer: &Principal, id: Uuid) -> Result<()> {
        self.runtime.block_on(async{
            let m=self.member(reviewer).await?;
            let mut tx=self.lock(reviewer,true).await?;
            self.role(&mut tx,reviewer,&m,"approve").await?;
            let n=sqlx::query("UPDATE community_clips.media_submission_receipts SET review_at=coalesce(review_at,clock_timestamp()),reviewer_hash=coalesce(reviewer_hash,community_clips.subject_hash($3)) WHERE guild_id=$1 AND asset_ref=$2 AND NOT consumed AND checksum IS NOT NULL AND NOT EXISTS(SELECT 1 FROM community_clips.erased_subjects s WHERE s.subject_hash=media_submission_receipts.actor_hash) AND NOT EXISTS(SELECT 1 FROM community_clips.media_retired t WHERE t.guild_id=$1 AND t.asset_ref=$2::text)")
            .bind(&reviewer.guild_id).bind(id).bind(&reviewer.actor_id).execute(&mut *tx).await.map_err(db)?;
            permit(n.rows_affected()==1)?;tx.commit().await.map_err(db)?;Ok(())
        })
    }
    async fn retention_decision(
        &self,
        tx: &mut Transaction<'_, Postgres>,
        guild: &str,
        item: &crate::store::LocalRef,
    ) -> Result<Option<RetentionDecision>> {
        sqlx::query("SELECT community_clips.delta_media_lock_retention_policy()")
            .execute(&mut **tx)
            .await
            .map_err(db)?;
        let asset = item.asset.to_string();
        let importing:bool=sqlx::query_scalar("SELECT EXISTS(SELECT 1 FROM community_clips.media_import_leases WHERE guild_id=$1 AND (clip_id=$2 OR clip_id IN (SELECT consumed_clip FROM community_clips.web_media_receipts WHERE guild_id=$1 AND asset_ref=$3 AND consumed_at IS NOT NULL)) AND expires_at>clock_timestamp())").bind(guild).bind(item.resource).bind(item.asset).fetch_one(&mut **tx).await.map_err(db)?;
        let pinned:bool=sqlx::query_scalar("SELECT EXISTS(SELECT 1 FROM community_clips.project_items i JOIN community_clips.projects p USING(guild_id,project_id) JOIN community_clips.guild_clips c USING(guild_id,clip_id) JOIN community_clips.sources s USING(guild_id,provider,source_id) JOIN community_clips.effective_grants g USING(guild_id,grant_id) WHERE i.guild_id=$1 AND i.included AND p.state IN ('preparing','editing','review','ready','publishing') AND c.rights='active' AND g.status='active' AND (s.blob_ref=$2 OR (s.provider='upload' AND s.source_id=$2) OR EXISTS(SELECT 1 FROM community_clips.web_media_receipts w WHERE w.guild_id=c.guild_id AND w.consumed_clip=c.clip_id AND w.asset_ref::text=$2 AND w.consumed_at IS NOT NULL))) OR EXISTS(SELECT 1 FROM community_clips.verified_uploads u JOIN community_clips.projects p USING(guild_id,project_id) WHERE u.guild_id=$1 AND u.asset_ref=$2 AND community_clips.upload_current(p.guild_id,p.project_id,p.revision,u.upload_id) AND p.state NOT IN ('published','blocked')) OR EXISTS(SELECT 1 FROM community_clips.publication_intents i JOIN community_clips.publications p USING(guild_id,publication_id) WHERE i.guild_id=$1 AND p.state IN ('queued','uploading','processing','private','ready_to_publish','uncertain') AND (EXISTS(SELECT 1 FROM jsonb_array_elements(i.manifest->'items') m WHERE m->>'asset_ref'=$2) OR EXISTS(SELECT 1 FROM community_clips.verified_uploads u WHERE u.guild_id=i.guild_id AND (u.upload_id=i.upload_id OR u.upload_id=i.thumbnail_upload_id) AND u.asset_ref=$2)))").bind(guild).bind(&asset).fetch_one(&mut **tx).await.map_err(db)?;
        let pending_receipt:bool=sqlx::query_scalar("SELECT EXISTS(SELECT 1 FROM community_clips.media_submission_receipts WHERE guild_id=$1 AND asset_ref=$2 AND NOT consumed AND expires_at>clock_timestamp()) OR EXISTS(SELECT 1 FROM community_clips.web_media_receipts w WHERE w.guild_id=$1 AND w.asset_ref=$2 AND w.consumed_at IS NULL AND w.expires_epoch>floor(extract(epoch from clock_timestamp()))::bigint)").bind(guild).bind(item.asset).fetch_one(&mut **tx).await.map_err(db)?;

        let ready:bool=sqlx::query_scalar("SELECT community_clips.privacy_restore_ready() AND NOT EXISTS(SELECT 1 FROM community_clips.privacy_deliveries WHERE guild_id=$1 AND acked_at IS NULL) AND NOT EXISTS(SELECT 1 FROM community_clips.retention_holds h WHERE h.guild_id=$1 AND h.expires_at>clock_timestamp() AND (h.object_ref IN ($2,$3::uuid::text) OR EXISTS(SELECT 1 FROM community_clips.verified_uploads u WHERE u.guild_id=h.guild_id AND u.asset_ref=$2 AND h.object_ref IN (u.upload_id::text,u.project_id::text))))")
            .bind(guild).bind(&asset).bind(item.resource).fetch_one(&mut **tx).await.map_err(db)?;
        if !ready || pinned || pending_receipt || importing {
            return Ok(None);
        }
        let Some(policy) = &self.retention_policy else {
            return Ok(None);
        };
        let decision = match policy.decision(tx, item, guild).await {
            Ok(d) => d,
            Err(Error::Forbidden | Error::NotFound) => return Ok(None),
            Err(e) => return Err(e),
        };
        let revision = i64::try_from(decision.revision).map_err(|_| Error::Invalid)?;
        let (epoch, active): (i64, bool) = sqlx::query_as("SELECT floor(extract(epoch from clock_timestamp()))::bigint,EXISTS(SELECT 1 FROM community_clips.retention_policies WHERE revision=$1 AND active AND approved_at<=clock_timestamp())")
            .bind(revision).fetch_one(&mut **tx).await.map_err(db)?;
        if !active {
            return Ok(None);
        }
        Ok(decision
            .permits(
                guild,
                item.asset,
                u64::try_from(epoch).map_err(|_| Error::Storage)?,
            )
            .then_some(decision))
    }
    async fn refresh_retirement(
        &self,
        tx: &mut Transaction<'_, Postgres>,
        guild: &str,
        asset: Uuid,
    ) -> Result<()> {
        let row:Option<(Option<Uuid>,Option<String>,Option<i64>)>=sqlx::query_as("SELECT decision_resource,decision_kind,decision_created_epoch FROM community_clips.media_retired WHERE guild_id=$1 AND asset_ref=$2 FOR UPDATE")
            .bind(guild).bind(asset.to_string()).fetch_optional(&mut **tx).await.map_err(db)?;
        let Some((Some(resource), Some(kind), Some(created))) = row else {
            return Err(Error::Forbidden);
        };
        let item = crate::store::LocalRef {
            asset,
            resource,
            kind: match kind.as_str() {
                "original" => Kind::Original,
                "final_video" => Kind::FinalVideo,
                "thumbnail" => Kind::Thumbnail,
                _ => return Err(Error::Forbidden),
            },
            created: u64::try_from(created).map_err(|_| Error::Storage)?,
            actor: None,
        };
        let decision = self
            .retention_decision(tx, guild, &item)
            .await?
            .ok_or(Error::Forbidden)?;
        sqlx::query("UPDATE community_clips.media_retired SET decision_revision=$3,decision_due_epoch=$4 WHERE guild_id=$1 AND asset_ref=$2")
            .bind(guild).bind(asset.to_string()).bind(i64::try_from(decision.revision).map_err(|_|Error::Invalid)?).bind(i64::try_from(decision.due_epoch).map_err(|_|Error::Invalid)?).execute(&mut **tx).await.map_err(db)?;
        let ok: bool =
            sqlx::query_scalar("SELECT community_clips.delta_media_retirement_current($1,$2)")
                .bind(guild)
                .bind(asset.to_string())
                .fetch_one(&mut **tx)
                .await
                .map_err(db)?;
        permit(ok)
    }
    pub fn retire_candidate(&self, item: &crate::store::LocalRef, orphan_ttl: u64) -> Result<bool> {
        if orphan_ttl == 0 {
            return Err(Error::Invalid);
        }
        let p = self.service("retention");
        self.runtime.block_on(async {
            let mut tx=self.lock(&p,false).await?;
            let asset=item.asset.to_string();
            let already:bool=sqlx::query_scalar("SELECT EXISTS(SELECT 1 FROM community_clips.media_retired WHERE guild_id=$1 AND asset_ref=$2)").bind(&p.guild_id).bind(&asset).fetch_one(&mut *tx).await.map_err(db)?;
            if already {
                match self.refresh_retirement(&mut tx,&p.guild_id,item.asset).await {
                    Ok(())=>{tx.commit().await.map_err(db)?;return Ok(true);}
                    Err(Error::Forbidden|Error::NotFound)=>return Ok(false),
                    Err(e)=>return Err(e),
                }
            }
            let Some(decision)=self.retention_decision(&mut tx,&p.guild_id,item).await? else {return Ok(false);};
            let kind=match item.kind{Kind::Original=>"original",Kind::FinalVideo=>"final_video",Kind::Thumbnail=>"thumbnail"};
            sqlx::query("INSERT INTO community_clips.media_retired(guild_id,asset_ref,decision_revision,decision_due_epoch,decision_resource,decision_kind,decision_created_epoch) VALUES($1,$2,$3,$4,$5,$6,$7) ON CONFLICT DO NOTHING")
                .bind(&p.guild_id).bind(&asset).bind(i64::try_from(decision.revision).map_err(|_|Error::Invalid)?).bind(i64::try_from(decision.due_epoch).map_err(|_|Error::Invalid)?).bind(item.resource).bind(kind).bind(i64::try_from(item.created).map_err(|_|Error::Invalid)?).execute(&mut *tx).await.map_err(db)?;
            sqlx::query("UPDATE community_clips.guild_clips c SET asset='deleted',revision=revision+1 FROM community_clips.sources s WHERE c.guild_id=$1 AND (c.guild_id,c.provider,c.source_id)=(s.guild_id,s.provider,s.source_id) AND (s.blob_ref=$2 OR (s.provider='upload' AND s.source_id=$2) OR EXISTS(SELECT 1 FROM community_clips.web_media_receipts w WHERE w.guild_id=c.guild_id AND w.consumed_clip=c.clip_id AND w.asset_ref::text=$2 AND w.consumed_at IS NOT NULL)) AND c.asset<>'deleted'").bind(&p.guild_id).bind(&asset).execute(&mut *tx).await.map_err(db)?;

            tx.commit().await.map_err(db)?;
            Ok(true)
        })
    }
    async fn require_restore_ready(tx: &mut Transaction<'_, Postgres>) -> Result<()> {
        sqlx::query("SELECT community_clips.delta_media_lock_retention_policy()")
            .execute(&mut **tx)
            .await
            .map_err(db)?;
        let ready: bool = sqlx::query_scalar("SELECT community_clips.privacy_restore_ready()")
            .fetch_one(&mut **tx)
            .await
            .map_err(db)?;
        permit(ready)
    }
    pub fn reconcile_local(
        &self,
        store: &Store,
        at: u64,
        upload_ttl: u64,
    ) -> Result<crate::store::Recovery> {
        let p = self.service("retention");
        store.reconcile_fenced(at, upload_ttl, |candidates, effect| {
            self.runtime.block_on(async {
                let mut tx = self.lock(&p, false).await?;
                Self::require_restore_ready(&mut tx).await?;
                permit(candidates.guilds.iter().all(|g| g == &p.guild_id))?;
                let safe: bool = sqlx::query_scalar("SELECT
                    NOT EXISTS(SELECT 1 FROM community_clips.retention_holds WHERE guild_id=$3 AND expires_at>clock_timestamp())
                    AND NOT EXISTS(SELECT 1 FROM community_clips.privacy_deliveries WHERE guild_id=$3 AND acked_at IS NULL)
                    AND NOT EXISTS(SELECT 1 FROM community_clips.sources WHERE checksum=ANY($1) OR blob_ref=ANY($2) OR (provider='upload' AND source_id=ANY($2)))
                    AND NOT EXISTS(SELECT 1 FROM community_clips.verified_uploads WHERE sha256=ANY($1) OR upload_id::text=ANY($2) OR asset_ref=ANY($2))
                    AND NOT EXISTS(SELECT 1 FROM community_clips.web_media_receipts WHERE (consumed_at IS NOT NULL OR expires_epoch>floor(extract(epoch FROM clock_timestamp()))::bigint) AND (digest=ANY($1) OR asset_ref::text=ANY($2) OR operation_id::text=ANY($2)))
                    AND NOT EXISTS(SELECT 1 FROM community_clips.media_submission_receipts WHERE (consumed OR expires_at>clock_timestamp()) AND (checksum=ANY($1) OR asset_ref::text=ANY($2) OR operation_id::text=ANY($2)))
                    AND NOT EXISTS(SELECT 1 FROM community_clips.submission_intents WHERE (consumed_at IS NOT NULL OR (cancelled_at IS NULL AND expires_epoch>floor(extract(epoch FROM clock_timestamp()))::bigint)) AND (upload_id::text=ANY($2) OR operation_id::text=ANY($2) OR input->'source'->>'sha256'=ANY($1)))")
                    .bind(&candidates.digests).bind(&candidates.ids).bind(&p.guild_id)
                    .fetch_one(&mut *tx).await.map_err(db)?;
                permit(safe)?;
                let recovered = effect()?;
                tx.commit().await.map_err(db)?;
                Ok(recovered)
            })
        })
    }
    pub fn retention_tick(&self, store: &Store, orphan_ttl: u64) -> Result<usize> {
        let p = self.service("retention");
        let mut n = store.purge_erased_uploads(&p.guild_id, |candidates, effect| {
            self.runtime.block_on(async {
                let mut tx = self.lock(&p, false).await?;
                Self::require_restore_ready(&mut tx).await?;
                let mut ids = Vec::new();
                for (id, actor, resource, operation) in candidates {
                    let erased: bool = sqlx::query_scalar("SELECT EXISTS(SELECT 1 FROM community_clips.erased_subjects WHERE subject_hash=community_clips.subject_hash($1))
                        AND NOT EXISTS(SELECT 1 FROM community_clips.privacy_deliveries WHERE guild_id=$2 AND acked_at IS NULL)
                        AND NOT EXISTS(SELECT 1 FROM community_clips.retention_holds WHERE guild_id=$2 AND expires_at>clock_timestamp() AND object_ref IN ($3,$4,$5))
                        AND NOT EXISTS(SELECT 1 FROM community_clips.submission_intents WHERE guild_id=$2 AND consumed_at IS NULL AND cancelled_at IS NULL AND expires_epoch>floor(extract(epoch FROM clock_timestamp()))::bigint AND (upload_id::text=$3 OR operation_id::text=$5))")
                        .bind(actor).bind(&p.guild_id).bind(id.to_string()).bind(resource.to_string()).bind(operation.to_string()).fetch_one(&mut *tx).await.map_err(db)?;
                    if erased { ids.push(*id); }
                }
                let removed = effect(&ids)?;
                tx.commit().await.map_err(db)?;
                Ok(removed)
            })
        })?;
        self.runtime.block_on(async{
            let mut tx=self.lock(&p,false).await?;
            Self::require_restore_ready(&mut tx).await?;
            sqlx::query("UPDATE community_clips.media_submission_receipts r SET attachment_id='[erased]',operation_key='erased:'||r.operation_id::text WHERE r.guild_id=$1 AND EXISTS(SELECT 1 FROM community_clips.erased_subjects s WHERE s.subject_hash=r.actor_hash)")
              .bind(&p.guild_id).execute(&mut *tx).await.map_err(db)?;
            tx.commit().await.map_err(db)?;Ok::<(),Error>(())
        })?;
        n += store.retry_deletions(&p, self)?;
        for item in store.inventory(&p.guild_id)? {
            if self.retire_candidate(&item, orphan_ttl)? {
                match store.retire_now(&p, item.asset, self) {
                    Ok(_) => match store.collect(&p, item.asset, now(), self) {
                        Ok(true) => n += 1,
                        Ok(false) | Err(Error::Forbidden) => {}
                        Err(e) => return Err(e),
                    },
                    Err(Error::NotFound | Error::Forbidden) => {}
                    Err(e) => return Err(e),
                }
            }
        }
        for receipt in store.deletion_receipts(&p.guild_id)? {
            let epoch = i64::try_from(receipt.completed_at).map_err(|_| Error::Invalid)?;
            self.runtime.block_on(async {
                let mut tx = self.lock(&p, false).await?;
                Self::require_restore_ready(&mut tx).await?;
                sqlx::query("INSERT INTO community_clips.media_deletion_receipts(guild_id,asset_ref,completed_epoch,physical_removed) SELECT $1,$2,$3,$4 FROM community_clips.media_retired WHERE guild_id=$1 AND asset_ref=$2 AND receipt_pruned_at IS NULL ON CONFLICT DO NOTHING")
                    .bind(&p.guild_id).bind(receipt.asset.to_string()).bind(epoch).bind(receipt.physical_removed)
                    .execute(&mut *tx).await.map_err(db)?;
                let same: bool = sqlx::query_scalar("SELECT EXISTS(SELECT 1 FROM community_clips.media_deletion_receipts WHERE guild_id=$1 AND asset_ref=$2 AND completed_epoch=$3 AND physical_removed=$4)")
                    .bind(&p.guild_id).bind(receipt.asset.to_string()).bind(epoch).bind(receipt.physical_removed)
                    .fetch_one(&mut *tx).await.map_err(db)?;
                let pruned:bool=sqlx::query_scalar("SELECT EXISTS(SELECT 1 FROM community_clips.media_retired WHERE guild_id=$1 AND asset_ref=$2 AND receipt_pruned_at IS NOT NULL AND receipt_pruned_at>=to_timestamp($3::double precision))").bind(&p.guild_id).bind(receipt.asset.to_string()).bind(epoch as f64).fetch_one(&mut *tx).await.map_err(db)?;
                permit(same || pruned)?;
                sqlx::query("UPDATE community_clips.sources SET blob_ref=NULL,checksum=NULL WHERE guild_id=$1 AND blob_ref=$2")
                    .bind(&p.guild_id).bind(receipt.asset.to_string()).execute(&mut *tx).await.map_err(db)?;
                tx.commit().await.map_err(db)?;
                Ok::<(), Error>(())
            })?;
            store.acknowledge_deletion_fenced(&receipt, |effect| {
                self.runtime.block_on(async {
                    let mut tx = self.lock(&p, false).await?;
                    Self::require_restore_ready(&mut tx).await?;
                    let durable: bool = sqlx::query_scalar("SELECT EXISTS(SELECT 1 FROM community_clips.media_deletion_receipts WHERE guild_id=$1 AND asset_ref=$2 AND completed_epoch=$3 AND physical_removed=$4) OR EXISTS(SELECT 1 FROM community_clips.media_retired WHERE guild_id=$1 AND asset_ref=$2 AND receipt_pruned_at IS NOT NULL AND receipt_pruned_at>=to_timestamp($3::double precision))")
                        .bind(&p.guild_id).bind(receipt.asset.to_string()).bind(epoch).bind(receipt.physical_removed)
                        .fetch_one(&mut *tx).await.map_err(db)?;
                    permit(durable)?;
                    effect()?;
                    tx.commit().await.map_err(db)?;
                    Ok(())
                })
            })?;
        }
        self.runtime.block_on(async {
            sqlx::query_scalar::<_, i64>(
                "SELECT community_clips.prune_media_deletion_receipts($1,100)",
            )
            .bind(&p.guild_id)
            .fetch_one(&self.pool)
            .await
            .map_err(db)
        })?;
        Ok(n)
    }
    pub fn retention_event(
        &self,
        store: &Store,
        event: Uuid,
        generation: i64,
        orphan_ttl: u64,
    ) -> Result<usize> {
        let p = self.service("retention");
        self.runtime.block_on(async{
            let mut tx=self.lock(&p,true).await?;
            let ok:bool=sqlx::query_scalar("SELECT EXISTS(SELECT 1 FROM community_clips.outbox WHERE guild_id=$1 AND event_id=$2 AND lease_generation=$3 AND lease_until>clock_timestamp() AND delivered_at IS NULL AND NOT dead_letter AND event_type IN ('publication.public','retention.due'))").bind(&p.guild_id).bind(event).bind(generation).fetch_one(&mut *tx).await.map_err(db)?;
            permit(ok)?;tx.commit().await.map_err(db)?;Ok::<(),Error>(())
        })?;
        self.retention_tick(store, orphan_ttl)
    }
    pub fn reviewed_receipt(&self, p: &Principal, key: &str, id: Uuid) -> Result<Uuid> {
        let op = crate::worker::MediaWorker::discord_operation(key)?;
        self.runtime.block_on(async{
            self.member(p).await?;
            let mut tx=self.lock(p,true).await?;
            self.import_allowed(&mut tx,&Check{principal:p,action:Action::Import,resource:op,revision:None,asset:Some(id),lease:None}).await?;
            let ok:bool=sqlx::query_scalar("SELECT EXISTS(SELECT 1 FROM community_clips.media_submission_receipts WHERE guild_id=$1 AND operation_id=$2 AND operation_key=$3 AND asset_ref=$4 AND review_at IS NOT NULL)").bind(&p.guild_id).bind(op).bind(key).bind(id).fetch_one(&mut *tx).await.map_err(db)?;
            permit(ok)?;tx.commit().await.map_err(db)?;Ok(op)
        })
    }
}
impl Gate for PgAuthority {
    fn retention_effect(
        &self,
        c: &Check<'_>,
        effect: &mut dyn FnMut() -> Result<()>,
    ) -> Result<()> {
        let p = c.principal;
        permit(
            c.action == Action::Retention
                && p.actor_id == "service:retention"
                && c.asset == Some(c.resource)
                && !c.resource.is_nil(),
        )?;
        self.runtime.block_on(async {
            let mut tx = self.lock(p, false).await?;
            self.refresh_retirement(&mut tx, &p.guild_id, c.resource)
                .await?;
            effect()?;
            tx.commit().await.map_err(db)?;
            Ok(())
        })
    }
    fn allowed(&self, c: &Check<'_>) -> Result<()> {
        self.decide(c, true)
    }
    fn recheck(&self, c: &Check<'_>) -> Result<()> {
        self.decide(c, false)
    }
}
impl PgAuthority {
    fn decide(&self, c: &Check<'_>, lookup: bool) -> Result<()> {
        self.runtime.block_on(async {
            let p = c.principal;
            let member = if matches!(c.action, Action::Upload | Action::Preview | Action::Export)
                || (c.action == Action::Import && p.actor_id != "service:media")
            {
                Some(if lookup {
                    self.member(p).await?
                } else {
                    self.recent_member(p)?
                })
            } else {
                None
            };
            let enabled = c.action != Action::Retention;
            let mut tx = if lookup {
                self.lock_mode(p, enabled, c.action == Action::Preview)
                    .await?
            } else {
                self.snapshot(p, enabled).await?
            };
            match c.action {
                Action::Upload => {
                    self.role(
                        &mut tx,
                        p,
                        member.as_ref().ok_or(Error::Forbidden)?,
                        "upload",
                    )
                    .await?;
                    self.project(&mut tx, p, c.resource, rev(c.revision)?)
                        .await?;
                }
                Action::Preview => {
                    self.role(&mut tx, p, member.as_ref().ok_or(Error::Forbidden)?, "read")
                        .await?;
                    self.preview_row(
                        &mut tx,
                        p,
                        c.resource,
                        Some(rev(c.revision)?),
                        Some(c.asset.ok_or(Error::Forbidden)?),
                    )
                    .await?;
                }
                Action::Export => {
                    self.role(
                        &mut tx,
                        p,
                        member.as_ref().ok_or(Error::Forbidden)?,
                        "export",
                    )
                    .await?;
                    self.export_row(&mut tx, p, c.resource, Some(rev(c.revision)?), c.asset)
                        .await?;
                }
                Action::Import => self.import_allowed(&mut tx, c).await?,
                Action::PublishRead => {
                    self.publisher_row(
                        &mut tx,
                        p,
                        c.resource,
                        rev(c.revision)?,
                        c.lease.ok_or(Error::Forbidden)?,
                        None,
                        Some(c.asset.ok_or(Error::Forbidden)?),
                    )
                    .await?;
                }
                Action::Retention => {
                    permit(p.actor_id == "service:retention" && c.asset == Some(c.resource))?;
                    if lookup {
                        self.refresh_retirement(&mut tx, &p.guild_id, c.resource)
                            .await?;
                    } else {
                        let current: bool = sqlx::query_scalar(
                            "SELECT community_clips.delta_media_retirement_current($1,$2)",
                        )
                        .bind(&p.guild_id)
                        .bind(c.resource.to_string())
                        .fetch_one(&mut *tx)
                        .await
                        .map_err(db)?;
                        permit(current)?;
                    }
                }
            }
            tx.commit().await.map_err(db)?;
            Ok(())
        })
    }
}
impl Authority for PgAuthority {
    fn project_revision(&self, p: &Principal, id: Uuid) -> Result<u64> {
        self.runtime.block_on(async {
            let m=self.member(p).await?;
            let mut tx = self.lock(p, true).await?;
            self.role(&mut tx, p,&m,"upload").await?;
            let r: i64 = sqlx::query_scalar(
                "SELECT revision FROM community_clips.projects WHERE guild_id=$1 AND project_id=$2",
            )
            .bind(&p.guild_id)
            .bind(id)
            .fetch_optional(&mut *tx)
            .await
            .map_err(db)?
            .ok_or(Error::NotFound)?;
            sqlx::query("INSERT INTO community_clips.upload_revision_proofs(guild_id,project_id,revision,content_identity) SELECT $1,$2,$3,h FROM community_clips.project_content_identity($1,$2) h WHERE h IS NOT NULL ON CONFLICT DO NOTHING")
                .bind(&p.guild_id).bind(id).bind(r).execute(&mut *tx).await.map_err(db)?;
            self.project(&mut tx, p, id, r).await?;
            tx.commit().await.map_err(db)?;
            u64::try_from(r).map_err(|_| Error::Storage)
        })
    }
    fn preview(&self, p: &Principal, id: Uuid) -> Result<(Uuid, u64)> {
        self.runtime.block_on(async {
            let m = self.member(p).await?;
            let mut tx = self.lock_mode(p, true, true).await?;
            self.role(&mut tx, p, &m, "read").await?;
            let r = self.preview_row(&mut tx, p, id, None, None).await?;
            let id = Uuid::parse_str(&r.try_get::<String, _>("blob_ref").map_err(db)?)
                .map_err(|_| Error::Storage)?;
            let rev = u64::try_from(r.try_get::<i64, _>("revision").map_err(db)?)
                .map_err(|_| Error::Storage)?;
            tx.commit().await.map_err(db)?;
            Ok((id, rev))
        })
    }
    fn export_snapshot(&self, p: &Principal, id: Uuid) -> Result<ExportSnapshot> {
        self.runtime.block_on(async {
            let m = self.member(p).await?;
            let mut tx = self.lock(p, true).await?;
            self.role(&mut tx, p, &m, "export").await?;
            let r = self.export_row(&mut tx, p, id, None, None).await?;
            let v = ExportSnapshot {
                export_id: id,
                manifest_hash: r.try_get("manifest_hash").map_err(db)?,
                canonical_json: r.try_get("canonical_json").map_err(db)?,
                expires_at: u64::try_from(r.try_get::<i64, _>("expires_at").map_err(db)?)
                    .map_err(|_| Error::Storage)?,
            };
            tx.commit().await.map_err(db)?;
            Ok(v)
        })
    }
    fn branding(&self, p: &Principal) -> Result<Branding> {
        self.runtime.block_on(async{let m=self.member(p).await?;let mut tx=self.lock_mode(p,true,true).await?;self.role(&mut tx,p,&m,"export").await?;
            let r=sqlx::query("SELECT community_pitch,invite_url,standard_hashtags FROM community_clips.guild_settings WHERE guild_id=$1").bind(&p.guild_id).fetch_one(&mut *tx).await.map_err(db)?;
            let v=Branding{community_pitch:r.try_get::<Option<String>,_>("community_pitch").map_err(db)?.unwrap_or_default(),invite_url:r.try_get::<Option<String>,_>("invite_url").map_err(db)?.unwrap_or_default(),hashtags:r.try_get::<Vec<String>,_>("standard_hashtags").map_err(db)?.join(" "),logo_png:None};
            tx.commit().await.map_err(db)?;Ok(v)})
    }
}
#[cfg(test)]
mod request_scope_tests {
    #![allow(clippy::unwrap_used)]
    use super::*;

    fn member() -> Member {
        Member {
            roles: vec!["1".into()],
            dashboard_read: false,
        }
    }

    #[tokio::test]
    async fn stream_thread_keeps_the_member_and_marks_the_stream() {
        let (tx, rx) = std::sync::mpsc::channel();
        with_request_member("1".into(), "5".into(), member(), async {
            assert!(!in_stream());
            let tx = tx.clone();
            spawn_thread_scoped(move || {
                let _ = tx.send((request_member("1", "5").is_some(), in_stream()));
            });
        })
        .await;
        assert_eq!(rx.recv().unwrap(), (true, true));
        let (tx2, rx2) = std::sync::mpsc::channel();
        spawn_thread_scoped(move || {
            let _ = tx2.send((request_member("1", "5").is_some(), in_stream()));
        });
        assert_eq!(rx2.recv().unwrap(), (false, false));
    }

    #[test]
    fn an_expired_scope_yields_no_member_but_stays_a_stream() {
        let old = RequestMember {
            guild: "1".into(),
            discord_id: "5".into(),
            member: member(),
            since: Instant::now()
                .checked_sub(request_member_max_age() + Duration::from_secs(1))
                .unwrap(),
            stream: true,
        };
        REQUEST_MEMBER.sync_scope(old, || {
            assert!(request_member("1", "5").is_none());
            assert!(in_stream());
        });
    }
}
