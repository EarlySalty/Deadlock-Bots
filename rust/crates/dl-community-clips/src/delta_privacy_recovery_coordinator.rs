use super::{
    scout_journal::{self, SealingKeys},
    twitch_recovery::{self, CoordinatorKeys, ScoutCommitProof, SignedScoutPlan},
    verify, Checkpoint, FileJournal, JournalKeys, ReplayConsumer, Stream,
};
use crate::{contract::Error, store::db};
use sqlx::PgPool;
use uuid::Uuid;

pub async fn archive_committed_prefix(
    source: &PgPool,
    journal: &FileJournal<'_>,
    sealing: &SealingKeys,
    limit: i64,
) -> Result<usize, Error> {
    let mut tx = source.begin().await.map_err(db)?;
    sqlx::query("SET TRANSACTION ISOLATION LEVEL REPEATABLE READ READ ONLY")
        .execute(&mut *tx)
        .await
        .map_err(db)?;
    let appended = scout_journal::drain(&mut tx, journal, sealing, limit).await?;
    tx.commit().await.map_err(db)?;
    Ok(appended)
}

#[async_trait::async_trait]
pub trait TwitchRecoveryTransport: Send + Sync {
    async fn apply_signed_plan(&self, body: &[u8], tag: &[u8])
        -> Result<(Vec<u8>, Vec<u8>), Error>;
}

pub struct SupportedDomainProof {
    pub restore_id: Uuid,
    pub central_backup_id: Uuid,
    pub central_through: i64,
    pub twitch: ScoutCommitProof,
}

pub struct RecoveryInputs<'a> {
    pub restore_id: Uuid,
    pub central: &'a FileJournal<'a>,
    pub central_end: &'a Checkpoint,
    pub twitch: &'a FileJournal<'a>,
    pub twitch_end: &'a Checkpoint,
    pub journal_keys: &'a JournalKeys,
    pub central_sealing: &'a SealingKeys,
    pub twitch_sealing: &'a SealingKeys,
    pub coordinator_keys: &'a CoordinatorKeys,
}

pub async fn replay_supported_domains(
    central_db: &PgPool,
    input: &RecoveryInputs<'_>,
    central_consumer: &dyn ReplayConsumer,
    transport: &dyn TwitchRecoveryTransport,
) -> Result<SupportedDomainProof, Error> {
    if input.restore_id.is_nil()
        || input.central.start.stream != Stream::Central
        || input.twitch.start.stream != Stream::Twitch
        || input.central.directory == input.twitch.directory
        || central_consumer.stream() != Stream::Central
    {
        return Err(Error::Invalid);
    }
    input.central.observed_tail()?;
    input.twitch.observed_tail()?;
    let central_entries = input.central.entries()?;
    let twitch_entries = input.twitch.entries()?;
    let central = verify(
        input.journal_keys,
        &input.central.start,
        input.central_end,
        &central_entries,
    )?;
    let twitch = verify(
        input.journal_keys,
        &input.twitch.start,
        input.twitch_end,
        &twitch_entries,
    )?;

    for entry in &central_entries {
        input.central_sealing.open(entry)?;
    }
    for entry in &twitch_entries {
        input.twitch_sealing.open(entry)?;
    }

    let plan: SignedScoutPlan = {
        let mut tx = central_db.begin().await.map_err(db)?;
        sqlx::query("SELECT community_clips.lock_privacy_fence()")
            .execute(&mut *tx)
            .await
            .map_err(db)?;
        central
            .require_bound_archive(&mut tx, input.restore_id)
            .await?;
        twitch
            .require_bound_archive(&mut tx, input.restore_id)
            .await?;
        let plan = twitch
            .twitch_scout_plan(
                &mut tx,
                input.restore_id,
                input.coordinator_keys,
                input.twitch_sealing,
            )
            .await?;
        central
            .replay(&mut tx, input.restore_id, central_consumer)
            .await?;
        central
            .verify_persisted_scout_receipts(&mut tx, input.restore_id, input.central_sealing)
            .await?;
        tx.commit().await.map_err(db)?;
        plan
    };

    let (body, signature) = transport.apply_signed_plan(plan.body(), plan.tag()).await?;
    let twitch_proof =
        twitch_recovery::verify_twitch_commit(&plan, input.coordinator_keys, &body, &signature)?;

    let mut tx = central_db.begin().await.map_err(db)?;
    sqlx::query("SELECT community_clips.lock_privacy_fence()")
        .execute(&mut *tx)
        .await
        .map_err(db)?;
    twitch
        .require_bound_archive(&mut tx, input.restore_id)
        .await?;
    central
        .verify_persisted_scout_receipts(&mut tx, input.restore_id, input.central_sealing)
        .await?;
    if twitch_proof.restore_id() != input.restore_id
        || twitch_proof.backup_id() != twitch.backup_id
        || twitch_proof.end_sequence() != twitch.through
    {
        return Err(Error::Rights);
    }
    tx.commit().await.map_err(db)?;
    Ok(SupportedDomainProof {
        restore_id: input.restore_id,
        central_backup_id: central.backup_id,
        central_through: central.through,
        twitch: twitch_proof,
    })
}
