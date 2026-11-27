//! Purpose-bound prospective consent for NEW manual website uploads only.
//! Never clears the global erased-subject tombstone or global DM suppression.
//! The existing I2 intent/receipt/grant transaction must enforce the returned
//! generation and creation boundary before any import can be authorized.
use super::{operation_binding, subject, Store};
use crate::{
    contract::Error,
    rights::{
        restore::scout_journal::{self, DomainEvent},
        Actor,
    },
    store::db,
};
use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use sqlx::{PgPool, Postgres, Transaction};
use uuid::Uuid;

const PURPOSE: &[u8] = b"reimport:web-manual-upload:v1";
#[derive(Debug, Clone, PartialEq, Eq, Deserialize, Serialize, sqlx::FromRow)]
#[serde(deny_unknown_fields)]
pub struct Offer {
    pub generation: Uuid,
    pub policy_revision: i64,
    pub license_version: String,
    pub license_policy_revision: i64,
    pub wording_hash: String,
}
#[derive(sqlx::FromRow)]
struct Receipt {
    generation: Uuid,
    operation_id: Uuid,
    policy_revision: i64,
    license_version: String,
    license_policy_revision: i64,
    wording_hash: String,
    key_version: i32,
    consent_binding: String,
    consented_at: DateTime<Utc>,
}
impl Receipt {
    fn offer(&self) -> Offer {
        Offer {
            generation: self.generation,
            policy_revision: self.policy_revision,
            license_version: self.license_version.clone(),
            license_policy_revision: self.license_policy_revision,
            wording_hash: self.wording_hash.clone(),
        }
    }
}
fn user(actor: &Actor) -> Result<(String, i64), Error> {
    let who = subject(actor)?;
    let id = who
        .strip_prefix("discord:")
        .and_then(|v| v.parse::<i64>().ok())
        .filter(|v| *v > 0)
        .ok_or(Error::Forbidden)?;
    Ok((who, id))
}
fn binding(
    guild: &str,
    who: &str,
    op: Uuid,
    offer: &Offer,
    version: Option<i32>,
) -> Result<(i32, String), Error> {
    if op.is_nil()
        || offer.generation.is_nil()
        || offer.policy_revision <= 0
        || offer.license_policy_revision <= 0
        || offer.license_version.is_empty()
        || offer.license_version.len() > 40
        || !super::sha(&offer.wording_hash)
    {
        return Err(Error::Invalid);
    }
    let facts = serde_json::to_vec(&("prospective_only", offer)).map_err(|_| Error::Invalid)?;
    operation_binding(false, version, guild, who, op, PURPOSE, &facts)
}
async fn offer_locked(
    tx: &mut Transaction<'_, Postgres>,
    guild: &str,
    id: i64,
) -> Result<Option<Offer>, Error> {
    sqlx::query_as("SELECT * FROM community_clips.reimport_upload_offer($1,$2)")
        .bind(guild)
        .bind(id)
        .fetch_optional(&mut **tx)
        .await
        .map_err(db)
}
async fn receipt_locked(
    tx: &mut Transaction<'_, Postgres>,
    guild: &str,
    who: &str,
    id: i64,
) -> Result<Option<Receipt>, Error> {
    let row: Option<Receipt> =
        sqlx::query_as("SELECT * FROM community_clips.reimport_upload_receipt($1,$2)")
            .bind(guild)
            .bind(id)
            .fetch_optional(&mut **tx)
            .await
            .map_err(db)?;
    if let Some(r) = &row {
        let (_, expected) = binding(guild, who, r.operation_id, &r.offer(), Some(r.key_version))?;
        if expected != r.consent_binding {
            return Err(Error::Rights);
        }
    }
    Ok(row)
}
/// The host has already authenticated fresh membership. No user ID or policy
/// revision selected by the browser can become an offer without this query.
/// A returned offer is not a permission to import.
pub async fn offer(pool: &PgPool, actor: &Actor) -> Result<Option<Offer>, Error> {
    let (_, id) = user(actor)?;
    let store = Store::new(pool.clone());
    let mut tx = store.lock(&actor.guild_id).await?;
    let result = offer_locked(&mut tx, actor.guild_id.as_str(), id).await?;
    tx.commit().await.map_err(db)?;
    Ok(result)
}
/// Return only the current verified offer and whether its exact receipt has
/// been recorded. No raw tombstone, key version, receipt tag or operation ID.
pub async fn state(pool: &PgPool, actor: &Actor) -> Result<Option<(Offer, bool)>, Error> {
    let mut tx = Store::new(pool.clone()).lock(&actor.guild_id).await?;
    let result = state_locked(&mut tx, actor).await?;
    tx.commit().await.map_err(db)?;
    Ok(result)
}

