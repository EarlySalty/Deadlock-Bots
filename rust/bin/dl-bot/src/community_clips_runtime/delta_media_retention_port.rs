//! Compose current Privacy policy with the MEDIA executor; no independent TTL.
use super::{a, e};
use a::rights::retention::{self, DataKind, Decision, Disposition, Facts, Policy, RightsState};
use chrono::{DateTime, Utc};
use sqlx::{Postgres, Transaction};
use uuid::Uuid;
pub(super) struct RetentionPort {
    pub orphan_ttl: u64,
}
fn contract(err: a::contract::Error) -> e::Error {
    match err {
        a::contract::Error::NotFound => e::Error::NotFound,
        a::contract::Error::Forbidden | a::contract::Error::Rights => e::Error::Forbidden,
        _ => e::Error::Storage,
    }
}
fn aggregate(
    guild: &str,
    asset: Uuid,
    decisions: &[Decision],
) -> e::Result<e::pg::RetentionDecision> {
    let first = decisions.first().ok_or(e::Error::NotFound)?;
    if first.policy_revision <= 0
        || decisions
            .iter()
            .any(|d| d.policy_revision != first.policy_revision || d.subject_revision <= 0)
    {
        return Err(e::Error::Forbidden);
    }
    let due = decisions
        .iter()
        .filter_map(|d| d.deadline)
        .map(|d| d.timestamp())
        .max()
        .unwrap_or(0);
    Ok(e::pg::RetentionDecision {
        guild: guild.into(),
        asset,
        revision: u64::try_from(first.policy_revision).map_err(|_| e::Error::Invalid)?,
        due_epoch: u64::try_from(due).map_err(|_| e::Error::Invalid)?,
        delete: decisions
            .iter()
            .all(|d| d.disposition == Disposition::Due && d.deadline.is_some()),
        hold: decisions
            .iter()
            .any(|d| d.disposition == Disposition::RetainLegalHold),
        active_project: decisions
            .iter()
            .any(|d| d.disposition == Disposition::RetainActiveProject),
        pending_ack: decisions
            .iter()
            .any(|d| d.disposition == Disposition::RetainPendingAck),
    })
}
// Explicitly approved parameters attached to the active PRIVACY policy.
async fn parameters(tx: &mut Transaction<'_, Postgres>) -> e::Result<(i64, Option<i64>, bool)> {
    sqlx::query_as("SELECT p.revision,m.unaccepted_grace_seconds,coalesce(m.thumbnail_from_public,false) FROM community_clips.retention_policies p LEFT JOIN community_clips.media_retention_parameters m ON m.policy_revision=p.revision AND m.approved_at<=clock_timestamp() WHERE p.active AND p.approved_at<=clock_timestamp()")
        .fetch_optional(&mut **tx).await.map_err(|_|e::Error::Storage)?.ok_or(e::Error::Forbidden)
}
async fn unaccepted(
    tx: &mut Transaction<'_, Postgres>,
    guild: &str,
    item: &e::store::LocalRef,
    now: DateTime<Utc>,
    orphan_ttl: u64,
) -> e::Result<e::pg::RetentionDecision> {
    Policy::load(tx).await.map_err(contract)?;
    let (revision, grace, _) = parameters(tx).await?;
    let grace = u64::try_from(grace.ok_or(e::Error::Forbidden)?)
        .map_err(|_| e::Error::Storage)?
        .max(orphan_ttl);
    let asset = item.asset.to_string();
    // NotFound from the normal policy is not by itself proof of an orphan.
    // Check every authoritative accepted/in-flight attachment, including the
    // pre-receipt window and current project, without trusting local actors.
    let linked:bool=sqlx::query_scalar("SELECT
        EXISTS(SELECT 1 FROM community_clips.sources s WHERE s.guild_id=$1 AND (s.blob_ref=$2 OR (s.provider='upload' AND s.source_id=$2))) OR
        EXISTS(SELECT 1 FROM community_clips.guild_clips c WHERE c.guild_id=$1 AND c.clip_id=$3) OR
        EXISTS(SELECT 1 FROM community_clips.verified_uploads u WHERE u.guild_id=$1 AND u.asset_ref=$2) OR
        EXISTS(SELECT 1 FROM community_clips.publication_intents i WHERE i.guild_id=$1 AND EXISTS(SELECT 1 FROM jsonb_array_elements(i.manifest->'items') m WHERE m->>'asset_ref'=$2)) OR
        EXISTS(SELECT 1 FROM community_clips.projects p WHERE p.guild_id=$1 AND p.project_id=$3 AND p.state NOT IN ('published','blocked')) OR
        EXISTS(SELECT 1 FROM community_clips.web_media_receipts w WHERE w.guild_id=$1 AND (w.operation_id=$3 OR w.asset_ref=$4) AND (w.consumed_at IS NOT NULL OR w.expires_epoch>floor(extract(epoch FROM clock_timestamp()))::bigint)) OR
        EXISTS(SELECT 1 FROM community_clips.submission_intents w WHERE w.guild_id=$1 AND (w.operation_id=$3 OR w.upload_id=$4) AND (w.consumed_at IS NOT NULL OR (w.cancelled_at IS NULL AND w.expires_epoch>floor(extract(epoch FROM clock_timestamp()))::bigint))) OR
        EXISTS(SELECT 1 FROM community_clips.media_submission_receipts r WHERE r.guild_id=$1 AND (r.operation_id=$3 OR r.asset_ref=$4) AND (r.consumed OR r.expires_at>clock_timestamp()))")
        .bind(guild).bind(&asset).bind(item.resource).bind(item.asset).fetch_one(&mut **tx).await.map_err(|_|e::Error::Storage)?;
    if linked {
        return Err(e::Error::Forbidden);
    }
    let last_expiry:Option<i64>=sqlx::query_scalar("SELECT max(t) FROM (SELECT expires_epoch AS t FROM community_clips.submission_intents WHERE guild_id=$1 AND (operation_id=$2 OR upload_id=$3) UNION ALL SELECT expires_epoch FROM community_clips.web_media_receipts WHERE guild_id=$1 AND (operation_id=$2 OR asset_ref=$3) UNION ALL SELECT floor(extract(epoch FROM expires_at))::bigint FROM community_clips.media_submission_receipts WHERE guild_id=$1 AND (operation_id=$2 OR asset_ref=$3)) dates")
        .bind(guild).bind(item.resource).bind(item.asset).fetch_one(&mut **tx).await.map_err(|_|e::Error::Storage)?;
    let anchor = item
        .created
        .max(u64::try_from(last_expiry.unwrap_or(0)).map_err(|_| e::Error::Storage)?);
    let due = anchor.checked_add(grace).ok_or(e::Error::Invalid)?;
    let at = u64::try_from(now.timestamp()).map_err(|_| e::Error::Storage)?;
    Ok(e::pg::RetentionDecision {
        guild: guild.into(),
        asset: item.asset,
        revision: u64::try_from(revision).map_err(|_| e::Error::Storage)?,
        due_epoch: due,
        delete: due <= at,
        hold: false,
        active_project: false,
        pending_ack: false,
    })
}
// A final/thumbnail may be used by several publications. Use real rights
// and public observations for every frozen reference, not a local access time.
#[derive(sqlx::FromRow)]
struct FinalRef {
    generation: i64,
    public_at: Option<DateTime<Utc>>,
    revoked: bool,
    unknown: bool,
    pending: bool,
}
async fn final_refs(
    tx: &mut Transaction<'_, Postgres>,
    guild: &str,
    asset: &str,
    now: DateTime<Utc>,
    kind: e::Kind,
) -> e::Result<Vec<Decision>> {
    let policy = Policy::load(tx).await.map_err(contract)?;
    let (_, _, thumbnail) = parameters(tx).await?;
    if kind == e::Kind::Thumbnail && !thumbnail {
        return Err(e::Error::Forbidden);
    }
    let rows:Vec<FinalRef>=sqlx::query_as("SELECT p.lease_generation AS generation,
        (SELECT max(m.confirmed_at) FROM community_clips.media_public_refs m WHERE m.guild_id=p.guild_id AND m.publication_id=p.publication_id AND m.asset_ref=$2) AS public_at,
        EXISTS(SELECT 1 FROM community_clips.publication_items x JOIN community_clips.guild_clips c USING(guild_id,clip_id,grant_id) JOIN community_clips.effective_grants g USING(guild_id,grant_id) WHERE x.guild_id=p.guild_id AND x.publication_id=p.publication_id AND (c.rights='revoked' OR g.status='revoked')) AS revoked,
        NOT EXISTS(SELECT 1 FROM community_clips.publication_items x WHERE x.guild_id=p.guild_id AND x.publication_id=p.publication_id)
        OR EXISTS(SELECT 1 FROM community_clips.publication_items x LEFT JOIN community_clips.guild_clips c USING(guild_id,clip_id,grant_id) LEFT JOIN community_clips.effective_grants g USING(guild_id,grant_id) WHERE x.guild_id=p.guild_id AND x.publication_id=p.publication_id AND (c.rights IS NULL OR g.status IS NULL OR c.rights NOT IN ('active','revoked') OR g.status NOT IN ('active','revoked') OR (c.rights='active' AND g.status='active' AND NOT community_clips.grant_attestation_ok(x.guild_id,x.grant_id)))) AS unknown,
        EXISTS(SELECT 1 FROM community_clips.privacy_deliveries d WHERE d.guild_id=p.guild_id AND d.acked_at IS NULL) AS pending
        FROM community_clips.publications p JOIN community_clips.publication_intents i USING(guild_id,publication_id)
        WHERE p.guild_id=$1 AND EXISTS(SELECT 1 FROM community_clips.verified_uploads u WHERE u.guild_id=i.guild_id AND u.asset_ref=$2 AND ((u.kind='final_video' AND u.upload_id=i.upload_id) OR (u.kind='thumbnail' AND u.upload_id=i.thumbnail_upload_id))) ORDER BY p.publication_id")
        .bind(guild).bind(asset).fetch_all(&mut **tx).await.map_err(|_|e::Error::Storage)?;
    if rows.is_empty() {
        return Err(e::Error::NotFound);
    }
    Ok(rows
        .into_iter()
        .map(|r| {
            policy.decide(
                &Facts {
                    kind: DataKind::FinalVideo,
                    subject_revision: r.generation,
                    rights: if r.unknown {
                        RightsState::Unknown
                    } else if r.revoked {
                        RightsState::Revoked
                    } else {
                        RightsState::Valid
                    },
                    anchor: r.public_at,
                    publication_still_public: false,
                    active_need: None,
                    hold: None,
                    pending_ack: r.pending,
                    explicit_purpose_consent: false,
                },
                now,
            )
        })
        .collect())
}
#[async_trait::async_trait]
impl e::pg::RetentionPolicy for RetentionPort {
    async fn decision(
        &self,
        tx: &mut Transaction<'_, Postgres>,
        item: &e::store::LocalRef,
        guild: &str,
    ) -> e::Result<e::pg::RetentionDecision> {
        let ready: bool = sqlx::query_scalar("SELECT community_clips.privacy_restore_ready()")
            .fetch_one(&mut **tx).await.map_err(|_|e::Error::Storage)?;
        if !ready { return Err(e::Error::Forbidden); }
        let now: DateTime<Utc> = sqlx::query_scalar("SELECT clock_timestamp()")
            .fetch_one(&mut **tx)
            .await
            .map_err(|_| e::Error::Storage)?;
        let asset = item.asset.to_string();
        let decisions = match item.kind {
            e::Kind::Original => retention::original_decisions(tx, guild, &asset, now)
                .await
                .map_err(contract),
            e::Kind::FinalVideo | e::Kind::Thumbnail => {
                final_refs(tx, guild, &asset, now, item.kind).await
            }
        };
        match decisions {
            Ok(ds) => aggregate(guild, item.asset, &ds),
            Err(e::Error::NotFound) => unaccepted(tx, guild, item, now, self.orphan_ttl).await,
            Err(e) => Err(e),
        }
    }
}
