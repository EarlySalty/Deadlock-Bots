//! Bridge from the single verified A archive to the B Scout recovery
//! transaction. The B adapter returns a committed, authenticated proof for
//! the exact plan. This deliberately cannot authorize general restore
//! completion: non-Scout domains still need their original-event consumers.
use super::{
    scout_journal::{ScoutEvent, SealingKeys},
    Stream, VerifiedArchive,
};
use crate::{contract::Error, store::db};
use hmac::{Hmac, Mac};
use ring::signature::{UnparsedPublicKey, ED25519};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use sqlx::{Postgres, Transaction};
use uuid::Uuid;

const PLAN_DOMAIN: &[u8] = b"ccs:restore:twitch-scout:plan:v1";
const ACK_DOMAIN: &[u8] = b"ccs:restore:twitch-scout:committed:v1";
const MAX_PLAN: usize = 64 * 1024 * 1024;

#[derive(Serialize)]
struct ReplayEvent<'a> {
    sequence: i64,
    event_id: Uuid,
    kind: &'a str,
    journal_key_version: i32,
    digest: [u8; 32],
    sealed_payload: &'a [u8],
}
#[derive(Serialize)]
struct ReplayPlan<'a> {
    restore_id: Uuid,
    backup_id: Uuid,
    start_sequence: i64,
    start_tail: [u8; 32],
    end_sequence: i64,
    end_tail: [u8; 32],
    events: Vec<ReplayEvent<'a>>,
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct CommittedProof {
    restore_id: Uuid,
    backup_id: Uuid,
    plan_sha256: [u8; 32],
    end_sequence: i64,
    end_tail: [u8; 32],
    receipt_count: i64,
}
/// Dedicated coordinator credentials from a protected recovery authority.
/// Never accept these from an HTTP request or reuse the archive HMAC key.
pub struct CoordinatorKeys {
    plan: Hmac<Sha256>,
    commit_public: [u8; 32],
}
impl CoordinatorKeys {
    pub fn new(plan: [u8; 32], commit_public: [u8; 32]) -> Result<Self, Error> {
        if plan == commit_public || plan == [0; 32] || commit_public == [0; 32] {
            return Err(Error::Forbidden);
        }
        Ok(Self {
            plan: Hmac::new_from_slice(&plan).map_err(|_| Error::Forbidden)?,
            commit_public,
        })
    }
}
fn mac(mut mac: Hmac<Sha256>, domain: &[u8], body: &[u8]) -> Hmac<Sha256> {
    mac.update(domain);
    mac.update(&(body.len() as u64).to_be_bytes());
    mac.update(body);
    mac
}
/// Cannot be constructed from arbitrary events: only a VerifiedArchive can
/// yield this exact signed plan, after decrypting and checking every envelope.
pub struct SignedScoutPlan {
    restore_id: Uuid,
    backup_id: Uuid,
    start: i64,
    end: i64,
    tail: [u8; 32],
    body: Vec<u8>,
    tag: [u8; 32],
}
impl SignedScoutPlan {
    pub fn body(&self) -> &[u8] {
        &self.body
    }
    pub fn tag(&self) -> &[u8; 32] {
        &self.tag
    }
}

