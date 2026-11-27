//! Restore archive integrity and exact event-ID replay receipts. The archive
//! must be kept outside the restored database. Ciphertext is supplied by an
//! approved external sealing authority; this module never reconstructs IDs
//! from a hash and deliberately has no API that opens the restore fence.
use crate::{contract::Error, store::db};
use hmac::{Hmac, Mac};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use sqlx::{Postgres, Transaction};
use std::collections::{BTreeMap, BTreeSet};
use uuid::Uuid;

const MAX_SEALED: usize = 1024 * 1024;
#[derive(Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum Stream {
    Central,
    Twitch,
}
impl Stream {
    fn name(self) -> &'static str {
        match self {
            Self::Central => "central",
            Self::Twitch => "twitch",
        }
    }
}
#[derive(Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum Kind {
    Erase,
    Ack,
    Suppress,
    Consent,
    Revoke,
    Grant,
}
impl Kind {
    fn name(self) -> &'static str {
        match self {
            Self::Erase => "erase",
            Self::Ack => "ack",
            Self::Suppress => "suppress",
            Self::Consent => "consent",
            Self::Revoke => "revoke",
            Self::Grant => "grant",
        }
    }
}
/// Intentionally no Debug: sealed records must never be dumped into logs.
#[derive(Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Entry {
    pub sequence: i64,
    pub event_id: Uuid,
    pub stream: Stream,
    pub kind: Kind,
    pub tenant: String,
    pub previous: [u8; 32],
    pub key_version: i32,
    pub sealed_payload: Vec<u8>,
    pub tag: [u8; 32],
}
#[derive(Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Checkpoint {
    pub backup_id: Uuid,
    pub stream: Stream,
    pub through: i64,
    pub tail: [u8; 32],
    pub key_version: i32,
    pub tag: [u8; 32],
}
pub struct JournalKeys(BTreeMap<i32, [u8; 32]>);
impl JournalKeys {
    /// Separate, purpose-specific verification keyring from a protected
    /// snapshot. No default key, no reuse within versions.
    pub fn new(keys: Vec<(i32, [u8; 32])>) -> Result<Self, Error> {
        let mut result = BTreeMap::new();
        let mut values = BTreeSet::new();
        for (v, k) in keys {
            if v <= 0 || !values.insert(k) || result.insert(v, k).is_some() {
                return Err(Error::Forbidden);
            }
        }
        if result.is_empty() {
            return Err(Error::Forbidden);
        }
        Ok(Self(result))
    }
    fn mac(&self, v: i32, domain: &[u8], data: &[u8]) -> Result<Hmac<Sha256>, Error> {
        let key = self.0.get(&v).ok_or(Error::Forbidden)?;
        let mut mac = Hmac::<Sha256>::new_from_slice(key).map_err(|_| Error::Forbidden)?;
        mac.update(domain);
        mac.update(&v.to_be_bytes());
        mac.update(&(data.len() as u64).to_be_bytes());
        mac.update(data);
        Ok(mac)
    }
    fn verify_entry(&self, e: &Entry) -> Result<[u8; 32], Error> {
        if e.sequence <= 0
            || e.event_id.is_nil()
            || e.tenant.is_empty()
            || e.tenant.len() > 128
            || e.tenant.chars().any(char::is_control)
            || e.sealed_payload.is_empty()
            || e.sealed_payload.len() > MAX_SEALED
        {
            return Err(Error::Invalid);
        }
        let bytes = entry_bytes(e)?;
        self.mac(e.key_version, b"ccs:restore:entry:v1", &bytes)?
            .verify_slice(&e.tag)
            .map_err(|_| Error::Rights)?;
        let mut digest = Sha256::new();
        digest.update(b"ccs:restore:chain:v1");
        digest.update(bytes);
        digest.update(e.tag);
        Ok(digest.finalize().into())
    }
    fn verify_checkpoint(&self, c: &Checkpoint) -> Result<(), Error> {
        if c.backup_id.is_nil() || c.through < 0 || (c.through == 0 && c.tail != [0; 32]) {
            return Err(Error::Invalid);
        }
        self.mac(
            c.key_version,
            b"ccs:restore:checkpoint:v1",
            &checkpoint_bytes(c)?,
        )?
        .verify_slice(&c.tag)
        .map_err(|_| Error::Rights)
    }
}
fn entry_bytes(e: &Entry) -> Result<Vec<u8>, Error> {
    serde_json::to_vec(&(
        e.sequence,
        e.event_id,
        e.stream,
        e.kind,
        &e.tenant,
        e.previous,
        e.key_version,
        Sha256::digest(&e.sealed_payload).to_vec(),
    ))
    .map_err(|_| Error::Invalid)
}
fn checkpoint_bytes(c: &Checkpoint) -> Result<Vec<u8>, Error> {
    serde_json::to_vec(&(c.backup_id, c.stream, c.through, c.tail, c.key_version))
        .map_err(|_| Error::Invalid)
}
pub struct VerifiedEntry<'a> {
    entry: &'a Entry,
    digest: [u8; 32],
}
pub struct VerifiedArchive<'a> {
    pub backup_id: Uuid,
    pub stream: Stream,
    pub through: i64,
    start: i64,
    start_tail: [u8; 32],
    end_tail: [u8; 32],
    entries: Vec<VerifiedEntry<'a>>,
}
/// The end checkpoint must be obtained from an independent trusted archive
/// authority, NOT from the restored database. This prevents accepting a
/// self-consistent but truncated old backup as a complete replay.
pub fn verify<'a>(
    keys: &JournalKeys,
    start: &Checkpoint,
    end: &Checkpoint,
    entries: &'a [Entry],
) -> Result<VerifiedArchive<'a>, Error> {
    keys.verify_checkpoint(start)?;
    keys.verify_checkpoint(end)?;
    if start.backup_id != end.backup_id || start.stream != end.stream || start.through > end.through
    {
        return Err(Error::Rights);
    }
    let count = end
        .through
        .checked_sub(start.through)
        .and_then(|n| usize::try_from(n).ok())
        .ok_or(Error::Invalid)?;
    if entries.len() != count {
        return Err(Error::Rights);
    }
    let mut previous = start.tail;
    let mut seen = BTreeSet::new();
    let mut result = Vec::with_capacity(entries.len());
    for (index, e) in entries.iter().enumerate() {
        let seq = start
            .through
            .checked_add(i64::try_from(index).map_err(|_| Error::Invalid)?)
            .and_then(|n| n.checked_add(1))
            .ok_or(Error::Invalid)?;
        if e.sequence != seq
            || e.stream != start.stream
            || e.previous != previous
            || !seen.insert(e.event_id)
        {
            return Err(Error::Rights);
        }
        previous = keys.verify_entry(e)?;
        result.push(VerifiedEntry {
            entry: e,
            digest: previous,
        });
    }
    if previous != end.tail {
        return Err(Error::Rights);
    }
    Ok(VerifiedArchive {
        backup_id: start.backup_id,
        stream: start.stream,
        through: end.through,
        start: start.through,
        start_tail: start.tail,
        end_tail: end.tail,
        entries: result,
    })
}
/// Trusted replay consumer must decrypt and apply original event IDs with
/// current domain invariants. The original transaction and receipt commit
/// together. Do not acknowledge merely receiving or decrypting ciphertext.
#[async_trait::async_trait]
pub trait ReplayConsumer: Send + Sync {
    fn stream(&self) -> Stream;
    async fn apply_original(
        &self,
        tx: &mut Transaction<'_, Postgres>,
        entry: &Entry,
    ) -> Result<(), Error>;
}
impl VerifiedArchive<'_> {
    /// Restore remains blocked; each event's mutation and exact receipt are
    /// atomically committed by the caller. The caller must supply a consumer
    /// for this archive's stream, not replay a Twitch event into Central.
    pub async fn replay(
        &self,
        tx: &mut Transaction<'_, Postgres>,
        restore: Uuid,
        consumer: &dyn ReplayConsumer,
    ) -> Result<(), Error> {
        sqlx::query("SELECT community_clips.lock_privacy_fence()")
            .execute(&mut **tx)
            .await
            .map_err(db)?;
        let allowed:bool=sqlx::query_scalar("SELECT EXISTS(SELECT 1 FROM community_clips.privacy_restore_fence WHERE singleton AND blocked AND restore_id=$1)")
            .bind(restore).fetch_one(&mut **tx).await.map_err(db)?;
        if !allowed || consumer.stream() != self.stream {
            return Err(Error::Forbidden);
        }
        sqlx::query("INSERT INTO community_clips.privacy_replay_batches(restore_id,stream,backup_id,start_sequence,start_tail,end_sequence,end_tail)
            VALUES($1,$2,$3,$4,$5,$6,$7) ON CONFLICT(restore_id,stream) DO NOTHING")
            .bind(restore).bind(self.stream.name()).bind(self.backup_id).bind(self.start).bind(self.start_tail.as_slice())
            .bind(self.through).bind(self.end_tail.as_slice()).execute(&mut **tx).await.map_err(db)?;
        let matched:bool=sqlx::query_scalar("SELECT EXISTS(SELECT 1 FROM community_clips.privacy_replay_batches
            WHERE restore_id=$1 AND stream=$2 AND backup_id=$3 AND start_sequence=$4 AND start_tail=$5 AND end_sequence=$6 AND end_tail=$7)")
            .bind(restore).bind(self.stream.name()).bind(self.backup_id).bind(self.start).bind(self.start_tail.as_slice())
            .bind(self.through).bind(self.end_tail.as_slice()).fetch_one(&mut **tx).await.map_err(db)?;
        if !matched {
            return Err(Error::Rights);
        }
        for v in &self.entries {
            let e = v.entry;
            let existing:Option<(i64,Uuid,Vec<u8>,String,String)>=sqlx::query_as(
               "SELECT sequence,event_id,digest,kind,tenant FROM community_clips.privacy_replay_receipts
                WHERE restore_id=$1 AND stream=$2 AND (sequence=$3 OR event_id=$4)")
               .bind(restore).bind(e.stream.name()).bind(e.sequence).bind(e.event_id)
               .fetch_optional(&mut **tx).await.map_err(db)?;
            if let Some((seq, id, digest, kind, tenant)) = existing {
                if seq != e.sequence
                    || id != e.event_id
                    || digest != v.digest
                    || kind != e.kind.name()
                    || tenant != e.tenant
                {
                    return Err(Error::Rights);
                }
                continue;
            }
            consumer.apply_original(tx, e).await?;
            sqlx::query("INSERT INTO community_clips.privacy_replay_receipts(restore_id,stream,sequence,event_id,digest,kind,tenant)
              VALUES($1,$2,$3,$4,$5,$6,$7)")
              .bind(restore).bind(e.stream.name()).bind(e.sequence).bind(e.event_id).bind(v.digest.as_slice())
              .bind(e.kind.name()).bind(&e.tenant).execute(&mut **tx).await.map_err(db)?;
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn keys() -> JournalKeys {
        JournalKeys::new(vec![(1, [7; 32]), (2, [8; 32])]).unwrap()
    }
    fn checkpoint(k: &JournalKeys, backup: Uuid, n: i64, tail: [u8; 32]) -> Checkpoint {
        let mut c = Checkpoint {
            backup_id: backup,
            stream: Stream::Central,
            through: n,
            tail,
            key_version: 2,
            tag: [0; 32],
        };
        c.tag = k
            .mac(
                2,
                b"ccs:restore:checkpoint:v1",
                &checkpoint_bytes(&c).unwrap(),
            )
            .unwrap()
            .finalize()
            .into_bytes()
            .into();
        c
    }
    fn entry(k: &JournalKeys, n: i64, prev: [u8; 32]) -> Entry {
        let mut e = Entry {
            sequence: n,
            event_id: Uuid::new_v4(),
            stream: Stream::Central,
            kind: Kind::Erase,
            tenant: "fixture".into(),
            previous: prev,
            key_version: 1,
            sealed_payload: vec![4, 5, 6],
            tag: [0; 32],
        };
        e.tag = k
            .mac(1, b"ccs:restore:entry:v1", &entry_bytes(&e).unwrap())
            .unwrap()
            .finalize()
            .into_bytes()
            .into();
        e
    }
    #[test]
    fn verifies_external_tail_and_rejects_tamper_gap_truncation_duplicate() {
        let k = keys();
        let backup = Uuid::new_v4();
        let start = checkpoint(&k, backup, 0, [0; 32]);
        let e = entry(&k, 1, [0; 32]);
        let tail = k.verify_entry(&e).unwrap();
        let next = entry(&k, 2, tail);
        let end = checkpoint(&k, backup, 2, k.verify_entry(&next).unwrap());
        let entries = vec![e, next];
        assert!(verify(&k, &start, &end, &entries).is_ok());
        assert!(verify(&k, &start, &end, &entries[..1]).is_err());
        let mut bad = entries.clone();
        bad[0].sealed_payload[0] ^= 1;
        assert!(verify(&k, &start, &end, &bad).is_err());
        let mut bad = entries.clone();
        bad[1].event_id = bad[0].event_id;
        assert!(verify(&k, &start, &end, &bad).is_err());
        let mut bad = entries.clone();
        bad[1].sequence = 3;
        assert!(verify(&k, &start, &end, &bad).is_err());
        assert!(
            verify(
                &JournalKeys::new(vec![(2, [8; 32])]).unwrap(),
                &start,
                &end,
                &entries
            )
            .is_err()
        );
    }
}
