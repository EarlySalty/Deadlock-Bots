//! Restore archive integrity and exact event-ID replay receipts. The archive
//! must be kept outside the restored database. Ciphertext is supplied by an
//! approved external sealing authority; this module never reconstructs IDs
//! from a hash and deliberately has no API that opens the restore fence.
use crate::{contract::Error, store::db};
use hmac::{Hmac, Mac};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use sqlx::{Acquire, Postgres, Transaction};
use std::{
    collections::{BTreeMap, BTreeSet},
    fs::{self, File, OpenOptions},
    io::{Read, Write},
    os::unix::fs::{MetadataExt, OpenOptionsExt, PermissionsExt},
    path::{Path, PathBuf},
};
use uuid::Uuid;

#[path = "delta_privacy_recovery_coordinator.rs"]
pub mod coordinator;
#[path = "delta_privacy_scout_journal.rs"]
pub mod scout_journal;
#[path = "delta_privacy_twitch_recovery.rs"]
pub mod twitch_recovery;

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
            if v <= 0 || k == [0; 32] || !values.insert(k) || result.insert(v, k).is_some() {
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
/// A concrete, append-only archive segment outside the live/restore database.
/// The private directory must be provisioned independently of database backups.
/// The authenticated starting checkpoint fixes the backup and stream; the
/// terminal checkpoint still comes from the independent recovery authority.
/// This stores only already-sealed envelopes, not plaintext or key material.
pub struct FileJournal<'a> {
    directory: PathBuf,
    keys: &'a JournalKeys,
    start: Checkpoint,
}

const MAX_SEGMENT_ENTRIES: usize = 4096;
const MAX_SEGMENT_BYTES: u64 = 64 * 1024 * 1024;
// JSON's u8 array encoding is at most four bytes per ciphertext byte.
const MAX_RECORD_BYTES: u64 = (4 * MAX_SEALED + 4096) as u64;

fn read_record<T: serde::de::DeserializeOwned>(path: &Path) -> Result<T, Error> {
    let before = fs::symlink_metadata(path).map_err(|_| Error::Storage)?;
    if !before.is_file()
        || before.permissions().mode() & 0o077 != 0
        || before.len() > MAX_RECORD_BYTES
    {
        return Err(Error::Rights);
    }
    // Publication uses hard_link followed by unlink. After a crash the
    // authenticated published inode may still have its private temporary
    // alias. Accept exactly that case, not arbitrary external links.
    if before.nlink() != 1 {
        let mut aliases = 0;
        for item in
            fs::read_dir(path.parent().ok_or(Error::Invalid)?).map_err(|_| Error::Storage)?
        {
            let item = item.map_err(|_| Error::Storage)?;
            let name = item.file_name();
            let valid = name
                .to_str()
                .and_then(|n| n.strip_prefix(".pending-"))
                .is_some_and(|id| Uuid::parse_str(id).is_ok());
            if valid {
                let m = fs::symlink_metadata(item.path()).map_err(|_| Error::Storage)?;
                if m.is_file() && (m.dev(), m.ino()) == (before.dev(), before.ino()) {
                    aliases += 1;
                }
            }
        }
        if before.nlink() != 2 || aliases != 1 {
            return Err(Error::Rights);
        }
    }
    let file = File::open(path).map_err(|_| Error::Storage)?;
    let after = file.metadata().map_err(|_| Error::Storage)?;
    if (before.dev(), before.ino()) != (after.dev(), after.ino()) {
        return Err(Error::Rights);
    }
    let mut bytes = Vec::new();
    file.take(MAX_RECORD_BYTES + 1)
        .read_to_end(&mut bytes)
        .map_err(|_| Error::Storage)?;
    if bytes.len() as u64 > MAX_RECORD_BYTES {
        return Err(Error::Rights);
    }
    serde_json::from_slice(&bytes).map_err(|_| Error::Rights)
}