impl VerifiedArchive<'_> {
    pub async fn twitch_scout_plan(
        &self,
        tx: &mut Transaction<'_, Postgres>,
        restore: Uuid,
        keys: &CoordinatorKeys,
        sealing: &SealingKeys,
    ) -> Result<SignedScoutPlan, Error> {
        if self.stream != Stream::Twitch || restore.is_nil() || self.entries.len() > 4096 {
            return Err(Error::Rights);
        }
        sqlx::query("SELECT community_clips.lock_privacy_fence()")
            .execute(&mut **tx)
            .await
            .map_err(db)?;
        self.require_bound_archive(tx, restore).await?;
        let mut events = Vec::with_capacity(self.entries.len());
        for v in &self.entries {
            let e = v.entry;
            if !matches!(sealing.open(e)?, ScoutEvent::Request { .. }) {
                return Err(Error::Rights);
            }
            events.push(ReplayEvent {
                sequence: e.sequence,
                event_id: e.event_id,
                kind: e.kind.name(),
                journal_key_version: e.key_version,
                digest: v.digest,
                sealed_payload: &e.sealed_payload,
            });
        }
        let plan = ReplayPlan {
            restore_id: restore,
            backup_id: self.backup_id,
            start_sequence: self.start,
            start_tail: self.start_tail,
            end_sequence: self.through,
            end_tail: self.end_tail,
            events,
        };
        let body = serde_json::to_vec(&plan).map_err(|_| Error::Invalid)?;
        if body.len() > MAX_PLAN {
            return Err(Error::Invalid);
        }
        let tag = mac(keys.plan.clone(), PLAN_DOMAIN, &body)
            .finalize()
            .into_bytes()
            .into();
        Ok(SignedScoutPlan {
            restore_id: restore,
            backup_id: self.backup_id,
            start: self.start,
            end: self.through,
            tail: self.end_tail,
            body,
            tag,
        })
    }

    /// Exact persisted receipts, not a count-only proof. Also binds the
    /// independently authenticated start/end and the intended recovery ID.
    pub async fn verify_persisted_scout_receipts(
        &self,
        tx: &mut Transaction<'_, Postgres>,
        restore: Uuid,
        sealing: &SealingKeys,
    ) -> Result<(), Error> {
        if self.stream != Stream::Central {
            return Err(Error::Rights);
        }
        sqlx::query("SELECT community_clips.lock_privacy_fence()")
            .execute(&mut **tx)
            .await
            .map_err(db)?;
        let bound:bool=sqlx::query_scalar("SELECT EXISTS(SELECT 1 FROM community_clips.privacy_restore_fence f JOIN community_clips.privacy_replay_batches b ON b.restore_id=f.restore_id
          WHERE f.singleton AND f.blocked AND f.restore_id=$1 AND b.stream='central'
          AND b.backup_id=$2 AND b.start_sequence=$3 AND b.start_tail=$4 AND b.end_sequence=$5 AND b.end_tail=$6)")
          .bind(restore).bind(self.backup_id).bind(self.start).bind(self.start_tail.as_slice()).bind(self.through).bind(self.end_tail.as_slice()).fetch_one(&mut **tx).await.map_err(db)?;
        if !bound {
            return Err(Error::Rights);
        }
        self.require_bound_archive(tx, restore).await?;
        let (count,highest,gaps):(i64,i64,i64)=sqlx::query_as("SELECT count(*),COALESCE(max(sequence),0),count(*) FILTER(WHERE sealed_payload IS NULL) FROM community_clips.privacy_journal_outbox")
            .fetch_one(&mut **tx).await.map_err(db)?;
        if count != highest || highest != self.through || gaps != 0 {
            return Err(Error::Rights);
        }

        let receipts:Vec<(i64,Uuid,Vec<u8>,String,String)>=sqlx::query_as("SELECT sequence,event_id,digest,kind,tenant FROM community_clips.privacy_replay_receipts WHERE restore_id=$1 AND stream='central' ORDER BY sequence")
          .bind(restore).fetch_all(&mut **tx).await.map_err(db)?;
        if receipts.len() != self.entries.len() {
            return Err(Error::Rights);
        }
        for (row, v) in receipts.iter().zip(&self.entries) {
            let e = v.entry;
            let event = sealing.open(e)?;
            let source:bool=sqlx::query_scalar("SELECT EXISTS(SELECT 1 FROM community_clips.privacy_journal_outbox WHERE sequence=$1 AND event_id=$2 AND operation_id=$3::uuid AND kind=$4 AND journal_key_version=$5 AND sealed_payload=$6 AND payload_sha256=$7 AND domain=$8 AND tenant=$9)")
             .bind(e.sequence).bind(e.event_id).bind(event.operation_id()).bind(e.kind.name()).bind(e.key_version).bind(&e.sealed_payload).bind(Sha256::digest(&e.sealed_payload).to_vec()).bind(event.domain()).bind(event.tenant()).fetch_one(&mut **tx).await.map_err(db)?;
            if !source {
                return Err(Error::Rights);
            }
            if row.0 != e.sequence
                || row.1 != e.event_id
                || row.2.as_slice() != v.digest
                || row.3 != e.kind.name()
                || row.4 != e.tenant
            {
                return Err(Error::Rights);
            }
        }
        Ok(())
    }
}
/// Explicitly Scout-scoped proof. No API accepts it to open either restore
/// fence, since the remaining domains have not yet been proven complete.
pub struct ScoutCommitProof {
    restore_id: Uuid,
    backup_id: Uuid,
    end_sequence: i64,
}
impl ScoutCommitProof {
    pub fn restore_id(&self) -> Uuid {
        self.restore_id
    }
    pub fn backup_id(&self) -> Uuid {
        self.backup_id
    }
    pub fn end_sequence(&self) -> i64 {
        self.end_sequence
    }
}
pub fn verify_twitch_commit(
    plan: &SignedScoutPlan,
    keys: &CoordinatorKeys,
    body: &[u8],
    tag: &[u8],
) -> Result<ScoutCommitProof, Error> {
    if body.len() > 4096 {
        return Err(Error::Invalid);
    }
    let mut signed = Vec::with_capacity(ACK_DOMAIN.len() + 8 + body.len());
    signed.extend(ACK_DOMAIN);
    signed.extend((body.len() as u64).to_be_bytes());
    signed.extend(body);
    UnparsedPublicKey::new(&ED25519, keys.commit_public)
        .verify(&signed, tag)
        .map_err(|_| Error::Rights)?;
    let proof: CommittedProof = serde_json::from_slice(body).map_err(|_| Error::Rights)?;
    let digest: [u8; 32] = Sha256::digest(&plan.body).into();
    if proof.restore_id != plan.restore_id
        || proof.backup_id != plan.backup_id
        || proof.plan_sha256 != digest
        || proof.end_sequence != plan.end
        || proof.end_tail != plan.tail
        || proof.receipt_count != plan.end - plan.start
    {
        return Err(Error::Rights);
    }
    Ok(ScoutCommitProof {
        restore_id: proof.restore_id,
        backup_id: proof.backup_id,
        end_sequence: proof.end_sequence,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use ring::signature::{Ed25519KeyPair, KeyPair};
    #[test]
    fn commit_proof_binds_restore_backup_plan_and_terminal_checkpoint() {
        let signer = Ed25519KeyPair::from_seed_unchecked(&[17; 32]).unwrap();
        let keys = CoordinatorKeys::new([16; 32], signer.public_key().as_ref().try_into().unwrap())
            .unwrap();
        let plan = SignedScoutPlan {
            restore_id: Uuid::new_v4(),
            backup_id: Uuid::new_v4(),
            start: 0,
            end: 1,
            tail: [7; 32],
            body: vec![1, 2, 3],
            tag: [0; 32],
        };
        let make = |count: i64| {
            let body=serde_json::to_vec(&serde_json::json!({"restore_id":plan.restore_id,"backup_id":plan.backup_id,"plan_sha256":Sha256::digest(&plan.body).to_vec(),"end_sequence":plan.end,"end_tail":plan.tail,"receipt_count":count})).unwrap();
            let mut signed = ACK_DOMAIN.to_vec();
            signed.extend((body.len() as u64).to_be_bytes());
            signed.extend(&body);
            let tag = signer.sign(&signed).as_ref().to_vec();
            (body, tag)
        };
        let (body, tag) = make(1);
        assert!(verify_twitch_commit(&plan, &keys, &body, &tag).is_ok());
        let (wrong, valid_tag) = make(0);
        assert!(verify_twitch_commit(&plan, &keys, &wrong, &valid_tag).is_err());
        assert!(verify_twitch_commit(&plan, &keys, &body, &[0; 64]).is_err());
    }
}
