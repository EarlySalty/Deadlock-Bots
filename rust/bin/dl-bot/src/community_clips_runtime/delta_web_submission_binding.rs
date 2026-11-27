//! Composition against MEDIA's delta_media_submission and PRIVACY's
//! submit_attested. This module is registered by the integration patch only
//! when both authorities are present. No second storage or consent pipeline.
use super::{a, delta_web_submit as web, e, Runtime};
use a::{
    contract::{Credit, Error},
    rights::{attestation::RightsAttestation, Actor},
    store::{
        delta_web_intent_keys::IntentKeys,
        delta_web_permissions::{check_subject, Action},
    },
    submission::{self, CanonicalSubmission, ReviewedSubmission, SourceInput, Submission},
};
use axum::{
    body::{to_bytes, Body, Bytes},
    extract::{Path, State},
    http::{HeaderMap, Method, Request, StatusCode},
    response::{IntoResponse, Response},
    routing::{get, post},
    Extension, Json, Router,
};
use e::{delta_media_submission as media, pg::Members as _};
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use sqlx::{Postgres, Transaction};
use std::sync::Arc;
use tower::Service;
use uuid::Uuid;
use web::{Configuration, Phase, PortError, Status, SubmissionPort};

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
fn digest(value: &impl serde::Serialize) -> Result<String, Error> {
    Ok(hex::encode(Sha256::digest(
        serde_json::to_vec(value).map_err(|_| Error::Invalid)?,
    )))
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
#[derive(sqlx::FromRow)]
struct Pending {
    actor_id: String,
    actor_key_version: i32,
    actor_binding: String,
    rights_binding: String,
    fingerprint: String,
    revision: i64,
    expires_epoch: i64,
    attestation: Value,
    credit: Value,
    source: Value,
    upload_id: Option<Uuid>,
    created_at: chrono::DateTime<chrono::Utc>,
}
#[derive(Clone)]
struct Policy {
    runtime: Runtime,
    keys: Arc<IntentKeys>,
}
impl Policy {
    async fn lock(&self) -> Result<Transaction<'static, Postgres>, Error> {
        let mut tx = self.runtime.pool.begin().await.map_err(db)?;
        sqlx::query("SELECT community_clips.lock_privacy_fence()")
            .execute(&mut *tx)
            .await
            .map_err(db)?;
        let on: bool = sqlx::query_scalar(
            "SELECT enabled FROM community_clips.guild_settings WHERE guild_id=$1 FOR UPDATE",
        )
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
    async fn row(&self, tx: &mut Transaction<'_, Postgres>, op: Uuid) -> Result<Pending, Error> {
        sqlx::query_as("SELECT actor_id,actor_key_version,actor_binding,rights_binding,fingerprint,revision,expires_epoch,attestation,credit,source,upload_id,created_at FROM community_clips.web_submission_intents WHERE guild_id=$1 AND operation_id=$2")
            .bind(&self.runtime.guild).bind(op).fetch_optional(&mut **tx).await.map_err(db)?.ok_or(Error::NotFound)
    }
    async fn member(
        &self,
        tx: &mut Transaction<'_, Postgres>,
        p: &e::Principal,
    ) -> Result<e::pg::Member, Error> {
        if p.guild_id != self.runtime.guild {
            return Err(Error::NotFound);
        }
        let id = p
            .actor_id
            .strip_prefix("discord:")
            .filter(|x| e::snowflake(x))
            .ok_or(Error::Forbidden)?;
        let allowed:bool=sqlx::query_scalar("SELECT NOT EXISTS(SELECT 1 FROM community_clips.erased_subjects WHERE subject_hash=community_clips.subject_hash($1)) AND NOT EXISTS(SELECT 1 FROM community_clips.erasure_blocks WHERE guild_id=$2 AND subject_hash=community_clips.subject_hash($1)) AND NOT EXISTS(SELECT 1 FROM core.user_privacy WHERE user_id=$3 AND (opted_out OR deleted_at IS NOT NULL))")
            .bind(&p.actor_id).bind(&p.guild_id).bind(id.parse::<i64>().map_err(|_|Error::Forbidden)?).fetch_one(&mut **tx).await.map_err(db)?;
        if !allowed {
            return Err(Error::Forbidden);
        }
        self.runtime
            .members
            .fresh(&p.guild_id, id)
            .await
            .map_err(me)
    }
    async fn exact(
        &self,
        tx: &mut Transaction<'_, Postgres>,
        p: &e::Principal,
        op: Uuid,
        row: &Pending,
    ) -> Result<media::Intent, Error> {
        if p.guild_id != self.runtime.guild || row.actor_id != p.actor_id {
            return Err(Error::NotFound);
        }
        if row.expires_epoch <= i64::try_from(e::store::now()).map_err(|_| Error::Storage)? {
            return Err(Error::Rights);
        }
        let version = u32::try_from(row.actor_key_version).map_err(|_| Error::Storage)?;
        if self
            .keys
            .binding(false, version, &p.guild_id, &p.actor_id, op)?
            != row.actor_binding
        {
            return Err(Error::Rights);
        }
        let proof: RightsAttestation =
            serde_json::from_value(row.attestation.clone()).map_err(|_| Error::Storage)?;
        proof
            .require_current(tx, &p.guild_id, &proof.license_version)
            .await?;
        if digest(&(&row.attestation, &row.credit, &row.source, &row.fingerprint))?
            != row.rights_binding
        {
            return Err(Error::Rights);
        }
        // No approved non-file creator binding is fabricated. A provider path
        // must add verified canonical creator and provenance through I2 first.
        if row.source["kind"] != "upload" {
            return Err(Error::Forbidden);
        }
        let bytes = row.source["bytes"]
            .as_u64()
            .filter(|v| *v > 0)
            .ok_or(Error::Storage)?;
        let sha = row.source["sha256"]
            .as_str()
            .filter(|v| e::valid_sha(v))
            .ok_or(Error::Storage)?;
        self.member(tx, p).await?;
        Ok(media::Intent {
            operation: op,
            revision: u64::try_from(row.revision).map_err(|_| Error::Storage)?,
            expires_at: u64::try_from(row.expires_epoch).map_err(|_| Error::Storage)?,
            actor_binding: row.actor_binding.clone(),
            actor_key_version: version,
            rights_binding: row.rights_binding.clone(),
            source: media::Source::Upload {
                bytes,
                sha256: sha.to_owned(),
            },
        })
    }
    async fn reviewer(
        &self,
        tx: &mut Transaction<'_, Postgres>,
        p: &e::Principal,
        op: Uuid,
        asset: Uuid,
        action: Action,
    ) -> Result<(Pending, media::Intent), Error> {
        let m = self.member(tx, p).await?;
        check_subject(
            tx,
            &p.guild_id,
            p.actor_id
                .strip_prefix("discord:")
                .ok_or(Error::Forbidden)?,
            &m.roles,
            action,
        )
        .await?;
        let row = self.row(tx, op).await?;
        let creator = e::Principal {
            guild_id: p.guild_id.clone(),
            actor_id: row.actor_id.clone(),
        };
        let i = self.exact(tx, &creator, op, &row).await?;
        let ok:bool=sqlx::query_scalar("SELECT EXISTS(SELECT 1 FROM community_clips.web_media_receipts w WHERE guild_id=$1 AND operation_id=$2 AND asset_ref=$3 AND intent_revision=$4 AND actor_binding=$5 AND rights_binding=$6 AND consumed_at IS NULL AND NOT EXISTS(SELECT 1 FROM community_clips.media_retired r WHERE r.guild_id=w.guild_id AND r.asset_ref=w.asset_ref::text))")
            .bind(&p.guild_id).bind(op).bind(asset).bind(row.revision).bind(&row.actor_binding).bind(&row.rights_binding).fetch_one(&mut **tx).await.map_err(db)?;
        if !ok {
            return Err(Error::NotFound);
        }
        Ok((row, i))
    }
}
#[async_trait::async_trait]
impl media::IntentPolicy for Policy {
    async fn current(
        &self,
        tx: &mut Transaction<'_, Postgres>,
        p: &e::Principal,
        op: Uuid,
    ) -> e::Result<media::Intent> {
        let row = self.row(tx, op).await.map_err(em)?;
        self.exact(tx, p, op, &row).await.map_err(em)
    }
    async fn review(
        &self,
        tx: &mut Transaction<'_, Postgres>,
        reviewer: &e::Principal,
        op: Uuid,
        asset: Uuid,
    ) -> e::Result<(media::Intent, u32, String)> {
        let (_, i) = self
            .reviewer(tx, reviewer, op, asset, Action::Approve)
            .await
            .map_err(em)?;
        let version = self.keys.active();
        let binding = self
            .keys
            .binding(true, version, &reviewer.guild_id, &reviewer.actor_id, op)
            .map_err(em)?;
        Ok((i, version, binding))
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
    ) -> Result<(), Error> {
        let p = principal(actor);
        let row = self.policy.row(tx, operation).await?;
        let current = self.policy.exact(tx, &p, operation, &row).await?;
        if creator != p.actor_id
            || resolved.provider != "upload"
            || resolved.source_id != self.verified.receipt().asset.to_string()
            || serde_json::to_value(proof).map_err(|_| Error::Invalid)? != row.attestation
            || serde_json::to_value(&resolved.credit).map_err(|_| Error::Invalid)? != row.credit
        {
            return Err(Error::Rights);
        }
        media::consume_reviewed(tx, &p.guild_id, &current, &self.verified, grant, clip)
            .await
            .map_err(me)
    }
}
#[derive(Clone)]
pub(super) struct Binding {
    policy: Policy,
    api: media::SubmissionApi,
    authority: Arc<media::PgSubmissionAuthority>,
}
impl Binding {
    /// Only protected operating configuration may supply the two independent
    /// key domains. The web feature remains explicitly off by default.
    pub(super) fn from_config(runtime: Runtime) -> Result<Option<Self>, Error> {
        if !super::super::super::env_bool_default("COMMUNITY_CLIPS_WEB_SUBMISSIONS_ENABLED", false)
        {
            return Ok(None);
        }
        if !runtime.active() {
            return Ok(None);
        }
        let values =
            super::super::super::operating_value("CCS_WEB_INTENT_KEYS").ok_or(Error::Storage)?;
        let signer = super::super::super::operating_value("CCS_WEB_RECEIPT_SIGNING_KEY")
            .ok_or(Error::Storage)?;
        let mut entries = values.split(';');
        let active = entries
            .next()
            .and_then(|v| v.parse::<u32>().ok())
            .ok_or(Error::Storage)?;
        let mut keys = std::collections::BTreeMap::new();
        for entry in entries {
            let (version, value) = entry.split_once(':').ok_or(Error::Storage)?;
            let version = version.parse::<u32>().map_err(|_| Error::Storage)?;
            let bytes: [u8; 32] = hex::decode(value)
                .map_err(|_| Error::Storage)?
                .try_into()
                .map_err(|_| Error::Storage)?;
            if keys.insert(version, bytes).is_some() {
                return Err(Error::Storage);
            }
        }
        let (version, value) = signer.split_once(':').ok_or(Error::Storage)?;
        let version = version.parse::<u32>().map_err(|_| Error::Storage)?;
        let raw: [u8; 32] = hex::decode(value)
            .map_err(|_| Error::Storage)?
            .try_into()
            .map_err(|_| Error::Storage)?;
        if keys.values().any(|k| k == &raw) {
            return Err(Error::Storage);
        }
        let keys = Arc::new(IntentKeys::new(active, keys)?);
        let signer = Arc::new(media::ReceiptSigner::new(version, raw.to_vec()).map_err(me)?);
        Self::new(runtime, keys, signer).map(Some)
    }
    /// Real media scanner/probe/store and approved receipt signer are injected
    /// by integration startup. No fallback key or provider capability.
    pub(super) fn new(
        runtime: Runtime,
        keys: Arc<IntentKeys>,
        signer: Arc<media::ReceiptSigner>,
    ) -> Result<Self, Error> {
        let policy = Policy {
            runtime: runtime.clone(),
            keys,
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
            providers: Arc::new(e::worker::AuthorizedOriginals::new(vec![]).map_err(me)?),
            fetch: Arc::new(e::ingress::PinnedHttps),
            signer,
        };
        Ok(Self {
            policy,
            api,
            authority,
        })
    }
    // Use the existing private in-process Media router. It is never mounted
    // publicly; only the already authenticated WEB action supplies VerifiedMedia.
    async fn media_call(
        &self,
        p: &e::Principal,
        op: Uuid,
        tail: &str,
        method: Method,
        body: Bytes,
        offset: Option<u64>,
    ) -> Result<Value, PortError> {
        if p.guild_id != self.policy.runtime.guild {
            return Err(Error::NotFound.into());
        }
        let uri = format!(
            "/api/community-clips/v1/guilds/{}/submission-media/{}{}",
            p.guild_id, op, tail
        );
        let mut req = Request::builder().uri(uri).method(method);
        if let Some(n) = offset {
            req = req
                .header("content-type", "application/offset+octet-stream")
                .header("upload-offset", n.to_string());
        }
        let mut req = req.body(Body::from(body)).map_err(|_| Error::Invalid)?;
        req.extensions_mut()
            .insert(e::api::VerifiedMedia(p.clone()));
        let response = self
            .api
            .clone()
            .router()
            .call(req)
            .await
            .map_err(|_| Error::Storage)?;
        let status = response.status();
        let bytes = to_bytes(response.into_body(), 32 * 1024)
            .await
            .map_err(|_| Error::Storage)?;
        let body: Value = serde_json::from_slice(&bytes).unwrap_or(Value::Null);
        if status == StatusCode::SERVICE_UNAVAILABLE && body["code"] == "media_busy" {
            return Err(PortError::Busy);
        }
        if status == StatusCode::PAYLOAD_TOO_LARGE {
            return Err(PortError::Limit);
        }
        if !status.is_success() {
            return Err(match status {
                StatusCode::NOT_FOUND => Error::NotFound,
                StatusCode::FORBIDDEN => Error::Forbidden,
                StatusCode::CONFLICT => Error::Rights,
                StatusCode::UNPROCESSABLE_ENTITY | StatusCode::BAD_REQUEST => Error::Media,
                _ => Error::Storage,
            }
            .into());
        }
        body.get("data").cloned().ok_or(Error::Storage.into())
    }
    fn upload_status(op: Uuid, v: &Value) -> Result<Status, PortError> {
        let off = v["offset"].as_u64().ok_or(Error::Storage)?;
        let chunk = v["chunk_bytes"].as_u64().unwrap_or(e::store::CHUNK_BYTES);
        if chunk == 0 || chunk > e::store::CHUNK_BYTES {
            return Err(Error::Storage.into());
        }
        Ok(Status {
            operation_id: op,
            phase: Phase::Uploading,
            offset: off.to_string(),
            chunk_bytes: u32::try_from(chunk).map_err(|_| Error::Storage)?,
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
    ) -> Result<(Pending, Option<(Uuid, i64, bool, bool)>), Error> {
        let mut tx = self.policy.lock().await?;
        let row = self.policy.row(&mut tx, op).await?;
        self.policy.exact(&mut tx, p, op, &row).await?;
        let receipt=sqlx::query_as("SELECT asset_ref,bytes,reviewed_at IS NOT NULL,consumed_at IS NOT NULL FROM community_clips.web_media_receipts WHERE guild_id=$1 AND operation_id=$2 AND actor_binding=$3 AND rights_binding=$4 AND NOT EXISTS(SELECT 1 FROM community_clips.media_retired r WHERE r.guild_id=$1 AND r.asset_ref=web_media_receipts.asset_ref::text)")
            .bind(&p.guild_id).bind(op).bind(&row.actor_binding).bind(&row.rights_binding).fetch_optional(&mut *tx).await.map_err(db)?;
        tx.commit().await.map_err(db)?;
        Ok((row, receipt))
    }
    async fn save_upload(&self, p: &e::Principal, op: Uuid, upload: Uuid) -> Result<(), Error> {
        let mut tx = self.policy.lock().await?;
        let row = self.policy.row(&mut tx, op).await?;
        self.policy.exact(&mut tx, p, op, &row).await?;
        let count=sqlx::query("UPDATE community_clips.web_submission_intents SET upload_id=$3 WHERE guild_id=$1 AND operation_id=$2 AND (upload_id IS NULL OR upload_id=$3)")
            .bind(&p.guild_id).bind(op).bind(upload).execute(&mut *tx).await.map_err(db)?.rows_affected();
        if count != 1 {
            return Err(Error::Rights);
        }
        tx.commit().await.map_err(db)
    }
    async fn finalize(
        &self,
        actor: &Actor,
        op: Uuid,
        row: Pending,
        asset: Uuid,
        bytes: i64,
    ) -> Result<Status, PortError> {
        let p = principal(actor);
        let api = self.api.clone();
        let p2 = p.clone();
        let verified = tokio::task::spawn_blocking(move || {
            let token = api.reviewed_receipt(&p2, op, asset)?;
            api.verify_reviewed_receipt(&p2, op, asset, &token)
        })
        .await
        .map_err(|_| Error::Storage)?
        .map_err(me)?;
        let proof: RightsAttestation =
            serde_json::from_value(row.attestation).map_err(|_| Error::Storage)?;
        let credit: Credit = serde_json::from_value(row.credit).map_err(|_| Error::Storage)?;
        let duration:i64=sqlx::query_scalar("SELECT duration_ms FROM community_clips.web_media_receipts WHERE guild_id=$1 AND operation_id=$2 AND asset_ref=$3")
            .bind(&p.guild_id).bind(op).bind(asset).fetch_one(&self.policy.runtime.pool).await.map_err(db)?;
        let input = Submission {
            source: SourceInput {
                provider: "upload".into(),
                source_id: None,
                url: None,
                upload_id: Some(asset),
            },
            credit: credit.clone(),
            rights_confirmation: true,
            license_version: proof.license_version.clone(),
        };
        // Positive durable review is the only source of the game classification.
        let resolved = CanonicalSubmission {
            provider: "upload".into(),
            source_id: asset.to_string(),
            broadcaster_id: None,
            game_id: a::rights::DEADLOCK_GAME_ID.into(),
            created_at: row.created_at,
            title: "Community-Original".into(),
            source_uri: None,
            duration_ms: Some(u64::try_from(duration).map_err(|_| Error::Storage)?),
            credit,
        };
        submission::submit_attested(
            &self.policy.runtime.pool,
            actor,
            &op.to_string(),
            op,
            &input,
            resolved,
            &proof,
            &Consume {
                policy: self.policy.clone(),
                verified,
            },
        )
        .await?;
        Self::phase(op, Phase::Accepted, bytes)
    }
}
#[async_trait::async_trait]
impl SubmissionPort for Binding {
    fn reviewer_router(&self) -> Router {
        reviewer_router(self.clone())
    }
    async fn configuration(&self, actor: &Actor) -> Result<Configuration, PortError> {
        let p = principal(actor);
        let mut tx = self.policy.lock().await?;
        self.policy.member(&mut tx, &p).await?;
        let row:Option<(String,String,i64,String,i64)>=sqlx::query_as("SELECT s.current_license_version,d.license_url,t.revision,encode(t.wording_hash,'hex'),d.max_upload_bytes FROM community_clips.guild_settings s JOIN community_clips.discord_config d USING(guild_id) JOIN community_clips.grant_attestation_policies t ON (t.guild_id,t.license_version)=(s.guild_id,s.current_license_version) JOIN community_clips.license_versions l ON (l.guild_id,l.version)=(t.guild_id,t.license_version) WHERE s.guild_id=$1 AND s.enabled AND community_clips.privacy_restore_ready() AND t.active AND t.approved_at IS NOT NULL AND t.revoked_at IS NULL AND l.approved_at IS NOT NULL AND t.wording_hash=l.wording_hash")
            .bind(&p.guild_id).fetch_optional(&mut *tx).await.map_err(db)?;
        let (license_version, license_url, policy_revision, wording_hash, limit) =
            row.ok_or(Error::Rights)?;
        tx.commit().await.map_err(db)?;
        Ok(Configuration {
            license_version,
            license_url,
            policy_revision,
            wording_hash,
            max_upload_bytes: u64::try_from(limit)
                .map_err(|_| Error::Storage)?
                .min(self.policy.runtime.worker.store.max_upload())
                .to_string(),
            providers: vec![],
            file_upload: true,
        })
    }
    async fn begin(&self, actor: &Actor, i: web::Intent) -> Result<Status, PortError> {
        let p = principal(actor);
        let op = i.operation_id;
        let fingerprint = digest(&i)?;
        let cfg = self.configuration(actor).await?;
        web::validate(&i, &cfg)?;
        let proof = attestation(&i);
        let att = serde_json::to_value(&proof).map_err(|_| Error::Invalid)?;
        let credit = json!({"name":i.credit_name,"platform":i.credit_platform,"profile_url":null});
        let source = match i.source {
            web::Source::File {
                size_bytes, sha256, ..
            } => {
                json!({"kind":"upload","bytes":size_bytes.parse::<u64>().map_err(|_|Error::Invalid)?,"sha256":sha256})
            }
            _ => return Err(Error::Forbidden.into()),
        };
        let rights = digest(&(&att, &credit, &source, &fingerprint))?;
        let mut tx = self.policy.lock().await?;
        self.policy.member(&mut tx, &p).await?;
        proof
            .require_current(&mut tx, &p.guild_id, &proof.license_version)
            .await?;
        let version = self.policy.keys.active();
        let key = self
            .policy
            .keys
            .binding(false, version, &p.guild_id, &p.actor_id, op)?;
        // Conservative pending intent lifetime. Never renew expired proof
        // implicitly; a new operation requires a fresh explicit declaration.
        let expires = i64::try_from(e::store::now() + 86400).map_err(|_| Error::Storage)?;
        sqlx::query("INSERT INTO community_clips.web_submission_intents(guild_id,operation_id,actor_id,actor_key_version,actor_binding,rights_binding,fingerprint,expires_epoch,license_version,policy_revision,wording_hash,attestation,credit,source) VALUES($1,$2,$3,$4,$5,$6,$7,$8,$9,$10,$11,$12,$13,$14) ON CONFLICT DO NOTHING")
            .bind(&p.guild_id).bind(op).bind(&p.actor_id).bind(i32::try_from(version).map_err(|_|Error::Storage)?).bind(key).bind(rights).bind(&fingerprint).bind(expires)
            .bind(&proof.license_version).bind(proof.policy_revision).bind(&proof.wording_hash).bind(att).bind(credit).bind(source).execute(&mut *tx).await.map_err(db)?;
        let row = self.policy.row(&mut tx, op).await?;
        self.policy.exact(&mut tx, &p, op, &row).await?;
        if row.fingerprint != fingerprint {
            return Err(Error::Rights.into());
        }
        tx.commit().await.map_err(db)?;
        // A lost create response is resumed with the exact same E operation.
        if row.upload_id.is_some() {
            return self.status(actor, op).await;
        }
        let v = self
            .media_call(&p, op, "/uploads", Method::POST, Bytes::new(), None)
            .await?;
        let upload: Uuid =
            serde_json::from_value(v["upload_id"].clone()).map_err(|_| Error::Storage)?;
        self.save_upload(&p, op, upload).await?;
        Self::upload_status(op, &v)
    }
    async fn status(&self, actor: &Actor, op: Uuid) -> Result<Status, PortError> {
        let p = principal(actor);
        let (row, receipt) = self.snapshot(&p, op).await?;
        if let Some((_, bytes, reviewed, consumed)) = receipt {
            return Self::phase(
                op,
                if consumed {
                    Phase::Accepted
                } else if reviewed {
                    Phase::Reviewed
                } else {
                    Phase::Quarantined
                },
                bytes,
            );
        }
        let upload = row.upload_id.ok_or(Error::Rights)?;
        let v = self
            .media_call(
                &p,
                op,
                &format!("/uploads/{upload}"),
                Method::GET,
                Bytes::new(),
                None,
            )
            .await?;
        Self::upload_status(op, &v)
    }
    async fn chunk(
        &self,
        actor: &Actor,
        op: Uuid,
        offset: u64,
        bytes: Bytes,
    ) -> Result<Status, PortError> {
        let p = principal(actor);
        let (row, receipt) = self.snapshot(&p, op).await?;
        if receipt.is_some() {
            return Err(Error::Rights.into());
        }
        let upload = row.upload_id.ok_or(Error::NotFound)?;
        let v = self
            .media_call(
                &p,
                op,
                &format!("/uploads/{upload}"),
                Method::PATCH,
                bytes,
                Some(offset),
            )
            .await?;
        Self::upload_status(op, &v)
    }
    async fn complete(&self, actor: &Actor, op: Uuid) -> Result<Status, PortError> {
        let p = principal(actor);
        let (row, receipt) = self.snapshot(&p, op).await?;
        if let Some((asset, bytes, reviewed, consumed)) = receipt {
            if consumed {
                return Self::phase(op, Phase::Accepted, bytes);
            }
            if reviewed {
                return self.finalize(actor, op, row, asset, bytes).await;
            }
            return Self::phase(op, Phase::Quarantined, bytes);
        }
        let upload = row.upload_id.ok_or(Error::NotFound)?;
        self.media_call(
            &p,
            op,
            &format!("/uploads/{upload}/complete"),
            Method::POST,
            Bytes::new(),
            None,
        )
        .await?;
        self.status(actor, op).await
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
        let p=principal(&s.actor);let mut tx=b.policy.lock().await?;
        let m=b.policy.member(&mut tx,&p).await?;
        check_subject(&mut tx,&p.guild_id,p.actor_id.strip_prefix("discord:").ok_or(Error::Forbidden)?,&m.roles,Action::Review).await?;
        let items:Vec<Value>=sqlx::query_scalar("SELECT jsonb_build_object('operation_id',i.operation_id,'created_at',i.created_at,'reviewed',w.reviewed_at IS NOT NULL,'size_bytes',w.bytes::text,'duration_ms',w.duration_ms) FROM community_clips.web_submission_intents i JOIN community_clips.web_media_receipts w USING(guild_id,operation_id) WHERE i.guild_id=$1 AND i.expires_epoch>extract(epoch from clock_timestamp()) AND i.actor_binding=w.actor_binding AND i.rights_binding=w.rights_binding AND w.consumed_at IS NULL AND NOT EXISTS(SELECT 1 FROM community_clips.media_retired r WHERE r.guild_id=w.guild_id AND r.asset_ref=w.asset_ref::text) ORDER BY i.created_at LIMIT 100")
            .bind(&p.guild_id).fetch_all(&mut *tx).await.map_err(db)?;
        tx.commit().await.map_err(db)?;Ok(json!({"items":items}))
    }.await;
    response(result)
}
struct PreviewGate {
    policy: Policy,
    handle: tokio::runtime::Handle,
}
impl e::Gate for PreviewGate {
    fn allowed(&self, c: &e::Check<'_>) -> e::Result<()> {
        if c.action != e::Action::Preview || c.lease.is_some() {
            return Err(e::Error::Forbidden);
        }
        self.handle.block_on(async {
            let mut tx = self.policy.lock().await.map_err(em)?;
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
    match tokio::task::spawn_blocking(move || {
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
        let p=principal(&s.actor);let mut tx=b.policy.lock().await?;
        let asset:Uuid=sqlx::query_scalar("SELECT asset_ref FROM community_clips.web_media_receipts WHERE guild_id=$1 AND operation_id=$2").bind(&p.guild_id).bind(op).fetch_optional(&mut *tx).await.map_err(db)?.ok_or(Error::NotFound)?;
        b.policy.reviewer(&mut tx,&p,op,asset,Action::Approve).await?;
        tx.commit().await.map_err(db)?;
        let auth=b.authority.clone();
        tokio::task::spawn_blocking(move||auth.approve_review(&p,op,asset)).await.map_err(|_|Error::Storage)?.map_err(me)?;
        Ok(json!({"reviewed":true,"accepted":false}))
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