/// Snapshot for the self-service status adapter. The caller must hold the
/// canonical privacy read/write fence and the guild row lock in this same
/// transaction and supply a freshly authenticated member. Never open a
/// second transaction or return an offer from another restore generation.
pub async fn state_locked(
    tx: &mut Transaction<'_, Postgres>,
    actor: &Actor,
) -> Result<Option<(Offer, bool)>, Error> {
    // user() already requires fresh membership and matching identity.
    let (who, id) = user(actor)?;
    let g = actor.guild_id.as_str();
    // Acquire the existing read fence here as well. Reentrant when the
    // caller already holds the exclusive fence; no read-to-write upgrade.
    sqlx::query("SELECT community_clips.lock_privacy_read_fence()")
        .execute(&mut **tx)
        .await
        .map_err(db)?;
    sqlx::query_scalar::<_, String>(
        "SELECT guild_id FROM community_clips.guild_settings WHERE guild_id=$1 FOR SHARE",
    )
    .bind(g)
    .fetch_optional(&mut **tx)
    .await
    .map_err(db)?
    .ok_or(Error::NotFound)?;
    let offer = offer_locked(tx, g, id).await?;
    if let Some(o) = offer {
        let receipt = receipt_locked(tx, g, &who, id).await?;
        if receipt.as_ref().is_some_and(|r| r.offer() != o) {
            return Err(Error::Rights);
        }
        Ok(Some((o, receipt.is_some())))
    } else {
        Ok(None)
    }
}
/// Exact policy and generation displayed before the affirmative action must
/// be submitted. No implicit grant, no clearing of any erased identifier.
/// Replaying the same request is safe across key rotation; different or old
/// operation IDs, generations and policy revisions fail closed.
pub async fn confirm(
    pool: &PgPool,
    actor: &Actor,
    operation: Uuid,
    accepted: &Offer,
    prospective_only: bool,
) -> Result<(), Error> {
    if !prospective_only || operation.is_nil() {
        return Err(Error::Invalid);
    }
    let (who, id) = user(actor)?;
    let g = actor.guild_id.as_str();
    let store = Store::new(pool.clone());
    let mut tx = store.lock(&actor.guild_id).await?;
    if offer_locked(&mut tx, g, id).await?.as_ref() != Some(accepted) {
        return Err(Error::Rights);
    }
    if let Some(r) = receipt_locked(&mut tx, g, &who, id).await? {
        if r.operation_id != operation || r.offer() != *accepted {
            return Err(Error::Rights);
        }
        tx.commit().await.map_err(db)?;
        return Ok(());
    }
    let (version, tag) = binding(g, &who, operation, accepted, None)?;
    let ok: bool = sqlx::query_scalar(
        "SELECT community_clips.confirm_reimport_upload($1,$2,$3,$4,$5,$6,$7,$8,$9,$10)",
    )
    .bind(g)
    .bind(id)
    .bind(accepted.generation)
    .bind(operation)
    .bind(accepted.policy_revision)
    .bind(&accepted.license_version)
    .bind(accepted.license_policy_revision)
    .bind(&accepted.wording_hash)
    .bind(version)
    .bind(&tag)
    .fetch_one(&mut *tx)
    .await
    .map_err(db)?;
    if !ok {
        return Err(Error::Rights);
    }
    let r = receipt_locked(&mut tx, g, &who, id)
        .await?
        .ok_or(Error::Rights)?;
    if r.operation_id != operation || r.offer() != *accepted {
        return Err(Error::Rights);
    }
    let source_restore_id: Uuid = sqlx::query_scalar(
        "SELECT restore_id FROM community_clips.privacy_restore_fence WHERE singleton",
    )
    .fetch_one(&mut *tx)
    .await
    .map_err(db)?;
    scout_journal::stage(
        &mut tx,
        &DomainEvent::ReimportConsent {
            operation_id: operation.to_string(),
            guild_id: g.into(),
            discord_id: id,
            source_restore_id,
            offer: r.offer(),
            key_version: r.key_version,
            consent_binding: r.consent_binding,
            consented_at: r.consented_at,
        },
    )
    .await?;
    tx.commit().await.map_err(db)?;
    Ok(())
}
/// Only the existing canonical submission-intent caller may use this after
/// holding the privacy/guild fence. This is an additional prospective proof,
/// not an alternative to attestation, membership, MEDIA review or retention.
/// Old intents must pass their immutable creation time and generation.
pub async fn require_new_upload(
    tx: &mut Transaction<'_, Postgres>,
    actor: &Actor,
    generation: Uuid,
    created_at: DateTime<Utc>,
) -> Result<(), Error> {
    let (who, id) = user(actor)?;
    let r = receipt_locked(tx, actor.guild_id.as_str(), &who, id)
        .await?
        .ok_or(Error::Rights)?;
    if generation.is_nil() || r.generation != generation || created_at <= r.consented_at {
        return Err(Error::Rights);
    }
    Ok(())
}