/// Publish an immutable record without replacing an existing sequence.
/// Fsync the temporary file, then the directory after publication. The caller
/// can safely retry the identical event after an uncertain storage result.
/// Only our own temporary file is removed; no backup object is overwritten.
fn publish_record<T: Serialize>(dir: &Path, name: &str, record: &T) -> Result<(), Error> {
    let bytes = serde_json::to_vec(record).map_err(|_| Error::Invalid)?;
    if bytes.len() as u64 > MAX_RECORD_BYTES {
        return Err(Error::Invalid);
    }
    let temporary = dir.join(format!(".pending-{}", Uuid::new_v4()));
    let mut file = OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o600)
        .open(&temporary)
        .map_err(|_| Error::Storage)?;
    let result = (|| {
        file.write_all(&bytes).map_err(|_| Error::Storage)?;
        file.sync_all().map_err(|_| Error::Storage)?;
        match fs::hard_link(&temporary, dir.join(name)) {
            Ok(()) => {}
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => return Err(Error::Rights),
            Err(_) => return Err(Error::Storage),
        }
        fs::remove_file(&temporary).map_err(|_| Error::Storage)?;
        File::open(dir)
            .and_then(|d| d.sync_all())
            .map_err(|_| Error::Storage)
    })();
    if result.is_err() {
        let _ = fs::remove_file(&temporary);
    }
    result
}

impl<'a> FileJournal<'a> {
    /// The supplied directory is an operator-owned private archive segment,
    /// not a path derived from request data. No directory is created here.
    /// The caller must provide the independently authenticated start.
    pub fn open(
        directory: &Path,
        keys: &'a JournalKeys,
        start: &Checkpoint,
    ) -> Result<Self, Error> {
        keys.verify_checkpoint(start)?;
        let meta = fs::symlink_metadata(directory).map_err(|_| Error::Storage)?;
        if !meta.is_dir() || meta.permissions().mode() & 0o077 != 0 {
            return Err(Error::Forbidden);
        }
        let directory = directory.canonicalize().map_err(|_| Error::Storage)?;
        let anchor_path = directory.join("start.json");
        if !anchor_path.exists() {
            // An existing nonempty segment without its anchor is ambiguous;
            // never bless surviving entries with a newly selected start.
            if fs::read_dir(&directory)
                .map_err(|_| Error::Storage)?
                .next()
                .is_some()
            {
                return Err(Error::Rights);
            }
            publish_record(&directory, "start.json", start)?;
        }
        let anchor: Checkpoint = read_record(&anchor_path)?;
        keys.verify_checkpoint(&anchor)?;
        if checkpoint_bytes(&anchor)? != checkpoint_bytes(start)? || anchor.tag != start.tag {
            return Err(Error::Rights);
        }
        let journal = Self {
            directory,
            keys,
            start: start.clone(),
        };
        journal.entries()?;
        Ok(journal)
    }

    fn entry_name(sequence: i64) -> String {
        format!("{sequence:020}.json")
    }

    /// Recover actual persisted records, validating sequence, authenticated
    /// payload, stream and predecessor. No truncation, repair, or skipping
    /// of a missing record. The bounded segment must rotate at its limit.
    pub fn entries(&self) -> Result<Vec<Entry>, Error> {
        let mut sequences = BTreeSet::new();
        let mut total_bytes = 0u64;
        for item in fs::read_dir(&self.directory).map_err(|_| Error::Storage)? {
            let item = item.map_err(|_| Error::Storage)?;
            let name = item.file_name().into_string().map_err(|_| Error::Rights)?;
            if name == "start.json" {
                continue;
            }
            // A crash may leave an unpublished temporary ciphertext. It
            // cannot authorize replay or a new sequence; retain for review.
            if let Some(id) = name.strip_prefix(".pending-") {
                if Uuid::parse_str(id).is_ok() {
                    continue;
                }
            }
            let meta = fs::symlink_metadata(item.path()).map_err(|_| Error::Storage)?;
            total_bytes = total_bytes.checked_add(meta.len()).ok_or(Error::Invalid)?;
            if !meta.is_file() || total_bytes > MAX_SEGMENT_BYTES {
                return Err(Error::Rights);
            }
            let sequence: i64 = name
                .strip_suffix(".json")
                .and_then(|n| n.parse().ok())
                .ok_or(Error::Rights)?;
            if name != Self::entry_name(sequence)
                || sequence <= self.start.through
                || !sequences.insert(sequence)
                || sequences.len() > MAX_SEGMENT_ENTRIES
            {
                return Err(Error::Rights);
            }
        }
        let mut entries = Vec::with_capacity(sequences.len());
        let mut prior = self.start.tail;
        let mut sequence = self.start.through;
        let mut seen = BTreeSet::new();
        for next in sequences {
            sequence = sequence.checked_add(1).ok_or(Error::Invalid)?;
            if next != sequence {
                return Err(Error::Rights);
            }
            let entry: Entry = read_record(&self.directory.join(Self::entry_name(next)))?;
            if entry.sequence != sequence
                || entry.stream != self.start.stream
                || entry.previous != prior
                || !seen.insert(entry.event_id)
            {
                return Err(Error::Rights);
            }
            prior = self.keys.verify_entry(&entry)?;
            entries.push(entry);
        }
        Ok(entries)
    }

