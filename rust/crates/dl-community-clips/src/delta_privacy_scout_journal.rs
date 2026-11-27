//! Sealed transactional Scout capture. Source mutations and ciphertext are
//! committed together. An unavailable capture key creates an explicit gap;
//! the archiver cannot skip it or manufacture a complete restore checkpoint.
use super::{Entry, FileJournal, Kind, Stream, MAX_SEALED};
use crate::{contract::Error, store::db};
use chrono::{DateTime, Utc};
use ring::{
    aead::{Aad, LessSafeKey, Nonce, UnboundKey, AES_256_GCM},
    rand::{SecureRandom, SystemRandom},
};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use sqlx::{Postgres, Transaction};
use std::{
    collections::{BTreeMap, BTreeSet},
    sync::OnceLock,
};
use uuid::Uuid;

#[derive(Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(tag = "record", rename_all = "snake_case", deny_unknown_fields)]
pub enum ScoutEvent {
    Request {
        operation_id: String,
        discord_id: i64,
        epoch: i64,
        action: String,
        activity_since: Option<DateTime<Utc>>,
    },
    Ack {
        operation_id: String,
        discord_id: i64,
        epoch: i64,
        action: String,
        activity_since: Option<DateTime<Utc>>,
        status: String,
        receipt_key_version: i32,
        receipt_tag: Vec<u8>,
    },
}

impl ScoutEvent {
    pub fn operation_id(&self) -> &str {
        match self {
            Self::Request { operation_id, .. } | Self::Ack { operation_id, .. } => operation_id,
        }
    }
    pub fn kind(&self) -> Kind {
        match self {
            Self::Request { action, .. } if action == "erase" => Kind::Erase,
            Self::Request { .. } => Kind::Consent,
            Self::Ack { .. } => Kind::Ack,
        }
    }
    fn validate(&self) -> Result<Uuid, Error> {
        let (id, epoch, action, since) = match self {
            Self::Request {
                discord_id,
                epoch,
                action,
                activity_since,
                ..
            }
            | Self::Ack {
                discord_id,
                epoch,
                action,
                activity_since,
                ..
            } => (*discord_id, *epoch, action.as_str(), *activity_since),
        };
        let op = Uuid::parse_str(self.operation_id()).map_err(|_| Error::Invalid)?;
        if op.is_nil()
            || op.to_string() != self.operation_id()
            || id <= 0
            || epoch <= 0
            || !matches!(action, "erase" | "consent")
            || (action == "consent") != since.is_some()
            || since.is_some_and(|at| at > Utc::now())
        {
            return Err(Error::Invalid);
        }
        if let Self::Ack {
            status,
            receipt_key_version,
            receipt_tag,
            ..
        } = self
        {
            if !matches!(status.as_str(), "applied" | "replayed")
                || *receipt_key_version <= 0
                || receipt_tag.len() != 32
            {
                return Err(Error::Invalid);
            }
        }
        Ok(op)
    }
}

