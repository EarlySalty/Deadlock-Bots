//! Compose current Privacy policy with the MEDIA executor; no independent TTL.
use super::{a, e};
use a::rights::retention::{self, DataKind, Decision, Disposition};
use chrono::{DateTime, Utc};
use sqlx::{Postgres, Transaction};
use uuid::Uuid;
pub(super) struct RetentionPort;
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
#[async_trait::async_trait]
impl e::pg::RetentionPolicy for RetentionPort {
    async fn decision(
        &self,
        tx: &mut Transaction<'_, Postgres>,
        item: &e::store::LocalRef,
        guild: &str,
    ) -> e::Result<e::pg::RetentionDecision> {
        let now: DateTime<Utc> = sqlx::query_scalar("SELECT clock_timestamp()")
            .fetch_one(&mut **tx)
            .await
            .map_err(|_| e::Error::Storage)?;
        let asset = item.asset.to_string();
        let decisions = match item.kind {
            e::Kind::Original => retention::original_decisions(tx, guild, &asset, now)
                .await
                .map_err(contract)?,
            e::Kind::FinalVideo => {
                let uploads:Vec<Uuid>=sqlx::query_scalar("SELECT upload_id FROM community_clips.verified_uploads WHERE guild_id=$1 AND asset_ref=$2 AND kind='final_video' ORDER BY upload_id")
                    .bind(guild).bind(&asset).fetch_all(&mut **tx).await.map_err(|_|e::Error::Storage)?;
                let mut ds = Vec::new();
                for id in uploads {
                    ds.push(
                        retention::object_decision(tx, guild, DataKind::FinalVideo, id, now)
                            .await
                            .map_err(contract)?,
                    );
                }
                ds
            }
            // No independently approved thumbnail TTL in the current Privacy
            // evaluator. Do not infer it from final video or original media.
            e::Kind::Thumbnail => return Err(e::Error::Forbidden),
        };
        aggregate(guild, item.asset, &decisions)
    }
}