    /// Append the original event ID and the durable ciphertext supplied by
    /// the transaction/outbox producer. Retry uses the same ciphertext and
    /// metadata; a reused event ID with a different envelope is a conflict.
    /// Concurrent writers never replace the winning sequence.
    pub fn append_sealed(
        &self,
        event_id: Uuid,
        kind: Kind,
        tenant: &str,
        key_version: i32,
        sealed_payload: &[u8],
    ) -> Result<Entry, Error> {
        if sealed_payload.is_empty()
            || sealed_payload.len() > MAX_SEALED
            || event_id.is_nil()
            || tenant.is_empty()
            || tenant.len() > 128
            || tenant.chars().any(char::is_control)
        {
            return Err(Error::Invalid);
        }
        let entries = self.entries()?;
        if let Some(existing) = entries.iter().find(|e| e.event_id == event_id) {
            if existing.kind != kind
                || existing.tenant != tenant
                || existing.key_version != key_version
                || existing.sealed_payload != sealed_payload
            {
                return Err(Error::Rights);
            }
            File::open(&self.directory)
                .and_then(|d| d.sync_all())
                .map_err(|_| Error::Storage)?;
            return Ok(existing.clone());
        }
        if entries.len() >= MAX_SEGMENT_ENTRIES {
            return Err(Error::Storage);
        }
        let (sequence, previous) = match entries.last() {
            Some(e) => (e.sequence, self.keys.verify_entry(e)?),
            None => (self.start.through, self.start.tail),
        };
        let mut entry = Entry {
            sequence: sequence.checked_add(1).ok_or(Error::Invalid)?,
            event_id,
            stream: self.start.stream,
            kind,
            tenant: tenant.into(),
            previous,
            key_version,
            sealed_payload: sealed_payload.to_vec(),
            tag: [0; 32],
        };
        entry.tag = self
            .keys
            .mac(key_version, b"ccs:restore:entry:v1", &entry_bytes(&entry)?)?
            .finalize()
            .into_bytes()
            .into();
        self.keys.verify_entry(&entry)?;
        let existing_bytes = entries.iter().try_fold(0u64, |sum, e| {
            let len = serde_json::to_vec(e).map_err(|_| Error::Invalid)?.len() as u64;
            sum.checked_add(len).ok_or(Error::Invalid)
        })?;
        let new_bytes = serde_json::to_vec(&entry)
            .map_err(|_| Error::Invalid)?
            .len() as u64;
        if existing_bytes
            .checked_add(new_bytes)
            .ok_or(Error::Invalid)?
            > MAX_SEGMENT_BYTES
        {
            return Err(Error::Storage);
        }
        publish_record(&self.directory, &Self::entry_name(entry.sequence), &entry)?;
        Ok(entry)
    }