/// Dedicated encryption keys, not the journal HMAC or ACK-receipt keys.
/// No default key or unprotected environment fallback.
pub struct SealingKeys {
    active: i32,
    keys: BTreeMap<i32, LessSafeKey>,
}
impl SealingKeys {
    pub fn new(active: i32, values: Vec<(i32, [u8; 32])>) -> Result<Self, Error> {
        let mut keys = BTreeMap::new();
        let mut seen = BTreeSet::new();
        for (version, raw) in values {
            if version <= 0 || raw == [0; 32] || !seen.insert(raw) || keys.contains_key(&version) {
                return Err(Error::Forbidden);
            }
            keys.insert(
                version,
                LessSafeKey::new(
                    UnboundKey::new(&AES_256_GCM, &raw).map_err(|_| Error::Forbidden)?,
                ),
            );
        }
        if !keys.contains_key(&active) {
            return Err(Error::Forbidden);
        }
        Ok(Self { active, keys })
    }
    /// Protected snapshot: active;version:64hex;version:64hex...
    pub fn from_protected_snapshot(value: &str) -> Result<Self, Error> {
        let mut fields = value.split(';');
        let active = fields
            .next()
            .ok_or(Error::Forbidden)?
            .parse::<i32>()
            .map_err(|_| Error::Forbidden)?;
        let mut values = Vec::new();
        for field in fields {
            let (version, hex) = field.split_once(':').ok_or(Error::Forbidden)?;
            if hex.len() != 64 || !hex.bytes().all(|b| b.is_ascii_hexdigit()) {
                return Err(Error::Forbidden);
            }
            let mut raw = [0; 32];
            for (i, slot) in raw.iter_mut().enumerate() {
                *slot =
                    u8::from_str_radix(&hex[2 * i..2 * i + 2], 16).map_err(|_| Error::Forbidden)?;
            }
            values.push((version.parse().map_err(|_| Error::Forbidden)?, raw));
        }
        Self::new(active, values)
    }
    fn aad(stream: Stream, id: Uuid, kind: Kind, version: i32) -> Result<Vec<u8>, Error> {
        serde_json::to_vec(&(
            "ccs:restore:scout:aead:v1",
            stream,
            "global",
            id,
            kind,
            version,
        ))
        .map_err(|_| Error::Invalid)
    }
    pub fn seal(&self, id: Uuid, event: &ScoutEvent) -> Result<Vec<u8>, Error> {
        let op = event.validate()?;
        if id.is_nil()
            || (matches!(event, ScoutEvent::Request { .. }) && id != op)
            || (matches!(event, ScoutEvent::Ack { .. }) && id == op)
        {
            return Err(Error::Invalid);
        }
        let mut nonce = [0u8; 12];
        SystemRandom::new()
            .fill(&mut nonce)
            .map_err(|_| Error::Storage)?;
        let mut payload = serde_json::to_vec(event).map_err(|_| Error::Invalid)?;
        let aad = Self::aad(Stream::Central, id, event.kind(), self.active)?;
        self.keys
            .get(&self.active)
            .ok_or(Error::Forbidden)?
            .seal_in_place_append_tag(
                Nonce::assume_unique_for_key(nonce),
                Aad::from(aad),
                &mut payload,
            )
            .map_err(|_| Error::Storage)?;
        let mut output = Vec::with_capacity(17 + payload.len());
        output.push(1);
        output.extend(self.active.to_be_bytes());
        output.extend(nonce);
        output.extend(payload);
        if output.len() > MAX_SEALED {
            return Err(Error::Invalid);
        }
        Ok(output)
    }
    pub fn open(&self, entry: &Entry) -> Result<ScoutEvent, Error> {
        if entry.tenant != "global"
            || (entry.stream == Stream::Twitch && entry.kind == Kind::Ack)
            || entry.sealed_payload.len() < 33
            || entry.sealed_payload.len() > MAX_SEALED
            || entry.sealed_payload[0] != 1
        {
            return Err(Error::Rights);
        }
        let version = i32::from_be_bytes(
            entry.sealed_payload[1..5]
                .try_into()
                .map_err(|_| Error::Invalid)?,
        );
        let nonce: [u8; 12] = entry.sealed_payload[5..17]
            .try_into()
            .map_err(|_| Error::Invalid)?;
        let mut ciphertext = entry.sealed_payload[17..].to_vec();
        let plain = self
            .keys
            .get(&version)
            .ok_or(Error::Forbidden)?
            .open_in_place(
                Nonce::assume_unique_for_key(nonce),
                Aad::from(Self::aad(
                    entry.stream,
                    entry.event_id,
                    entry.kind,
                    version,
                )?),
                &mut ciphertext,
            )
            .map_err(|_| Error::Rights)?;
        let event: ScoutEvent = serde_json::from_slice(plain).map_err(|_| Error::Rights)?;
        let op = event.validate()?;
        if event.kind() != entry.kind
            || (matches!(&event, ScoutEvent::Request { .. }) && entry.event_id != op)
            || (matches!(&event, ScoutEvent::Ack { .. }) && entry.event_id == op)
        {
            return Err(Error::Rights);
        }
        Ok(event)
    }
}

struct Capture {
    encryption: SealingKeys,
    journal_key_version: i32,
}
static CAPTURE: OnceLock<Capture> = OnceLock::new();

/// Host integration uses a protected snapshot and independent HMAC version.
/// Neither this initialization nor capture can open the restore fence.
pub fn initialize_capture(snapshot: &str, journal_key_version: i32) -> Result<(), Error> {
    if journal_key_version <= 0 {
        return Err(Error::Forbidden);
    }
    CAPTURE
        .set(Capture {
            encryption: SealingKeys::from_protected_snapshot(snapshot)?,
            journal_key_version,
        })
        .map_err(|_| Error::Forbidden)
}

fn capture_event(id: Uuid, event: &ScoutEvent) -> Option<(i32, Vec<u8>)> {
    let config = CAPTURE.get()?;
    config
        .encryption
        .seal(id, event)
        .ok()
        .map(|sealed| (config.journal_key_version, sealed))
}