pub(super) async fn require_subject_upload(
    tx: &mut Transaction<'_, Postgres>,
    guild: &str,
    who: &str,
    generation: Uuid,
    created_at: DateTime<Utc>,
) -> Result<(), Error> {
    let id = who
        .strip_prefix("discord:")
        .and_then(|v| v.parse::<i64>().ok())
        .filter(|v| *v > 0)
        .ok_or(Error::Forbidden)?;
    let r = receipt_locked(tx, guild, who, id)
        .await?
        .ok_or(Error::Rights)?;
    if generation.is_nil() || r.generation != generation || created_at <= r.consented_at {
        return Err(Error::Rights);
    }
    Ok(())
}

/// Safety action: no membership or active product policy is required to
/// revoke a prior prospective consent. The host authenticates the subject.
/// A stale request never rotates a newer epoch.
pub async fn revoke(
    pool: &PgPool,
    actor: &Actor,
    generation: Uuid,
    operation: Uuid,
) -> Result<(), Error> {
    let id = actor
        .discord_user_id
        .as_ref()
        .ok_or(Error::Forbidden)?
        .as_str();
    if actor.actor_id.as_str() != format!("discord:{id}")
        || generation.is_nil()
        || operation.is_nil()
    {
        return Err(Error::Forbidden);
    }
    let id = id
        .parse::<i64>()
        .ok()
        .filter(|v| *v > 0)
        .ok_or(Error::Forbidden)?;
    let mut tx = Store::new(pool.clone()).lock(&actor.guild_id).await?;
    let ok: bool = sqlx::query_scalar("SELECT community_clips.revoke_reimport_upload($1,$2,$3,$4)")
        .bind(actor.guild_id.as_str())
        .bind(id)
        .bind(generation)
        .bind(operation)
        .fetch_one(&mut *tx)
        .await
        .map_err(db)?;
    if !ok {
        return Err(Error::Rights);
    }
    let (consent_operation_id,revoked_at,source_restore_id):(Uuid,DateTime<Utc>,Uuid)=sqlx::query_as(
      "SELECT consent_operation_id,revoked_at,source_restore_id FROM community_clips.reimport_revocation_journal($1,$2,$3,$4)")
      .bind(actor.guild_id.as_str()).bind(id).bind(generation).bind(operation).fetch_one(&mut *tx).await.map_err(db)?;
    scout_journal::stage(
        &mut tx,
        &DomainEvent::ReimportRevoke {
            operation_id: operation.to_string(),
            guild_id: actor.guild_id.as_str().into(),
            discord_id: id,
            source_restore_id,
            generation,
            consent_operation_id,
            revoked_at,
        },
    )
    .await?;
    tx.commit().await.map_err(db)
}