    /// Observed durable tail for an independent checkpoint signer. This is
    /// not itself an authenticated terminal checkpoint or restore approval.
    pub fn observed_tail(&self) -> Result<(i64, [u8; 32]), Error> {
        let entries = self.entries()?;
        File::open(&self.directory)
            .and_then(|d| d.sync_all())
            .map_err(|_| Error::Storage)?;
        match entries.last() {
            Some(e) => Ok((e.sequence, self.keys.verify_entry(e)?)),
            None => Ok((self.start.through, self.start.tail)),
        }
    }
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
    async fn require_bound_archive(
        &self,
        tx: &mut Transaction<'_, Postgres>,
        restore: Uuid,
    ) -> Result<(), Error> {
        let expected: bool = sqlx::query_scalar(
            "SELECT EXISTS(SELECT 1 FROM community_clips.privacy_restore_fence f
          JOIN community_clips.privacy_restore_requirements r USING(restore_id)
          WHERE f.singleton AND f.blocked AND f.restore_id=$1 AND r.stream=$2 AND r.backup_id=$3
          AND r.start_sequence=$4 AND r.start_tail=$5 AND r.end_sequence=$6 AND r.end_tail=$7)",
        )
        .bind(restore)
        .bind(self.stream.name())
        .bind(self.backup_id)
        .bind(self.start)
        .bind(self.start_tail.as_slice())
        .bind(self.through)
        .bind(self.end_tail.as_slice())
        .fetch_one(&mut **tx)
        .await
        .map_err(db)?;
        if !expected {
            return Err(Error::Rights);
        }
        Ok(())
    }

    /// Restore remains blocked; each event's mutation and exact receipt are
    /// atomically committed by the caller. The caller must supply a consumer
    /// for this archive's stream, not replay a Twitch event into Central.
    pub async fn replay(
        &self,
        tx: &mut Transaction<'_, Postgres>,
        restore: Uuid,
        consumer: &dyn ReplayConsumer,
    ) -> Result<(), Error> {
        // A consumer error must not leave domain changes or a partial batch
        // committable even if an upstream caller catches the error.
        let mut attempt = tx.begin().await.map_err(db)?;
        match self.replay_locked(&mut attempt, restore, consumer).await {
            Ok(()) => attempt.commit().await.map_err(db),
            Err(error) => {
                attempt.rollback().await.map_err(db)?;
                Err(error)
            }
        }
    }

    async fn replay_locked(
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
        self.require_bound_archive(tx, restore).await?;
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
            let existing:Vec<(i64,Uuid,Vec<u8>,String,String)>=sqlx::query_as(
               "SELECT sequence,event_id,digest,kind,tenant FROM community_clips.privacy_replay_receipts
                WHERE restore_id=$1 AND stream=$2 AND (sequence=$3 OR event_id=$4)")
               .bind(restore).bind(e.stream.name()).bind(e.sequence).bind(e.event_id)
               .fetch_all(&mut **tx).await.map_err(db)?;
            if existing.len() > 1 {
                return Err(Error::Rights);
            }
            if let Some((seq, id, digest, kind, tenant)) = existing.into_iter().next() {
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
        let count: i64 = sqlx::query_scalar(
            "SELECT count(*) FROM community_clips.privacy_replay_receipts WHERE restore_id=$1 AND stream=$2",
        ).bind(restore).bind(self.stream.name()).fetch_one(&mut **tx).await.map_err(db)?;
        if count != self.through - self.start {
            return Err(Error::Rights);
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
    fn file_journal_is_durable_idempotent_and_rejects_corrupt_segments() {
        use std::os::unix::fs::DirBuilderExt;
        let k = keys();
        let backup = Uuid::new_v4();
        let root = std::env::temp_dir().join(format!("ccs-archive-fixture-{}", Uuid::new_v4()));
        fs::DirBuilder::new().mode(0o700).create(&root).unwrap();
        let start = checkpoint(&k, backup, 0, [0; 32]);
        let id = Uuid::new_v4();
        let journal = FileJournal::open(&root, &k, &start).unwrap();
        let first = journal
            .append_sealed(id, Kind::Erase, "fixture", 1, &[1, 2, 3])
            .unwrap();
        let retry = journal
            .append_sealed(id, Kind::Erase, "fixture", 1, &[1, 2, 3])
            .unwrap();
        assert_eq!(first.tag, retry.tag);
        assert!(journal
            .append_sealed(id, Kind::Consent, "fixture", 1, &[1, 2, 3])
            .is_err());
        assert!(journal
            .append_sealed(id, Kind::Erase, "fixture", 1, &[1, 2, 4])
            .is_err());
        // Simulate termination between publish and temporary unlink.
        let alias = root.join(format!(".pending-{}", Uuid::new_v4()));
        fs::hard_link(root.join(FileJournal::entry_name(1)), &alias).unwrap();
        drop(journal);
        let journal = FileJournal::open(&root, &k, &start).unwrap();
        assert_eq!(journal.entries().unwrap().len(), 1);
        fs::remove_file(alias).unwrap();
        journal
            .append_sealed(Uuid::new_v4(), Kind::Ack, "fixture", 2, &[4, 5])
            .unwrap();
        let (n, tail) = journal.observed_tail().unwrap();
        let end = checkpoint(&k, backup, n, tail);
        let persisted = journal.entries().unwrap();
        assert_eq!(persisted[0].event_id, id);
        assert!(verify(&k, &start, &end, &persisted).is_ok());
        assert!(FileJournal::open(&root, &k, &checkpoint(&k, Uuid::new_v4(), 0, [0; 32])).is_err());
        assert!(FileJournal::open(
            &root,
            &JournalKeys::new(vec![(2, [8; 32])]).unwrap(),
            &start,
        )
        .is_err());
        let path = root.join(FileJournal::entry_name(2));
        let original = fs::read(&path).unwrap();
        let mut corrupt: Entry = serde_json::from_slice(&original).unwrap();
        corrupt.sealed_payload[0] ^= 1;
        fs::write(&path, serde_json::to_vec(&corrupt).unwrap()).unwrap();
        assert!(journal.entries().is_err());
        fs::write(&path, original).unwrap();
        assert!(journal.entries().is_ok());
        fs::remove_file(root.join(FileJournal::entry_name(1))).unwrap();
        assert!(journal.entries().is_err());
        fs::remove_dir_all(root).unwrap();
    }

    #[tokio::test]
    #[ignore = "requires disposable migrated central fixture"]
    async fn transactional_scout_capture_drains_committed_prefix_and_stops_at_gap() {
        use scout_journal::{ScoutEvent, SealingKeys};
        use std::os::unix::fs::DirBuilderExt;
        let fixture = dl_central_db::test_pool().await.unwrap();
        let pool = fixture.pool();
        let seal = SealingKeys::new(1, vec![(1, [13; 32])]).unwrap();
        scout_journal::initialize_capture(&format!("1;1:{}", "0d".repeat(32)), 1).unwrap();
        let op = Uuid::new_v4();
        let request = ScoutEvent::Request {
            operation_id: op.to_string(),
            discord_id: 42421001,
            epoch: 1,
            action: "erase".into(),
            activity_since: None,
        };
        let k = keys();
        let backup = Uuid::new_v4();
        let root = std::env::temp_dir().join(format!("ccs-journal-db-fixture-{}", Uuid::new_v4()));
        fs::DirBuilder::new().mode(0o700).create(&root).unwrap();
        let start = checkpoint(&k, backup, 0, [0; 32]);
        let journal = FileJournal::open(&root, &k, &start).unwrap();
        // The archiver owns a separate read-only committed snapshot.
        // An uncommitted source mutation is not an archive event.
        let mut tx = pool.begin().await.unwrap();
        scout_journal::stage(&mut tx, &request).await.unwrap();
        assert_eq!(
            coordinator::archive_committed_prefix(pool, &journal, &seal, 1)
                .await
                .unwrap(),
            0
        );
        tx.rollback().await.unwrap();
        let count: i64 =
            sqlx::query_scalar("SELECT count(*) FROM community_clips.privacy_journal_outbox")
                .fetch_one(pool)
                .await
                .unwrap();
        assert_eq!(count, 0);
        assert!(journal.entries().unwrap().is_empty());
        let mut tx = pool.begin().await.unwrap();
        scout_journal::stage(&mut tx, &request).await.unwrap();
        tx.commit().await.unwrap();
        assert_eq!(
            coordinator::archive_committed_prefix(pool, &journal, &seal, 1)
                .await
                .unwrap(),
            1
        );
        drop(journal);
        // Simulate a restarted archiver: never append a new event on retry.
        let journal = FileJournal::open(&root, &k, &start).unwrap();
        assert_eq!(
            coordinator::archive_committed_prefix(pool, &journal, &seal, 1)
                .await
                .unwrap(),
            0
        );
        let gap = Uuid::new_v4();
        sqlx::query("INSERT INTO community_clips.privacy_journal_outbox(sequence,event_id,operation_id,kind) VALUES(2,$1,$1,'erase')").bind(gap).execute(pool).await.unwrap();
        assert!(
            coordinator::archive_committed_prefix(pool, &journal, &seal, 10)
                .await
                .is_err()
        );
        let entries = journal.entries().unwrap();
        assert_eq!(entries.len(), 1);
        assert_eq!(entries[0].event_id, op);
        assert!(seal.open(&entries[0]).unwrap() == request);
        fs::remove_dir_all(root).unwrap();
    }

    struct TransactionProbe {
        reject: Option<Uuid>,
    }
    #[async_trait::async_trait]
    impl ReplayConsumer for TransactionProbe {
        fn stream(&self) -> Stream {
            Stream::Central
        }
        async fn apply_original(
            &self,
            tx: &mut Transaction<'_, Postgres>,
            entry: &Entry,
        ) -> Result<(), Error> {
            sqlx::query("INSERT INTO restore_probe(event_id) VALUES($1)")
                .bind(entry.event_id)
                .execute(&mut **tx)
                .await
                .map_err(db)?;
            if self.reject == Some(entry.event_id) {
                return Err(Error::Rights);
            }
            Ok(())
        }
    }

    #[tokio::test]
    #[ignore = "requires disposable migrated central fixture"]
    async fn replay_savepoint_is_atomic_and_receipts_are_contiguous() {
        let fixture = dl_central_db::test_pool().await.unwrap();
        let mut tx = fixture.pool().begin().await.unwrap();
        sqlx::query("CREATE TEMP TABLE restore_probe(event_id uuid PRIMARY KEY)")
            .execute(&mut *tx)
            .await
            .unwrap();
        let restore: Uuid =
            sqlx::query_scalar("SELECT restore_id FROM community_clips.privacy_restore_fence")
                .fetch_one(&mut *tx)
                .await
                .unwrap();
        let k = keys();
        let backup = Uuid::new_v4();
        let start = checkpoint(&k, backup, 0, [0; 32]);
        let first = entry(&k, 1, [0; 32]);
        let second = entry(&k, 2, k.verify_entry(&first).unwrap());
        let end = checkpoint(&k, backup, 2, k.verify_entry(&second).unwrap());
        let events = vec![first, second];
        let archive = verify(&k, &start, &end, &events).unwrap();
        sqlx::query("INSERT INTO community_clips.privacy_restore_requirements(restore_id,stream,backup_id,start_sequence,start_tail,end_sequence,end_tail,coverage_manifest_sha256)
          VALUES($1,'central',$2,$3,$4,$5,$6,$7)")
          .bind(restore).bind(backup).bind(start.through).bind(start.tail.as_slice()).bind(end.through).bind(end.tail.as_slice()).bind(Sha256::digest(checkpoint_bytes(&end).unwrap()).to_vec())
          .execute(&mut *tx).await.unwrap();
        assert!(archive
            .replay(
                &mut tx,
                restore,
                &TransactionProbe {
                    reject: Some(events[1].event_id)
                }
            )
            .await
            .is_err());
        // The caller may continue and commit after catching the error.
        for table in [
            "restore_probe",
            "community_clips.privacy_replay_batches",
            "community_clips.privacy_replay_receipts",
        ] {
            let count: i64 = sqlx::query_scalar(&format!("SELECT count(*) FROM {table}"))
                .fetch_one(&mut *tx)
                .await
                .unwrap();
            assert_eq!(count, 0);
        }
        archive
            .replay(&mut tx, restore, &TransactionProbe { reject: None })
            .await
            .unwrap();
        archive
            .replay(&mut tx, restore, &TransactionProbe { reject: None })
            .await
            .unwrap();
        let count: i64 = sqlx::query_scalar("SELECT count(*) FROM restore_probe")
            .fetch_one(&mut *tx)
            .await
            .unwrap();
        assert_eq!(count, 2);
        let count: i64 =
            sqlx::query_scalar("SELECT count(*) FROM community_clips.privacy_replay_receipts")
                .fetch_one(&mut *tx)
                .await
                .unwrap();
        assert_eq!(count, 2);
        assert!(
            !sqlx::query_scalar::<_, bool>("SELECT community_clips.privacy_restore_ready()")
                .fetch_one(&mut *tx)
                .await
                .unwrap()
        );
        let mut probe = tx.begin().await.unwrap();
        assert!(
            sqlx::query("TRUNCATE community_clips.privacy_replay_receipts")
                .execute(&mut *probe)
                .await
                .is_err()
        );
        probe.rollback().await.unwrap();
        tx.rollback().await.unwrap();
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
        assert!(verify(
            &JournalKeys::new(vec![(2, [8; 32])]).unwrap(),
            &start,
            &end,
            &entries
        )
        .is_err());
    }

    // QA composition only. A synthetic transactional consumer records original
    // IDs in a session-local table; no external archive, production role
    // assignment, domain replay or restore-unblock authorization is implied.
    #[tokio::test]
    #[ignore = "requires admitted QA private PostgreSQL restore role fixture"]
    async fn delta_media_restore_role_exact_replay_and_rollback() {
        use sqlx::{
            postgres::{PgConnectOptions, PgPoolOptions},
            Connection,
        };
        assert_eq!(std::env::var("CCS_QA_ISOLATED").as_deref(), Ok("1"));
        let socket = std::env::var("CCS_QA_RESTORE_SOCKET").expect("private fixture socket");
        assert!(socket.starts_with("/tmp/ccs-pg-"));
        let pool = PgPoolOptions::new()
            .max_connections(1)
            .connect_with(
                PgConnectOptions::new()
                    .socket(&socket)
                    .port(5432)
                    .username("ccs_privacy_restore")
                    .database("central_fixture"),
            )
            .await
            .unwrap();
        let mut conn = pool.acquire().await.unwrap();
        let role_ok: bool = sqlx::query_scalar(
            "SELECT current_user='ccs_privacy_restore' AND session_user=current_user
             AND current_database()='central_fixture' AND inet_server_addr() IS NULL
             AND NOT EXISTS(SELECT 1 FROM pg_roles WHERE rolname=current_user AND rolsuper)
             AND NOT has_table_privilege(current_user,'community_clips.privacy_restore_fence','INSERT,UPDATE,DELETE,TRUNCATE')
             AND has_table_privilege(current_user,'community_clips.privacy_restore_fence','SELECT')
             AND NOT has_table_privilege('deadlock','community_clips.privacy_restore_fence','SELECT,UPDATE')"
        ).fetch_one(&mut *conn).await.unwrap();
        assert!(role_ok);
        let (restore, blocked): (Uuid, bool) = sqlx::query_as(
            "SELECT restore_id,blocked FROM community_clips.privacy_restore_fence WHERE singleton",
        )
        .fetch_one(&mut *conn)
        .await
        .unwrap();
        assert!(blocked);
        sqlx::query("CREATE TEMP TABLE media_replay_effects(event_id uuid PRIMARY KEY, sequence bigint UNIQUE NOT NULL)")
            .execute(&mut *conn).await.unwrap();

        struct FixtureConsumer {
            fail_on: Option<Uuid>,
        }
        #[async_trait::async_trait]
        impl ReplayConsumer for FixtureConsumer {
            fn stream(&self) -> Stream {
                Stream::Central
            }
            async fn apply_original(
                &self,
                tx: &mut Transaction<'_, Postgres>,
                entry: &Entry,
            ) -> Result<(), Error> {
                sqlx::query(
                    "INSERT INTO pg_temp.media_replay_effects(event_id,sequence) VALUES($1,$2)",
                )
                .bind(entry.event_id)
                .bind(entry.sequence)
                .execute(&mut **tx)
                .await
                .map_err(db)?;
                if self.fail_on == Some(entry.event_id) {
                    return Err(Error::Forbidden);
                }
                Ok(())
            }
        }
        let k = keys();
        let backup = Uuid::new_v4();
        let start = checkpoint(&k, backup, 0, [0; 32]);
        let first = entry(&k, 1, [0; 32]);
        let second = entry(&k, 2, k.verify_entry(&first).unwrap());
        let end = checkpoint(&k, backup, 2, k.verify_entry(&second).unwrap());
        let entries = vec![first, second];
        let archive = verify(&k, &start, &end, &entries).unwrap();
        // An unbound archive must fail even for the dedicated restore role.
        let mut denied = conn.begin().await.unwrap();
        assert!(archive
            .replay(&mut denied, restore, &FixtureConsumer { fail_on: None })
            .await
            .is_err());
        denied.rollback().await.unwrap();
        // Only the isolated fixture owner supplies the independent requirement.
        // Runtime restore role must never create its own binding.
        let mut owner = sqlx::PgConnection::connect_with(
            &PgConnectOptions::new()
                .socket(&socket)
                .port(5432)
                .username("postgres")
                .database("central_fixture"),
        )
        .await
        .unwrap();
        let isolated_owner: bool = sqlx::query_scalar(
            "SELECT session_user='postgres' AND current_database()='central_fixture' AND inet_server_addr() IS NULL"
        ).fetch_one(&mut owner).await.unwrap();
        assert!(isolated_owner);
        sqlx::query("INSERT INTO community_clips.privacy_restore_requirements(restore_id,stream,backup_id,start_sequence,start_tail,end_sequence,end_tail,coverage_manifest_sha256)
            VALUES($1,'central',$2,$3,$4,$5,$6,$7)")
            .bind(restore).bind(backup).bind(start.through).bind(start.tail.as_slice())
            .bind(end.through).bind(end.tail.as_slice()).bind(Sha256::digest(checkpoint_bytes(&end).unwrap()).to_vec())
            .execute(&mut owner).await.unwrap();
        owner.close().await.unwrap();
        let mut tx = conn.begin().await.unwrap();
        assert!(archive
            .replay(
                &mut tx,
                restore,
                &FixtureConsumer {
                    fail_on: Some(entries[1].event_id)
                }
            )
            .await
            .is_err());
        tx.commit().await.unwrap();
        let counts: (i64, i64, i64) = sqlx::query_as(
            "SELECT
            (SELECT count(*) FROM pg_temp.media_replay_effects),
            (SELECT count(*) FROM community_clips.privacy_replay_batches WHERE restore_id=$1),
            (SELECT count(*) FROM community_clips.privacy_replay_receipts WHERE restore_id=$1)",
        )
        .bind(restore)
        .fetch_one(&mut *conn)
        .await
        .unwrap();
        assert_eq!(counts, (0, 0, 0));
        let mut tx = conn.begin().await.unwrap();
        archive
            .replay(&mut tx, restore, &FixtureConsumer { fail_on: None })
            .await
            .unwrap();
        tx.commit().await.unwrap();
        let receipts:Vec<(Uuid,i64)> = sqlx::query_as(
            "SELECT event_id,sequence FROM community_clips.privacy_replay_receipts WHERE restore_id=$1 AND stream='central' ORDER BY sequence"
        ).bind(restore).fetch_all(&mut *conn).await.unwrap();
        assert_eq!(
            receipts,
            entries
                .iter()
                .map(|e| (e.event_id, e.sequence))
                .collect::<Vec<_>>()
        );
        let effects: Vec<(Uuid, i64)> = sqlx::query_as(
            "SELECT event_id,sequence FROM pg_temp.media_replay_effects ORDER BY sequence",
        )
        .fetch_all(&mut *conn)
        .await
        .unwrap();
        assert_eq!(effects, receipts);
        let mut tx = conn.begin().await.unwrap();
        // Any re-executed event would fail (duplicate PK), instead exact
        // receipts authorize an idempotent replay.
        archive
            .replay(
                &mut tx,
                restore,
                &FixtureConsumer {
                    fail_on: Some(entries[0].event_id),
                },
            )
            .await
            .unwrap();
        tx.commit().await.unwrap();
        let mut tx = conn.begin().await.unwrap();
        assert!(archive
            .replay(&mut tx, Uuid::new_v4(), &FixtureConsumer { fail_on: None })
            .await
            .is_err());
        tx.rollback().await.unwrap();
        let different_backup = Uuid::new_v4();
        let other_start = checkpoint(&k, different_backup, 0, [0; 32]);
        let other_end = checkpoint(
            &k,
            different_backup,
            2,
            k.verify_entry(&entries[1]).unwrap(),
        );
        let different = verify(&k, &other_start, &other_end, &entries).unwrap();
        let mut tx = conn.begin().await.unwrap();
        assert!(different
            .replay(&mut tx, restore, &FixtureConsumer { fail_on: None })
            .await
            .is_err());
        tx.rollback().await.unwrap();
        let unchanged: bool = sqlx::query_scalar(
            "SELECT blocked FROM community_clips.privacy_restore_fence WHERE restore_id=$1",
        )
        .bind(restore)
        .fetch_one(&mut *conn)
        .await
        .unwrap();
        assert!(unchanged);
        let update = sqlx::query(
            "UPDATE community_clips.privacy_restore_fence SET blocked=false WHERE singleton",
        )
        .execute(&mut *conn)
        .await
        .unwrap_err();
        assert_eq!(
            update.as_database_error().and_then(|e| e.code()).as_deref(),
            Some("42501")
        );
        let update = sqlx::query("UPDATE community_clips.privacy_replay_receipts SET sequence=sequence+10 WHERE restore_id=$1")
            .bind(restore).execute(&mut *conn).await.unwrap_err();
        assert_eq!(
            update.as_database_error().and_then(|e| e.code()).as_deref(),
            Some("42501")
        );
        let replay:Vec<(Uuid,i64)> = sqlx::query_as("SELECT event_id,sequence FROM community_clips.privacy_replay_receipts WHERE restore_id=$1 AND stream='central' ORDER BY sequence")
            .bind(restore).fetch_all(&mut *conn).await.unwrap();
        assert_eq!(replay, receipts);
    }
}
