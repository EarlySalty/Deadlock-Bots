//! Discord submission: C/E canonicalize source and credit, A persists consent and
//! clip in one transaction. No network fetch or client-supplied media attestation.
use crate::rights::attestation::RightsAttestation;
use crate::{
    contract::*,
    rights::{Actor, DEADLOCK_GAME_ID},
    store::{db, valid_key, Store},
};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use sqlx::{PgPool, Postgres, Row, Transaction};
use uuid::Uuid;
#[path = "delta_privacy_intent.rs"]
pub mod intent;
#[path = "delta_privacy_native.rs"]
mod native;
pub use native::{
    committed_status as native_submission_committed_status, finish as submit_from_discord_attested,
    stage as stage_from_discord_attested,
};

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SourceInput {
    pub provider: String,
    pub source_id: Option<String>,
    pub url: Option<String>,
    pub upload_id: Option<Uuid>,
}
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Submission {
    pub source: SourceInput,
    pub credit: Credit,
    pub rights_confirmation: bool,
    pub license_version: String,
}
/// Result of trusted provider-specific validation; never deserialize this from
/// browser input. The resolver may return an error rather than fetch unsafe URLs.
#[derive(Debug, Clone)]
pub struct CanonicalSubmission {
    pub provider: String,
    pub source_id: String,
    pub broadcaster_id: Option<Snowflake>,
    pub game_id: String,
    pub created_at: chrono::DateTime<chrono::Utc>,
    pub title: String,
    pub source_uri: Option<String>,
    pub duration_ms: Option<u64>,
    pub credit: Credit,
}
#[async_trait::async_trait]
pub trait Resolver: Send + Sync {
    async fn resolve(
        &self,
        actor: &Actor,
        input: &Submission,
    ) -> Result<CanonicalSubmission, Error>;
    async fn resolve_operation(
        &self,
        actor: &Actor,
        key: &str,
        input: &Submission,
    ) -> Result<CanonicalSubmission, Error> {
        let _ = key;
        if input.source.provider == "upload" {
            return Err(Error::Forbidden);
        }
        self.resolve(actor, input).await
    }
}
fn valid_text(s: &str, max: usize) -> bool {
    !s.trim().is_empty() && s.len() <= max && !s.chars().any(char::is_control)
}
fn valid_url(s: &str) -> bool {
    s.starts_with("https://") && valid_text(s, 1024) && !s.chars().any(char::is_whitespace)
}
/// Legacy request shape has no explicit age/third-party-rights evidence.
/// The new website path must use submit_attested.
pub async fn submit(
    _pool: &PgPool,
    _actor: &Actor,
    _key: &str,
    _input: &Submission,
    _resolved: CanonicalSubmission,
) -> Result<Value, Error> {
    Err(Error::Rights)
}
/// Discord is not a new manual submission surface.
pub async fn submit_from_discord(
    _pool: &PgPool,
    _actor: &Actor,
    _key: &str,
    _input: &Submission,
    _resolved: CanonicalSubmission,
    _channel: &str,
) -> Result<Value, Error> {
    Err(Error::Forbidden)
}

