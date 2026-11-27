//! Native Discord transition: the same current assent, erasure fence and
//! positive MEDIA review are required as for WEB. The old request shape
//! cannot mint a new grant. No native intake cutoff until the separately
//! verified owner/ops cutover, and already staged requests may finish safely.
use super::{CanonicalSubmission, ReviewedAsset, Submission};
use crate::{
    contract::Error,
    rights::{Actor, DEADLOCK_GAME_ID, attestation::RightsAttestation},
    store::{Store, db, valid_key},
};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use sqlx::{PgPool, Postgres, Transaction};
use uuid::Uuid;

fn actor_subject(a: &Actor) -> Result<&str, Error> {
    let id = a
        .discord_user_id
        .as_ref()
        .filter(|_| a.member)
        .ok_or(Error::Forbidden)?;
    if a.actor_id.as_str() != format!("discord:{}", id.as_str()) {
        return Err(Error::Forbidden);
    }
    Ok(a.actor_id.as_str())
}
fn valid_input(input: &Submission) -> Result<Uuid, Error> {
    if !input.rights_confirmation
        || input.source.provider != "upload"
        || input.source.source_id.is_some()
        || input.source.url.is_some()
        || !super::valid_text(&input.credit.name, 150)
        || !super::valid_text(&input.credit.platform, 32)
        || input.credit.profile_url.is_some()
    {
        return Err(Error::Rights);
    }
    input
        .source
        .upload_id
        .filter(|v| !v.is_nil())
        .ok_or(Error::Invalid)
}
fn declared(input: &Submission, att: &RightsAttestation) -> Result<Value, Error> {
    let mut v = serde_json::to_value(input).map_err(|_| Error::Invalid)?;
    v["attestation"] = serde_json::to_value(att).map_err(|_| Error::Invalid)?;
    Ok(v)
}
async fn eligible(
    tx: &mut Transaction<'_, Postgres>,
    actor: &Actor,
    channel: &str,
    att: &RightsAttestation,
) -> Result<(), Error> {
    let subject = actor_subject(actor)?;
    let guild = actor.guild_id.as_str();
    let user = actor
        .discord_user_id
        .as_ref()
        .ok_or(Error::Forbidden)?
        .as_str()
        .parse::<i64>()
        .map_err(|_| Error::Forbidden)?;
    let allowed:bool=sqlx::query_scalar("SELECT community_clips.privacy_restore_ready() AND EXISTS(
      SELECT 1 FROM community_clips.guild_settings g JOIN community_clips.discord_config d USING(guild_id)
      WHERE g.guild_id=$1 AND g.enabled AND d.submit_channel_id=$2 AND d.readonly_verified)
      AND NOT EXISTS(SELECT 1 FROM community_clips.erased_subjects WHERE subject_hash=community_clips.subject_hash($3))
      AND NOT EXISTS(SELECT 1 FROM community_clips.erasure_blocks WHERE guild_id=$1 AND subject_hash=community_clips.subject_hash($3))
      AND NOT EXISTS(SELECT 1 FROM core.user_privacy WHERE user_id=$4 AND (opted_out OR deleted_at IS NOT NULL))")
      .bind(guild).bind(channel).bind(subject).bind(user).fetch_one(&mut **tx).await.map_err(db)?;
    if !allowed {
        return Err(Error::Forbidden);
    }
    att.require_current(tx, guild, &att.license_version).await
}
/// Called from signed gateway modal only, after canonical Discord import.
/// Stage is not a grant/clip or approval and may not publish or serve preview.
pub async fn stage(
    pool: &PgPool,
    actor: &Actor,
    key: &str,
    op: Uuid,
    input: &Submission,
    channel: &str,
    att: &RightsAttestation,
) -> Result<String, Error> {
    valid_key(key)?;
    if op.is_nil() {
        return Err(Error::Invalid);
    }
    let asset = valid_input(input)?;
    let subject = actor_subject(actor)?;
    let g = actor.guild_id.as_str();
    att.validate(&input.license_version)?;
    let store = Store::new(pool.clone());
    let mut tx = store.lock(&actor.guild_id).await?;
    eligible(&mut tx, actor, channel, att).await?;
    let allowed: bool = sqlx::query_scalar("SELECT community_clips.native_intake_available($1)")
        .bind(g)
        .fetch_one(&mut *tx)
        .await
        .map_err(db)?;
    if !allowed {
        return Err(Error::Forbidden);
    }
    let value = declared(input, att)?;
    let n=sqlx::query("INSERT INTO community_clips.pending_submissions(guild_id,operation_id,actor_id,input,channel_id)
     SELECT r.guild_id,r.operation_id,$3,$4,$5 FROM community_clips.media_submission_receipts r
     WHERE r.guild_id=$1 AND r.operation_id=$2 AND r.operation_key=$6 AND r.asset_ref=$7
     AND r.actor_hash=community_clips.subject_hash($3) AND r.channel_id=$5 AND r.checksum IS NOT NULL
     AND r.duration_ms>0 AND NOT r.consumed AND r.expires_at>clock_timestamp()
     AND NOT EXISTS(SELECT 1 FROM community_clips.media_retired WHERE guild_id=r.guild_id AND asset_ref=r.asset_ref::text)
     ON CONFLICT(guild_id,operation_id) DO UPDATE SET input=EXCLUDED.input
     WHERE pending_submissions.actor_id=EXCLUDED.actor_id AND pending_submissions.input=EXCLUDED.input
     AND pending_submissions.channel_id=EXCLUDED.channel_id AND pending_submissions.clip_id IS NULL")
     .bind(g).bind(op).bind(subject).bind(value).bind(channel).bind(key).bind(asset).execute(&mut *tx).await.map_err(db)?.rows_affected();
    if n != 1 {
        return Err(Error::Rights);
    }
    tx.commit().await.map_err(db)?;
    Ok(op.to_string())
}
/// Read-only lost-response recovery: the exact staged consent and receipt must
/// still describe an active grant and clip. No new grant or effect.
pub async fn committed_status(
    pool: &PgPool,
    actor: &Actor,
    reviewer: &Actor,
    key: &str,
    op: Uuid,
    input: &Submission,
    channel: &str,
    att: &RightsAttestation,
) -> Result<Value, Error> {
    valid_key(key)?;
    let asset = valid_input(input)?;
    let subject = actor_subject(actor)?;
    let reviewer_subject = actor_subject(reviewer)?;
    let g = actor.guild_id.as_str();
    if op.is_nil() || reviewer.guild_id != actor.guild_id || subject == reviewer_subject {
        return Err(Error::Forbidden);
    }
    att.validate(&input.license_version)?;
    let stored = declared(input, att)?;
    let store = Store::new(pool.clone());
    let mut tx = store.lock(&actor.guild_id).await?;
    eligible(&mut tx, actor, channel, att).await?;
    let roles: Vec<String> = reviewer
        .roles
        .iter()
        .map(|r| r.as_str().to_owned())
        .collect();
    let permission: Option<i64> =
        sqlx::query_scalar("SELECT community_clips.web_permission_revision($1,$2,$3,'approve')")
            .bind(g)
            .bind(
                reviewer
                    .discord_user_id
                    .as_ref()
                    .ok_or(Error::Forbidden)?
                    .as_str(),
            )
            .bind(roles)
            .fetch_one(&mut *tx)
            .await
            .map_err(db)?;
    if permission.is_none() {
        return Err(Error::Forbidden);
    }
    let reviewer_erased: bool=sqlx::query_scalar("SELECT EXISTS(SELECT 1 FROM community_clips.erased_subjects WHERE subject_hash=community_clips.subject_hash($1))")
      .bind(reviewer_subject).fetch_one(&mut *tx).await.map_err(db)?;
    if reviewer_erased {
        return Err(Error::Forbidden);
    }
    let row: Option<(Value,Uuid)> = sqlx::query_as("SELECT e.result,c.grant_id FROM community_clips.pending_submissions p JOIN community_clips.media_submission_receipts r USING(guild_id,operation_id)
        JOIN community_clips.guild_clips c ON (c.guild_id,c.clip_id)=(p.guild_id,p.clip_id)
        JOIN community_clips.editorial_receipts e ON e.guild_id=p.guild_id AND e.actor_id=p.actor_id AND e.idempotency_key=r.operation_key
        WHERE p.guild_id=$1 AND p.operation_id=$2 AND p.actor_id=$3 AND p.input=$4 AND p.channel_id=$5
        AND r.operation_key=$6 AND r.asset_ref=$7 AND r.consumed AND r.review_at IS NOT NULL AND c.rights='active' AND r.actor_hash=community_clips.subject_hash($3) AND r.reviewer_hash=community_clips.subject_hash($8) AND r.channel_id=$5 AND c.provider='upload' AND c.source_id=r.asset_ref::text AND EXISTS(SELECT 1 FROM community_clips.grant_events ge JOIN community_clips.grant_attestations ga USING(guild_id,event_id) WHERE ge.guild_id=c.guild_id AND ge.grant_id=c.grant_id AND ge.kind='grant' AND ga.fingerprint=e.fingerprint) AND NOT EXISTS(SELECT 1 FROM community_clips.media_retired t WHERE t.guild_id=r.guild_id AND t.asset_ref=r.asset_ref::text)
        AND e.result->>'clip_id'=c.clip_id::text AND e.result->>'grant_id'=c.grant_id::text")
        .bind(g).bind(op).bind(subject).bind(stored).bind(channel).bind(key).bind(asset).bind(reviewer_subject).fetch_optional(&mut *tx).await.map_err(db)?;
    let (result, grant) = row.ok_or(Error::NotFound)?;
    crate::rights::attestation::require_grant(&mut tx, g, grant).await?;
    tx.commit().await.map_err(db)?;
    Ok(result)
}

/// Explicitly attested, independently reviewed native completion.
/// The host obtains fresh membership for both actors and the ReviewedAsset
/// from E's reputation-required scanned file, not from request JSON.
pub async fn finish(
    pool: &PgPool,
    actor: &Actor,
    reviewer: &Actor,
    key: &str,
    op: Uuid,
    input: &Submission,
    resolved: CanonicalSubmission,
    channel: &str,
    att: &RightsAttestation,
    media: &ReviewedAsset,
) -> Result<Value, Error> {
    valid_key(key)?;
    let asset = valid_input(input)?;
    let subject = actor_subject(actor)?;
    let reviewer_subject = actor_subject(reviewer)?;
    let g = actor.guild_id.as_str();
    if op.is_nil()
        || reviewer.guild_id != actor.guild_id
        || subject == reviewer_subject
        || resolved.provider != "upload"
        || resolved.source_id != asset.to_string()
        || resolved.broadcaster_id.is_some()
        || resolved.source_uri.is_some()
        || resolved.game_id != DEADLOCK_GAME_ID
        || !super::valid_text(&resolved.title, 500)
        || resolved.created_at > chrono::Utc::now()
        || serde_json::to_value(&resolved.credit).map_err(|_| Error::Invalid)?
            != serde_json::to_value(&input.credit).map_err(|_| Error::Invalid)?
        || media.asset != asset
        || media.bytes == 0
        || media.duration_ms == 0
        || !crate::rights::valid_native_media(Some(media.width), Some(media.height))
        || media.digest.len() != 64
        || !media
            .digest
            .bytes()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
        || resolved.duration_ms != Some(media.duration_ms)
    {
        return Err(Error::Rights);
    }
    att.validate(&input.license_version)?;
    let stored = declared(input, att)?;
    let fingerprint = Sha256::digest(
        serde_json::to_vec(&(
            op,
            channel,
            &stored,
            &media.digest,
            media.bytes,
            media.width,
            media.height,
            media.duration_ms,
        ))
        .map_err(|_| Error::Invalid)?,
    )
    .to_vec();
    let store = Store::new(pool.clone());
    let mut tx = store.lock(&actor.guild_id).await?;
    eligible(&mut tx, actor, channel, att).await?;
    let roles: Vec<String> = reviewer
        .roles
        .iter()
        .map(|r| r.as_str().to_owned())
        .collect();
    let reviewer_id = reviewer.discord_user_id.as_ref().ok_or(Error::Forbidden)?;
    let permission: Option<i64> =
        sqlx::query_scalar("SELECT community_clips.web_permission_revision($1,$2,$3,'approve')")
            .bind(g)
            .bind(reviewer_id.as_str())
            .bind(roles)
            .fetch_one(&mut *tx)
            .await
            .map_err(db)?;
    if permission.is_none() {
        return Err(Error::Forbidden);
    }
    let reviewer_erased:bool=sqlx::query_scalar("SELECT EXISTS(SELECT 1 FROM community_clips.erased_subjects WHERE subject_hash=community_clips.subject_hash($1))")
      .bind(reviewer_subject).fetch_one(&mut *tx).await.map_err(db)?;
    if reviewer_erased {
        return Err(Error::Forbidden);
    }
    // Idempotency survives a lost response; neither a stale reviewer nor
    // a withdrawn clip can authorize the replay.
    let previous: Option<(Vec<u8>, Value)> = sqlx::query_as(
        "SELECT fingerprint,result FROM community_clips.editorial_receipts
       WHERE guild_id=$1 AND actor_id=$2 AND idempotency_key=$3",
    )
    .bind(g)
    .bind(subject)
    .bind(key)
    .fetch_optional(&mut *tx)
    .await
    .map_err(db)?;
    if let Some((hash, result)) = previous {
        if hash != fingerprint {
            return Err(Error::Rights);
        }
        let grant: Uuid =
            serde_json::from_value(result["grant_id"].clone()).map_err(|_| Error::Rights)?;
        crate::rights::attestation::require_grant(&mut tx, g, grant).await?;
        let clip: Uuid =
            serde_json::from_value(result["clip_id"].clone()).map_err(|_| Error::Rights)?;
        let still_current: bool = sqlx::query_scalar("SELECT EXISTS(SELECT 1 FROM community_clips.pending_submissions p JOIN community_clips.media_submission_receipts r USING(guild_id,operation_id) JOIN community_clips.guild_clips c ON (c.guild_id,c.clip_id)=(p.guild_id,p.clip_id) WHERE p.guild_id=$1 AND p.operation_id=$2 AND p.clip_id=$3 AND p.actor_id=$4 AND r.consumed AND r.asset_ref=$5 AND c.grant_id=$6 AND c.rights='active' AND r.reviewer_hash=community_clips.subject_hash($7) AND r.actor_hash=community_clips.subject_hash($4) AND r.review_at IS NOT NULL AND r.operation_key=$8 AND r.channel_id=$9 AND p.channel_id=$9 AND c.provider='upload' AND c.source_id=r.asset_ref::text AND NOT EXISTS(SELECT 1 FROM community_clips.media_retired t WHERE t.guild_id=p.guild_id AND t.asset_ref=r.asset_ref::text))")
            .bind(g).bind(op).bind(clip).bind(subject).bind(asset).bind(grant).bind(reviewer_subject).bind(key).bind(channel).fetch_one(&mut *tx).await.map_err(db)?;
        if !still_current {
            return Err(Error::Rights);
        }
        tx.commit().await.map_err(db)?;
        return Ok(result);
    }
    let receipt:Option<chrono::DateTime<chrono::Utc>>=sqlx::query_scalar("SELECT p.created_at FROM community_clips.pending_submissions p
      JOIN community_clips.media_submission_receipts r USING(guild_id,operation_id)
      WHERE p.guild_id=$1 AND p.operation_id=$2 AND p.actor_id=$3 AND p.input=$4 AND p.channel_id=$5
      AND p.clip_id IS NULL AND r.operation_key=$6 AND r.asset_ref=$7 AND r.channel_id=$5
      AND r.actor_hash=community_clips.subject_hash($3) AND r.reviewer_hash=community_clips.subject_hash($8)
      AND r.review_at IS NOT NULL AND NOT r.consumed AND r.expires_at>clock_timestamp()
      AND r.checksum=$9 AND r.expected_bytes=$10 AND r.duration_ms=$11
      AND NOT EXISTS(SELECT 1 FROM community_clips.media_retired t WHERE t.guild_id=p.guild_id AND t.asset_ref=r.asset_ref::text)
      FOR UPDATE OF p,r")
      .bind(g).bind(op).bind(subject).bind(&stored).bind(channel).bind(key).bind(asset).bind(reviewer_subject)
      .bind(&media.digest).bind(i64::try_from(media.bytes).map_err(|_|Error::Media)?)
      .bind(i64::try_from(media.duration_ms).map_err(|_|Error::Media)?)
      .fetch_optional(&mut *tx).await.map_err(db)?;
    let created = receipt.ok_or(Error::Rights)?;
    let exists:bool=sqlx::query_scalar("SELECT EXISTS(SELECT 1 FROM community_clips.guild_clips WHERE guild_id=$1 AND provider='upload' AND source_id=$2)")
       .bind(g).bind(asset.to_string()).fetch_one(&mut *tx).await.map_err(db)?;
    if exists {
        return Err(Error::DuplicateSource);
    }
    let event = Uuid::new_v4();
    let grant = Uuid::new_v4();
    let clip = Uuid::new_v4();
    let source = asset.to_string();
    sqlx::query("INSERT INTO community_clips.grant_events(guild_id,event_id,grant_id,kind,creator_id,actor_id,mode,license_version,effective_from,revision,idempotency_key,scope_source_id)
      VALUES($1,$2,$3,'grant',$4,$4,'manual',$5,clock_timestamp(),1,$6,$7)")
      .bind(g).bind(event).bind(grant).bind(subject).bind(&input.license_version).bind(format!("submission:{key}")).bind(&source).execute(&mut *tx).await.map_err(db)?;
    att.record(&mut tx, g, event, &fingerprint).await?;
    let width = i32::try_from(media.width).map_err(|_| Error::Media)?;
    let height = i32::try_from(media.height).map_err(|_| Error::Media)?;
    let duration = i64::try_from(media.duration_ms).map_err(|_| Error::Media)?;
    sqlx::query("INSERT INTO community_clips.sources(guild_id,provider,source_id,game_id,created_at,title,duration_ms,width,height,checksum,blob_ref)
      VALUES($1,'upload',$2,$3,$4,$5,$6,$7,$8,$9,$2)")
      .bind(g).bind(&source).bind(DEADLOCK_GAME_ID).bind(created).bind(&resolved.title)
      .bind(duration).bind(width).bind(height).bind(&media.digest).execute(&mut *tx).await.map_err(db)?;
    // Preserve old native receipt trigger; it consumes r in this transaction.
    // The operational actor field is removed by the existing erasure scrub.
    sqlx::query("INSERT INTO community_clips.guild_clips(guild_id,clip_id,provider,source_id,grant_id,credit_snapshot,submission,rights,editorial,asset)
      VALUES($1,$2,'upload',$3,$4,$5,$6,'active','inbox','ready')")
      .bind(g).bind(clip).bind(&source).bind(grant).bind(serde_json::to_value(&resolved.credit).map_err(|_|Error::Invalid)?)
      .bind(json!({"rights_confirmation":true,"license_version":input.license_version,"actor_id":subject,"native_operation":op}))
      .execute(&mut *tx).await.map_err(db)?;
    let n=sqlx::query("UPDATE community_clips.pending_submissions SET clip_id=$3 WHERE guild_id=$1 AND operation_id=$2 AND clip_id IS NULL")
       .bind(g).bind(op).bind(clip).execute(&mut *tx).await.map_err(db)?.rows_affected();
    let consumed:bool=sqlx::query_scalar("SELECT consumed FROM community_clips.media_submission_receipts WHERE guild_id=$1 AND operation_id=$2")
       .bind(g).bind(op).fetch_one(&mut *tx).await.map_err(db)?;
    if n != 1 || !consumed {
        return Err(Error::Rights);
    }
    let result = json!({"clip_id":clip,"grant_id":grant,"revision":1});
    crate::editor::emit(&mut tx,g,key,"source.upserted",json!({"provider":"upload","source_id":source,"broadcaster_id":null,"game_id":DEADLOCK_GAME_ID,
      "created_at":created,"title":resolved.title,"duration_ms":duration,"width":width,"height":height,"source_uri":null,"media_ref":asset})).await?;
    sqlx::query("INSERT INTO community_clips.editorial_receipts(guild_id,actor_id,idempotency_key,fingerprint,result) VALUES($1,$2,$3,$4,$5)")
      .bind(g).bind(subject).bind(key).bind(fingerprint).bind(&result).execute(&mut *tx).await.map_err(db)?;
    tx.commit().await.map_err(db)?;
    Ok(result)
}