/// Insert under the source mutation's transaction. If encryption is not
/// available the explicit, non-secret gap remains durable; erase and ACK
/// safety are not made dependent on archive availability.
pub async fn stage(tx: &mut Transaction<'_, Postgres>, event: &ScoutEvent) -> Result<(), Error> {
    let op = event.validate()?;
    sqlx::query(
        "SELECT pg_advisory_xact_lock(hashtextextended('ccs:restore:central-journal:v1',0))",
    )
    .execute(&mut **tx)
    .await
    .map_err(db)?;
    let id = if matches!(event, ScoutEvent::Request { .. }) {
        op
    } else {
        Uuid::new_v4()
    };
    let sealed = capture_event(id, event);
    let version = sealed.as_ref().map(|(v, _)| *v);
    let payload = sealed.as_ref().map(|(_, p)| p.as_slice());
    let digest = payload.map(|p| Sha256::digest(p).to_vec());
    sqlx::query("INSERT INTO community_clips.privacy_journal_outbox(sequence,event_id,operation_id,kind,journal_key_version,sealed_payload,payload_sha256)
      SELECT coalesce(max(sequence),0)+1,$1,$2,$3,$4,$5,$6 FROM community_clips.privacy_journal_outbox")
        .bind(id).bind(op).bind(event.kind().name()).bind(version).bind(payload).bind(digest)
        .execute(&mut **tx).await.map_err(db)?;
    Ok(())
}

/// Drain a committed, contiguous prefix into the independent FileJournal.
/// Only the dedicated archive worker may call this, never an HTTP handler.
/// No checkpoint is signed and no gap is skipped here.
pub async fn drain(
    tx: &mut Transaction<'_, Postgres>,
    journal: &FileJournal<'_>,
    sealing: &SealingKeys,
    limit: i64,
) -> Result<usize, Error> {
    if !(1..=256).contains(&limit) {
        return Err(Error::Invalid);
    }
    // Committed rows are immutable; do not hold the live mutation lock
    // across slow archive filesystem I/O. A concurrent append can only
    // extend the source; file publication is no-clobber.
    let stream = journal.start.stream;
    let table = match stream {
        Stream::Central => "community_clips.privacy_journal_outbox",
        Stream::Twitch => "public.ccs_privacy_journal_outbox",
    };
    let (tail, _) = journal.observed_tail()?;
    let (count, highest): (i64, i64) = sqlx::query_as(&format!(
        "SELECT count(*),COALESCE(max(sequence),0) FROM {table}"
    ))
    .fetch_one(&mut **tx)
    .await
    .map_err(db)?;
    if count != highest || highest < tail {
        return Err(Error::Rights);
    }

    // Revalidate every already-published event against the live source.
    // A restored or truncated source cannot bless an older archive prefix.
    for entry in journal.entries()? {
        let event = sealing.open(&entry)?;
        let matched:bool = sqlx::query_scalar(&format!("SELECT EXISTS(SELECT 1 FROM {table}
          WHERE sequence=$1 AND event_id=$2 AND kind=$3 AND journal_key_version=$4 AND sealed_payload=$5 AND payload_sha256=$6 AND operation_id=$7::uuid)"))
            .bind(entry.sequence).bind(entry.event_id).bind(entry.kind.name()).bind(entry.key_version)
            .bind(&entry.sealed_payload).bind(Sha256::digest(&entry.sealed_payload).to_vec()).bind(event.operation_id())
            .fetch_one(&mut **tx).await.map_err(db)?;
        if !matched {
            return Err(Error::Rights);
        }
    }
    let rows: Vec<(
        i64,
        Uuid,
        Uuid,
        String,
        Option<i32>,
        Option<Vec<u8>>,
        Option<Vec<u8>>,
    )> = sqlx::query_as(&format!(
        "SELECT sequence,event_id,operation_id,kind,journal_key_version,sealed_payload,payload_sha256
          FROM {table} WHERE sequence>$1 ORDER BY sequence LIMIT $2"
    ))
    .bind(tail)
    .bind(limit)
    .fetch_all(&mut **tx)
    .await
    .map_err(db)?;
    let mut sequence = tail;
    let mut appended = 0;
    for (n, id, operation, kind, version, payload, digest) in rows {
        if sequence.checked_add(1) != Some(n) {
            return Err(Error::Rights);
        }
        let payload = payload.ok_or(Error::Forbidden)?;
        if digest.as_deref() != Some(Sha256::digest(&payload).as_slice()) {
            return Err(Error::Rights);
        }
        let kind = match kind.as_str() {
            "erase" => Kind::Erase,
            "consent" => Kind::Consent,
            "ack" => Kind::Ack,
            _ => return Err(Error::Rights),
        };
        let version = version.ok_or(Error::Forbidden)?;
        let envelope = Entry {
            sequence: n,
            event_id: id,
            stream,
            kind,
            tenant: "global".into(),
            previous: [0; 32],
            key_version: version,
            sealed_payload: payload,
            tag: [0; 32],
        };
        if sealing.open(&envelope)?.operation_id() != operation.to_string() {
            return Err(Error::Rights);
        }
        let entry = journal.append_sealed(id, kind, "global", version, &envelope.sealed_payload)?;
        if entry.sequence != n {
            return Err(Error::Rights);
        }
        sequence = n;
        appended += 1;
    }
    Ok(appended)
}

/// Reconstitute the source ledger alongside a successful central domain
/// replay. The independently stored ciphertext is reused byte-for-byte.
/// A restored DB can continue the original sequence instead of silently
/// restarting it. This is never a live mutation/producer path.
pub async fn restore_source(
    tx: &mut Transaction<'_, Postgres>,
    entry: &Entry,
    event: &ScoutEvent,
) -> Result<(), Error> {
    if entry.stream != Stream::Central || entry.tenant != "global" || event.kind() != entry.kind {
        return Err(Error::Rights);
    }
    let operation = event.validate()?;
    if (matches!(event, ScoutEvent::Request { .. }) && entry.event_id != operation)
        || (matches!(event, ScoutEvent::Ack { .. }) && entry.event_id == operation)
    {
        return Err(Error::Rights);
    }
    sqlx::query(
        "SELECT pg_advisory_xact_lock(hashtextextended('ccs:restore:central-journal:v1',0))",
    )
    .execute(&mut **tx)
    .await
    .map_err(db)?;
    let digest = Sha256::digest(&entry.sealed_payload).to_vec();
    let existing: Option<bool> = sqlx::query_scalar(
        "SELECT (event_id,operation_id,kind,journal_key_version,sealed_payload,payload_sha256)
        IS NOT DISTINCT FROM ($2::uuid,$3::uuid,$4::text,$5::integer,$6::bytea,$7::bytea)
        FROM community_clips.privacy_journal_outbox WHERE sequence=$1",
    )
    .bind(entry.sequence)
    .bind(entry.event_id)
    .bind(operation)
    .bind(entry.kind.name())
    .bind(entry.key_version)
    .bind(&entry.sealed_payload)
    .bind(&digest)
    .fetch_optional(&mut **tx)
    .await
    .map_err(db)?;
    if existing == Some(false) {
        return Err(Error::Rights);
    }
    if existing.is_none() {
        sqlx::query("INSERT INTO community_clips.privacy_journal_outbox(sequence,event_id,operation_id,kind,journal_key_version,sealed_payload,payload_sha256) VALUES($1,$2,$3,$4,$5,$6,$7)")
       .bind(entry.sequence).bind(entry.event_id).bind(operation).bind(entry.kind.name()).bind(entry.key_version)
       .bind(&entry.sealed_payload).bind(digest).execute(&mut **tx).await.map_err(db)?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn sealed_event_rejects_tamper_wrong_operation_and_wrong_key() {
        let op = Uuid::new_v4();
        let event = ScoutEvent::Request {
            operation_id: op.to_string(),
            discord_id: 42,
            epoch: 1,
            action: "erase".into(),
            activity_since: None,
        };
        let keys = SealingKeys::new(1, vec![(1, [1; 32])]).unwrap();
        let payload = keys.seal(op, &event).unwrap();
        assert_ne!(payload, keys.seal(op, &event).unwrap());
        assert!(keys.seal(Uuid::new_v4(), &event).is_err());
        let mut e = Entry {
            sequence: 1,
            event_id: op,
            stream: Stream::Central,
            kind: Kind::Erase,
            tenant: "global".into(),
            previous: [0; 32],
            key_version: 1,
            sealed_payload: payload,
            tag: [0; 32],
        };
        assert!(keys.open(&e).unwrap() == event);
        assert!(SealingKeys::new(1, vec![(1, [2; 32])])
            .unwrap()
            .open(&e)
            .is_err());
        e.kind = Kind::Consent;
        assert!(keys.open(&e).is_err());
        e.kind = Kind::Erase;
        e.event_id = Uuid::new_v4();
        assert!(keys.open(&e).is_err());
        e.event_id = op;
        e.sealed_payload[20] ^= 1;
        assert!(keys.open(&e).is_err());
    }
}