/// Only a trusted in-process MEDIA adapter may implement this port. It must
/// revalidate the current intent and signed receipt under this transaction,
/// atomically consume the exact reviewed receipt and bind it to grant/clip.
/// No user-provided "reviewed" boolean may implement this authority.
/// Native metadata from the actual scanned MEDIA asset, never request JSON.
#[derive(Debug, Clone)]
pub struct ReviewedAsset {
    pub asset: Uuid,
    pub digest: String,
    pub bytes: u64,
    pub width: u32,
    pub height: u32,
    pub duration_ms: u64,
}
#[async_trait::async_trait]
pub trait ReviewedSubmission: Send + Sync {
    async fn consume(
        &self,
        tx: &mut Transaction<'_, Postgres>,
        actor: &Actor,
        operation: Uuid,
        creator: &str,
        attestation: &RightsAttestation,
        resolved: &CanonicalSubmission,
        grant: Uuid,
        clip: Uuid,
    ) -> Result<ReviewedAsset, Error>;
}
pub async fn submit_attested(
    pool: &PgPool,
    actor: &Actor,
    key: &str,
    operation: Uuid,
    input: &Submission,
    resolved: CanonicalSubmission,
    attestation: &RightsAttestation,
    reviewed: &dyn ReviewedSubmission,
) -> Result<Value, Error> {
    valid_key(key)?;
    let discord = actor
        .discord_user_id
        .as_ref()
        .filter(|_| actor.member)
        .ok_or(Error::Forbidden)?;
    let subject = format!("discord:{}", discord.as_str());
    if actor.actor_id.as_str() != subject || !input.rights_confirmation {
        return Err(Error::Forbidden);
    }
    if operation.is_nil() {
        return Err(Error::Invalid);
    }
    attestation.validate(&input.license_version)?;
    // Until another provider exposes an authenticated creator binding,
    // do not infer creator ownership from a submitted URL or display name.
    let creator = match resolved.provider.as_str() {
        "upload"
            if input.source.upload_id.is_some()
                && input.source.url.is_none()
                && input.source.source_id.is_none()
                && resolved.broadcaster_id.is_none() =>
        {
            subject.clone()
        }
        "twitch" if input.source.upload_id.is_none() && input.source.url.is_some() => {
            let owner = resolved.broadcaster_id.as_ref().ok_or(Error::Rights)?;
            // The durable intent revalidates the verified account link in
            // the transaction below. The Discord session alone is not a
            // Twitch creator credential.
            format!("twitch:{}", owner.as_str())
        }
        _ => return Err(Error::Forbidden),
    };
    if input.source.provider != resolved.provider
        || !valid_text(&resolved.provider, 32)
        || !resolved
            .provider
            .bytes()
            .all(|b| b.is_ascii_lowercase() || b == b'_')
        || !valid_text(&resolved.source_id, 256)
        || !valid_text(&resolved.title, 500)
        || !valid_text(&resolved.credit.name, 150)
        || !valid_text(&resolved.credit.platform, 32)
        || resolved
            .credit
            .profile_url
            .as_deref()
            .is_some_and(|s| !valid_url(s))
        || resolved
            .source_uri
            .as_deref()
            .is_some_and(|s| !valid_url(s))
        || resolved.game_id != DEADLOCK_GAME_ID
        || resolved.created_at > chrono::Utc::now()
        || resolved.duration_ms == Some(0)
    {
        return Err(Error::Invalid);
    }
    let hash = Sha256::digest(
        serde_json::to_vec(&(
            input,
            operation,
            attestation,
            &creator,
            &resolved.provider,
            &resolved.source_id,
        ))
        .map_err(|_| Error::Invalid)?,
    )
    .to_vec();
    let g = actor.guild_id.as_str();
    let store = Store::new(pool.clone());
    let mut tx = store.lock(&actor.guild_id).await?;
    attestation
        .require_current(&mut tx, g, &input.license_version)
        .await?;
    let reimport = intent::reimport_operation(&mut tx, actor, operation).await?;
    if reimport
        && (resolved.provider != "upload" || creator != subject || key != operation.to_string())
    {
        return Err(Error::Rights);
    }
    let allowed:bool=sqlx::query_scalar("SELECT EXISTS(SELECT 1 FROM community_clips.guild_settings s JOIN community_clips.license_versions l ON (s.guild_id,s.current_license_version)=(l.guild_id,l.version) WHERE s.guild_id=$1 AND s.enabled AND l.approved_at IS NOT NULL AND l.version=$2) AND ($5::boolean OR NOT EXISTS(SELECT 1 FROM community_clips.erased_subjects WHERE subject_hash=community_clips.subject_hash($3) OR ($4::text IS NOT NULL AND subject_hash=community_clips.subject_hash('twitch:'||$4))))")
        .bind(g).bind(&input.license_version).bind(&subject).bind(resolved.broadcaster_id.as_ref().map(Snowflake::as_str)).bind(reimport).fetch_one(&mut *tx).await.map_err(db)?;
    if !allowed {
        return Err(Error::Rights);
    }
    if let Some(row)=sqlx::query("SELECT fingerprint,result FROM community_clips.editorial_receipts WHERE guild_id=$1 AND actor_id=$2 AND idempotency_key=$3").bind(g).bind(&subject).bind(key).fetch_optional(&mut *tx).await.map_err(db)? {
        if row.try_get::<Vec<u8>,_>("fingerprint").map_err(db)? != hash {return Err(Error::Rights);}
        let result:Value=row.try_get("result").map_err(db)?;
        let grant:Uuid=serde_json::from_value(result.get("grant_id").cloned().ok_or(Error::Rights)?).map_err(|_|Error::Rights)?;
        crate::rights::attestation::require_grant(&mut tx,g,grant).await?;
        let clip:Uuid=serde_json::from_value(result.get("clip_id").cloned().ok_or(Error::Rights)?).map_err(|_|Error::Rights)?;
        match intent::current(&mut tx,actor,operation).await? {
            intent::Status::Accepted { grant: g, clip: c } if g==grant && c==clip => (),
            _ => return Err(Error::Rights),
        }
        // A committed operation is replayed from its exact durable result.
        // Do not consume the receipt a second time or reopen the intent.
        tx.commit().await.map_err(db)?;
        return Ok(result);
    }
    let intent::Status::Pending(snapshot) = intent::current(&mut tx, actor, operation).await?
    else {
        return Err(Error::Rights);
    };
    if snapshot.creator_id != creator
        || &snapshot.input.attestation != attestation
        || serde_json::to_value(&snapshot.input.credit).map_err(|_| Error::Invalid)?
            != serde_json::to_value(&resolved.credit).map_err(|_| Error::Invalid)?
        || serde_json::to_value(&input.credit).map_err(|_| Error::Invalid)?
            != serde_json::to_value(&resolved.credit).map_err(|_| Error::Invalid)?
    {
        return Err(Error::Rights);
    }
    match &snapshot.input.source {
        intent::Source::Upload { .. }
            if resolved.provider == "upload"
                && input.source.upload_id == snapshot.upload_id
                && input.source.upload_id.is_some_and(|id| !id.is_nil()) =>
        {
            ()
        }
        intent::Source::Twitch {
            source_id,
            canonical_uri,
        } if resolved.provider == "twitch"
            && source_id == &resolved.source_id
            && input.source.url.as_ref() == Some(canonical_uri)
            && resolved.source_uri.as_ref() == Some(canonical_uri) =>
        {
            ()
        }
        _ => return Err(Error::Rights),
    }
    let exists:bool=sqlx::query_scalar("SELECT EXISTS(SELECT 1 FROM community_clips.guild_clips WHERE guild_id=$1 AND provider=$2 AND source_id=$3)").bind(g).bind(&resolved.provider).bind(&resolved.source_id).fetch_one(&mut *tx).await.map_err(db)?;
    if exists {
        return Err(Error::DuplicateSource);
    }
    let grant = Uuid::new_v4();
    let clip = Uuid::new_v4();
    let event = Uuid::new_v4();
    sqlx::query("INSERT INTO community_clips.grant_events(guild_id,event_id,grant_id,kind,creator_id,actor_id,mode,license_version,effective_from,revision,idempotency_key,scope_source_id) VALUES($1,$2,$3,'grant',$4,$5,'manual',$6,clock_timestamp(),1,$7,$8)")
        .bind(g).bind(event).bind(grant).bind(&creator).bind(&subject).bind(&input.license_version).bind(format!("submission:{key}")).bind(&resolved.source_id).execute(&mut *tx).await.map_err(db)?;
    attestation.record(&mut tx, g, event, &hash).await?;
    let media = reviewed
        .consume(
            &mut tx,
            actor,
            operation,
            &creator,
            attestation,
            &resolved,
            grant,
            clip,
        )
        .await?;
    if media.asset.is_nil()
        || media.bytes == 0
        || media.duration_ms == 0
        || !crate::rights::valid_native_media(Some(media.width), Some(media.height))
        || media.digest.len() != 64
        || !media
            .digest
            .bytes()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
        || resolved.duration_ms.is_some_and(|v| v != media.duration_ms)
    {
        return Err(Error::Media);
    }
    if let intent::Source::Upload { bytes, sha256 } = &snapshot.input.source {
        if i64::try_from(media.bytes).ok() != Some(*bytes)
            || &media.digest != sha256
            || resolved.source_id != media.asset.to_string()
            || snapshot.upload_id != input.source.upload_id
        {
            return Err(Error::Media);
        }
    }
    // Also bind the returned facts to the durable, consumed E row. A trusted
    // port cannot accidentally mark different bytes or a different asset ready.
    let receipt_ok:bool=sqlx::query_scalar("SELECT EXISTS(SELECT 1 FROM community_clips.web_media_receipts
      WHERE guild_id=$1 AND operation_id=$2 AND asset_ref=$3 AND digest=$4 AND bytes=$5 AND duration_ms=$6
      AND consumed_grant=$7 AND consumed_clip=$8 AND consumed_at IS NOT NULL AND reviewed_at IS NOT NULL)")
      .bind(g).bind(operation).bind(media.asset).bind(&media.digest)
      .bind(i64::try_from(media.bytes).map_err(|_|Error::Media)?)
      .bind(i64::try_from(media.duration_ms).map_err(|_|Error::Media)?).bind(grant).bind(clip)
      .fetch_one(&mut *tx).await.map_err(db)?;
    if !receipt_ok {
        return Err(Error::Rights);
    }
    let duration = i64::try_from(media.duration_ms).map_err(|_| Error::Media)?;
    let width = i32::try_from(media.width).map_err(|_| Error::Media)?;
    let height = i32::try_from(media.height).map_err(|_| Error::Media)?;
    let asset_ref = media.asset.to_string();
    intent::mark_consumed(&mut tx, actor, operation, grant, clip).await?;
    sqlx::query("INSERT INTO community_clips.sources(guild_id,provider,source_id,broadcaster_id,game_id,created_at,title,source_uri,duration_ms,width,height,checksum,blob_ref) VALUES($1,$2,$3,$4,$5,$6,$7,$8,$9,$10,$11,$12,$13)")
        .bind(g).bind(&resolved.provider).bind(&resolved.source_id).bind(resolved.broadcaster_id.as_ref().map(Snowflake::as_str)).bind(&resolved.game_id).bind(resolved.created_at).bind(&resolved.title).bind(&resolved.source_uri).bind(duration).bind(width).bind(height).bind(&media.digest).bind(&asset_ref).execute(&mut *tx).await.map_err(db)?;
    let credit = serde_json::to_value(resolved.credit).map_err(|_| Error::Invalid)?;
    sqlx::query("INSERT INTO community_clips.guild_clips(guild_id,clip_id,provider,source_id,grant_id,credit_snapshot,submission,rights,editorial,asset) VALUES($1,$2,$3,$4,$5,$6,$7,'active','inbox','ready')")
        .bind(g).bind(clip).bind(&resolved.provider).bind(&resolved.source_id).bind(grant).bind(credit).bind(json!({"rights_confirmation":true,"license_version":input.license_version,"operation_id":operation})).execute(&mut *tx).await.map_err(db)?;
    let result = json!({"clip_id":clip,"grant_id":grant,"revision":1});
    crate::editor::emit(&mut tx,g,key,"source.upserted",json!({"provider":resolved.provider,"source_id":resolved.source_id,"broadcaster_id":resolved.broadcaster_id,"game_id":resolved.game_id,"created_at":resolved.created_at,"title":resolved.title,"duration_ms":duration,"width":width,"height":height,"source_uri":resolved.source_uri,"media_ref":asset_ref})).await?;
    sqlx::query("INSERT INTO community_clips.editorial_receipts(guild_id,actor_id,idempotency_key,fingerprint,result) VALUES($1,$2,$3,$4,$5)").bind(g).bind(&subject).bind(key).bind(hash).bind(&result).execute(&mut *tx).await.map_err(db)?;
    tx.commit().await.map_err(db)?;
    Ok(result)
}
