//! Discord submission: C/E canonicalize source and credit, A persists consent and
//! clip in one transaction. No network fetch or client-supplied media attestation.
use crate::rights::attestation::RightsAttestation;
use crate::{
    contract::*,
    rights::{Actor, DEADLOCK_GAME_ID},
    store::{Store, db, valid_key},
};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use sqlx::{PgPool, Postgres, Row, Transaction};
use uuid::Uuid;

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
/// Untyped legacy Discord input cannot authorize a new grant. Use the
/// explicit attested native path with the real MEDIA review receipt.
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

/// Transitional native upload path. Only the authenticated Discord gateway
/// stages this exact input + assent and MEDIA attests the original. Old modal
/// data without affirmative declarations is not upgraded. The old untyped
/// entry point above stays closed; no WEB intent or receipt is fabricated.
pub async fn submit_from_discord_attested(
    pool: &PgPool,
    actor: &Actor,
    reviewer: &Actor,
    key: &str,
    operation: Uuid,
    input: &Submission,
    resolved: CanonicalSubmission,
    channel: &str,
    attestation: &RightsAttestation,
) -> Result<Value, Error> {
    valid_key(key)?;
    let discord = actor
        .discord_user_id
        .as_ref()
        .filter(|_| actor.member)
        .ok_or(Error::Forbidden)?;
    let subject = format!("discord:{}", discord.as_str());
    if actor.actor_id.as_str() != subject
        || reviewer.guild_id != actor.guild_id
        || operation.is_nil()
        || !input.rights_confirmation
        || input.source.provider != "upload"
        || resolved.provider != "upload"
        || input.source.url.is_some()
        || input.source.source_id.is_some()
        || resolved.broadcaster_id.is_some()
        || resolved.source_uri.is_some()
        || resolved.game_id != DEADLOCK_GAME_ID
        || resolved.created_at > chrono::Utc::now()
        || !valid_text(&resolved.title, 500)
        || !valid_text(&resolved.credit.name, 150)
        || !valid_text(&resolved.credit.platform, 32)
        || resolved.credit.profile_url.is_some()
        || serde_json::to_value(&input.credit).map_err(|_| Error::Invalid)?
            != serde_json::to_value(&resolved.credit).map_err(|_| Error::Invalid)?
    {
        return Err(Error::Invalid);
    }
    let asset = input
        .source
        .upload_id
        .filter(|id| !id.is_nil() && id.to_string() == resolved.source_id)
        .ok_or(Error::Invalid)?;
    let duration = i64::try_from(
        resolved
            .duration_ms
            .filter(|d| *d > 0)
            .ok_or(Error::Media)?,
    )
    .map_err(|_| Error::Media)?;
    let mut body = serde_json::to_value(input).map_err(|_| Error::Invalid)?;
    body["attestation"] = serde_json::to_value(attestation).map_err(|_| Error::Invalid)?;
    let hash = Sha256::digest(
        serde_json::to_vec(&("native-attested-v1", operation, channel, &body))
            .map_err(|_| Error::Invalid)?,
    )
    .to_vec();
    let g = actor.guild_id.as_str();
    let store = Store::new(pool.clone());
    let mut tx = store.lock(&actor.guild_id).await?;
    // The current WEB permission authority is mandatory, also for native
    // review; no fallback to an old owner/cutter flag when not composed.
    let reviewer_id = reviewer
        .discord_user_id
        .as_ref()
        .filter(|_| reviewer.member)
        .ok_or(Error::Forbidden)?
        .as_str();
    if reviewer.actor_id.as_str() != format!("discord:{reviewer_id}") {
        return Err(Error::Forbidden);
    }
    let roles: Vec<String> = reviewer
        .roles
        .iter()
        .map(|r| r.as_str().to_owned())
        .collect();
    let approval: Option<i64> =
        sqlx::query_scalar("SELECT community_clips.web_permission_revision($1,$2,$3,'approve')")
            .bind(g)
            .bind(reviewer_id)
            .bind(&roles)
            .fetch_one(&mut *tx)
            .await
            .map_err(db)?;
    if approval.is_none() {
        return Err(Error::Forbidden);
    }
    attestation
        .require_current(&mut tx, g, &input.license_version)
        .await?;
    let safe:bool=sqlx::query_scalar("SELECT NOT EXISTS(SELECT 1 FROM community_clips.erased_subjects WHERE subject_hash=community_clips.subject_hash($1)) AND NOT EXISTS(SELECT 1 FROM community_clips.erasure_blocks WHERE guild_id=$2 AND subject_hash=community_clips.subject_hash($1)) AND NOT EXISTS(SELECT 1 FROM core.user_privacy WHERE user_id=$3 AND (opted_out OR deleted_at IS NOT NULL))")
       .bind(&subject).bind(g).bind(discord.as_str().parse::<i64>().map_err(|_|Error::Invalid)?).fetch_one(&mut *tx).await.map_err(db)?;
    if !safe {
        return Err(Error::Rights);
    }
    if let Some(row)=sqlx::query("SELECT fingerprint,result FROM community_clips.editorial_receipts WHERE guild_id=$1 AND actor_id=$2 AND idempotency_key=$3")
      .bind(g).bind(&subject).bind(key).fetch_optional(&mut *tx).await.map_err(db)?{
        if row.try_get::<Vec<u8>,_>("fingerprint").map_err(db)?!=hash{return Err(Error::Rights);}
        let result:Value=row.try_get("result").map_err(db)?;
        let grant:Uuid=serde_json::from_value(result["grant_id"].clone()).map_err(|_|Error::Rights)?;
        let clip:Uuid=serde_json::from_value(result["clip_id"].clone()).map_err(|_|Error::Rights)?;
        crate::rights::attestation::require_grant(&mut tx,g,grant).await?;
        let current:bool=sqlx::query_scalar("SELECT EXISTS(SELECT 1 FROM community_clips.guild_clips c JOIN community_clips.pending_submissions p ON (p.guild_id,p.clip_id)=(c.guild_id,c.clip_id) JOIN community_clips.media_submission_receipts r USING(guild_id,operation_id) WHERE c.guild_id=$1 AND c.clip_id=$2 AND c.grant_id=$3 AND c.rights='active' AND p.operation_id=$4 AND r.asset_ref=$5 AND r.consumed AND r.reviewer_hash=community_clips.subject_hash($6) AND c.provider='upload' AND c.source_id=r.asset_ref::text)")
          .bind(g).bind(clip).bind(grant).bind(operation).bind(asset).bind(reviewer.actor_id.as_str()).fetch_one(&mut *tx).await.map_err(db)?;
        if !current{return Err(Error::Rights);}
        tx.commit().await.map_err(db)?;return Ok(result);
    }
    // Existing MEDIA trigger consumes the exact legacy receipt in this same
    // transaction. Check immutable pending declaration, channel, expiry,
    // reviewed source, ownership and retired state before any grant.
    let proof:bool=sqlx::query_scalar("SELECT EXISTS(SELECT 1 FROM community_clips.pending_submissions p JOIN community_clips.media_submission_receipts r USING(guild_id,operation_id) JOIN community_clips.discord_config d USING(guild_id) WHERE p.guild_id=$1 AND p.operation_id=$2 AND p.actor_id=$3 AND p.input=$4 AND p.channel_id=$5 AND d.submit_channel_id=$5 AND d.readonly_verified AND r.operation_key=$6 AND r.asset_ref=$7 AND r.duration_ms=$8 AND r.actor_hash=community_clips.subject_hash($3) AND r.channel_id=$5 AND r.checksum~'^[0-9a-f]{64}$' AND r.review_at IS NOT NULL AND r.reviewer_hash=community_clips.subject_hash($9) AND r.expires_at>clock_timestamp() AND NOT r.consumed AND p.clip_id IS NULL AND NOT EXISTS(SELECT 1 FROM community_clips.media_retired t WHERE t.guild_id=r.guild_id AND t.asset_ref=r.asset_ref::text))")
        .bind(g).bind(operation).bind(&subject).bind(&body).bind(channel).bind(key).bind(asset).bind(duration).bind(reviewer.actor_id.as_str()).fetch_one(&mut *tx).await.map_err(db)?;
    if !proof {
        return Err(Error::Rights);
    }
    let exists:bool=sqlx::query_scalar("SELECT EXISTS(SELECT 1 FROM community_clips.guild_clips WHERE guild_id=$1 AND provider='upload' AND source_id=$2)").bind(g).bind(&resolved.source_id).fetch_one(&mut *tx).await.map_err(db)?;
    if exists {
        return Err(Error::DuplicateSource);
    }
    let grant = Uuid::new_v4();
    let clip = Uuid::new_v4();
    let event = Uuid::new_v4();
    sqlx::query("INSERT INTO community_clips.grant_events(guild_id,event_id,grant_id,kind,creator_id,actor_id,mode,license_version,effective_from,revision,idempotency_key,scope_source_id) VALUES($1,$2,$3,'grant',$4,$4,'manual',$5,clock_timestamp(),1,$6,$7)")
        .bind(g).bind(event).bind(grant).bind(&subject).bind(&input.license_version).bind(format!("submission:{key}")).bind(&resolved.source_id).execute(&mut *tx).await.map_err(db)?;
    attestation.record(&mut tx, g, event, &hash).await?;
    sqlx::query("INSERT INTO community_clips.sources(guild_id,provider,source_id,game_id,created_at,title,duration_ms) VALUES($1,'upload',$2,$3,$4,$5,$6)")
        .bind(g).bind(&resolved.source_id).bind(&resolved.game_id).bind(resolved.created_at).bind(&resolved.title).bind(duration).execute(&mut *tx).await.map_err(db)?;
    let credit = serde_json::to_value(&resolved.credit).map_err(|_| Error::Invalid)?;
    sqlx::query("INSERT INTO community_clips.guild_clips(guild_id,clip_id,provider,source_id,grant_id,credit_snapshot,submission,rights,editorial,asset) VALUES($1,$2,'upload',$3,$4,$5,$6,'active','inbox','metadata')")
        .bind(g).bind(clip).bind(&resolved.source_id).bind(grant).bind(credit).bind(json!({"rights_confirmation":true,"license_version":input.license_version,"actor_id":subject,"operation_id":operation})).execute(&mut *tx).await.map_err(db)?;
    // The old trigger needs the actor for its exact receipt match. Remove
    // that redundant raw identity before the transaction becomes visible.
    sqlx::query("UPDATE community_clips.guild_clips SET submission=submission-'actor_id' WHERE guild_id=$1 AND clip_id=$2").bind(g).bind(clip).execute(&mut *tx).await.map_err(db)?;
    let n=sqlx::query("UPDATE community_clips.pending_submissions SET clip_id=$3 WHERE guild_id=$1 AND operation_id=$2 AND clip_id IS NULL").bind(g).bind(operation).bind(clip).execute(&mut *tx).await.map_err(db)?.rows_affected();
    if n != 1 {
        return Err(Error::Rights);
    }
    let result = json!({"clip_id":clip,"grant_id":grant,"revision":1});
    crate::editor::emit(&mut tx,g,key,"source.upserted",json!({"provider":"upload","source_id":resolved.source_id,"broadcaster_id":null,"game_id":resolved.game_id,"created_at":resolved.created_at,"title":resolved.title,"duration_ms":duration,"width":null,"height":null,"source_uri":null,"media_ref":null})).await?;
    sqlx::query("INSERT INTO community_clips.editorial_receipts(guild_id,actor_id,idempotency_key,fingerprint,result) VALUES($1,$2,$3,$4,$5)").bind(g).bind(&subject).bind(key).bind(hash).bind(&result).execute(&mut *tx).await.map_err(db)?;
    tx.commit().await.map_err(db)?;
    Ok(result)
}