/// Recovery preserves immutable historical evidence, never calls the live
/// consent port or creates new upload authority. It only runs in a fresh,
/// blocked recovery epoch. Original ciphertext/source and replay receipt
/// are persisted by the enclosing canonical replay transaction.
pub async fn replay_historical(
    tx: &mut Transaction<'_, Postgres>,
    event: &DomainEvent,
) -> Result<(), Error> {
    let (guild, id, source, generation) = match event {
        DomainEvent::ReimportConsent {
            guild_id,
            discord_id,
            source_restore_id,
            offer,
            ..
        } => (
            guild_id.as_str(),
            *discord_id,
            *source_restore_id,
            offer.generation,
        ),
        DomainEvent::ReimportRevoke {
            guild_id,
            discord_id,
            source_restore_id,
            generation,
            ..
        } => (
            guild_id.as_str(),
            *discord_id,
            *source_restore_id,
            *generation,
        ),
        _ => return Err(Error::Invalid),
    };
    let who = format!("discord:{id}");
    sqlx::query("SELECT community_clips.lock_privacy_fence()")
        .execute(&mut **tx)
        .await
        .map_err(db)?;
    let bound: bool = sqlx::query_scalar(
        "SELECT EXISTS(SELECT 1 FROM community_clips.privacy_restore_fence f
      JOIN community_clips.privacy_restore_requirements r USING(restore_id)
      WHERE f.singleton AND f.blocked AND f.restore_id<>$1 AND r.stream='central')
      AND community_clips.reimport_current_generation($2,$3) IS NOT NULL
      AND community_clips.reimport_current_generation($2,$3) IS DISTINCT FROM $4",
    )
    .bind(source)
    .bind(guild)
    .bind(&who)
    .bind(generation)
    .fetch_one(&mut **tx)
    .await
    .map_err(db)?;
    if !bound {
        return Err(Error::Forbidden);
    }
    let op = Uuid::parse_str(event.operation_id()).map_err(|_| Error::Invalid)?;
    match event {
        DomainEvent::ReimportConsent {
            offer,
            key_version,
            consent_binding,
            consented_at,
            ..
        } => {
            let (_, expected) = binding(guild, &who, op, offer, Some(*key_version))?;
            if expected != *consent_binding {
                return Err(Error::Rights);
            }
            sqlx::query("INSERT INTO community_clips.reimport_consent_receipts(guild_id,operation_id,subject_hash,generation,purpose,policy_revision,license_version,license_policy_revision,wording_hash,key_version,consent_binding,consented_at)
             VALUES($1,$2,community_clips.subject_hash($3),$4,'web_manual_upload',$5,$6,$7,decode($8,'hex'),$9,$10,$11) ON CONFLICT DO NOTHING")
             .bind(guild).bind(op).bind(&who).bind(generation).bind(offer.policy_revision).bind(&offer.license_version)
             .bind(offer.license_policy_revision).bind(&offer.wording_hash).bind(key_version).bind(consent_binding).bind(consented_at)
             .execute(&mut **tx).await.map_err(db)?;
            let exact:bool=sqlx::query_scalar("SELECT EXISTS(SELECT 1 FROM community_clips.reimport_consent_receipts WHERE guild_id=$1 AND operation_id=$2 AND subject_hash=community_clips.subject_hash($3) AND generation=$4 AND purpose='web_manual_upload'
              AND policy_revision=$5 AND license_version=$6 AND license_policy_revision=$7 AND wording_hash=decode($8,'hex') AND key_version=$9 AND consent_binding=$10 AND consented_at=$11)")
              .bind(guild).bind(op).bind(&who).bind(generation).bind(offer.policy_revision).bind(&offer.license_version)
              .bind(offer.license_policy_revision).bind(&offer.wording_hash).bind(key_version).bind(consent_binding).bind(consented_at).fetch_one(&mut **tx).await.map_err(db)?;
            if !exact {
                return Err(Error::Rights);
            }
        }
        DomainEvent::ReimportRevoke {
            consent_operation_id,
            revoked_at,
            ..
        } => {
            let prior:Receipt=sqlx::query_as("SELECT generation,operation_id,policy_revision,license_version,license_policy_revision,encode(wording_hash,'hex') AS wording_hash,key_version,consent_binding,consented_at
               FROM community_clips.reimport_consent_receipts WHERE guild_id=$1 AND operation_id=$2 AND subject_hash=community_clips.subject_hash($3) AND generation=$4 AND purpose='web_manual_upload'")
               .bind(guild).bind(consent_operation_id).bind(&who).bind(generation).fetch_optional(&mut **tx).await.map_err(db)?.ok_or(Error::Rights)?;
            let (_, expected) = binding(
                guild,
                &who,
                prior.operation_id,
                &prior.offer(),
                Some(prior.key_version),
            )?;
            if expected != prior.consent_binding || *revoked_at < prior.consented_at {
                return Err(Error::Rights);
            }
            sqlx::query("INSERT INTO community_clips.reimport_consent_revocations(guild_id,operation_id,consent_operation_id,revoked_at)
              VALUES($1,$2,$3,$4) ON CONFLICT DO NOTHING").bind(guild).bind(op).bind(consent_operation_id).bind(revoked_at).execute(&mut **tx).await.map_err(db)?;
            let exact:bool=sqlx::query_scalar("SELECT EXISTS(SELECT 1 FROM community_clips.reimport_consent_revocations WHERE guild_id=$1 AND operation_id=$2 AND consent_operation_id=$3 AND revoked_at=$4)")
              .bind(guild).bind(op).bind(consent_operation_id).bind(revoked_at).fetch_one(&mut **tx).await.map_err(db)?;
            if !exact {
                return Err(Error::Rights);
            }
            sqlx::query("UPDATE community_clips.submission_intents SET actor_id=NULL,creator_id=NULL,input=NULL,cancelled_at=$4
             WHERE guild_id=$1 AND actor_id=$2 AND reimport_generation=$3 AND consumed_at IS NULL AND cancelled_at IS NULL AND created_at<=$4")
             .bind(guild).bind(&who).bind(generation).bind(revoked_at).execute(&mut **tx).await.map_err(db)?;
        }
        _ => return Err(Error::Invalid),
    }
    Ok(())
}