/// Only a trusted in-process MEDIA adapter may implement this port. It must
/// revalidate the current intent and signed receipt under this transaction,
/// atomically consume the exact reviewed receipt and bind it to grant/clip.
/// No user-provided "reviewed" boolean may implement this authority.
/// Trusted MEDIA facts from the scanned original and verified receipt.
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
    let intent = crate::rights::web_intent::current(&mut tx, actor, operation).await?;
    if &intent.attestation != attestation
        || intent.creator_id != creator
        || serde_json::to_value(&intent.credit).map_err(|_| Error::Invalid)?
            != serde_json::to_value(&input.credit).map_err(|_| Error::Invalid)?
        || serde_json::to_value(&intent.credit).map_err(|_| Error::Invalid)?
            != serde_json::to_value(&resolved.credit).map_err(|_| Error::Invalid)?
    {
        return Err(Error::Rights);
    }
    match &intent.source {
        crate::rights::web_intent::IntentSource::Upload { .. } if resolved.provider == "upload" => {
        }
        crate::rights::web_intent::IntentSource::Twitch { clip_id }
            if resolved.provider == "twitch"
                && resolved.source_id == *clip_id
                && resolved.source_uri.as_deref()
                    == Some(format!("https://clips.twitch.tv/{clip_id}").as_str()) => {}
        _ => return Err(Error::Rights),
    }

    attestation
        .require_current(&mut tx, g, &input.license_version)
        .await?;
    let allowed:bool=sqlx::query_scalar("SELECT EXISTS(SELECT 1 FROM community_clips.guild_settings s JOIN community_clips.license_versions l ON (s.guild_id,s.current_license_version)=(l.guild_id,l.version) WHERE s.guild_id=$1 AND s.enabled AND l.approved_at IS NOT NULL AND l.version=$2) AND NOT EXISTS(SELECT 1 FROM community_clips.erased_subjects WHERE subject_hash=community_clips.subject_hash($3) OR ($4::text IS NOT NULL AND subject_hash=community_clips.subject_hash('twitch:'||$4)))")
        .bind(g).bind(&input.license_version).bind(&subject).bind(resolved.broadcaster_id.as_ref().map(Snowflake::as_str)).fetch_one(&mut *tx).await.map_err(db)?;
    if !allowed {
        return Err(Error::Rights);
    }
    if let Some(row)=sqlx::query("SELECT fingerprint,result FROM community_clips.editorial_receipts WHERE guild_id=$1 AND actor_id=$2 AND idempotency_key=$3").bind(g).bind(&subject).bind(key).fetch_optional(&mut *tx).await.map_err(db)? {
        if row.try_get::<Vec<u8>,_>("fingerprint").map_err(db)? != hash {return Err(Error::Rights);}
        let result:Value=row.try_get("result").map_err(db)?;
        let grant:Uuid=serde_json::from_value(result.get("grant_id").cloned().ok_or(Error::Rights)?).map_err(|_|Error::Rights)?;
        crate::rights::attestation::require_grant(&mut tx,g,grant).await?;
        let clip:Uuid=serde_json::from_value(result.get("clip_id").cloned().ok_or(Error::Rights)?).map_err(|_|Error::Rights)?;
        if intent.consumed != Some((clip,grant)) {return Err(Error::Rights);}
        // Exact durable committed replay. No new media verification, upload,
        // grant, or external side effect is performed on a lost ACK.

        tx.commit().await.map_err(db)?;
        return Ok(result);
    }
    if intent.consumed.is_some() {
        return Err(Error::Rights);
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
        || resolved.duration_ms.is_some_and(|d| d != media.duration_ms)
    {
        return Err(Error::Media);
    }
    if let crate::rights::web_intent::IntentSource::Upload { bytes, sha256 } = &intent.source {
        if media.bytes != *bytes
            || media.digest != *sha256
            || resolved.source_id != media.asset.to_string()
        {
            return Err(Error::Media);
        }
    }
    let duration = i64::try_from(media.duration_ms).map_err(|_| Error::Media)?;
    let width = i32::try_from(media.width).map_err(|_| Error::Media)?;
    let height = i32::try_from(media.height).map_err(|_| Error::Media)?;
    let asset_ref = media.asset.to_string();
    crate::rights::web_intent::mark_consumed(&mut tx, actor, &intent, clip, grant).await?;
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
