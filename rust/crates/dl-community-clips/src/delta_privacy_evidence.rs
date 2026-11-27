//! Distinct keyed actor/creator evidence projections, not anonymization.
//! The historical grant event remains immutable during expand. No raw identity
//! is reconstructed from a tag; no optional identity vault until approved.
use crate::{contract::Error, store::db};
use chrono::{DateTime, Utc};
use hmac::{Hmac, Mac};
use sha2::Sha256;
use sqlx::{PgPool, Postgres, Transaction};
use std::{
    collections::{BTreeMap, BTreeSet},
    sync::OnceLock,
};
use uuid::Uuid;

type TagMac = Hmac<Sha256>;
struct Ring {
    active: i32,
    keys: BTreeMap<i32, TagMac>,
}
struct Keys {
    actor: Ring,
    creator: Ring,
}
static KEYS: OnceLock<Keys> = OnceLock::new();

#[derive(Clone, Copy)]
enum Role {
    Actor,
    Creator,
}
impl Role {
    fn domain(self) -> &'static [u8] {
        match self {
            Self::Actor => b"ccs:grant:actor:v1",
            Self::Creator => b"ccs:grant:creator:v1",
        }
    }
    fn table(self) -> &'static str {
        match self {
            Self::Actor => "community_clips.grant_actor_evidence",
            Self::Creator => "community_clips.grant_creator_evidence",
        }
    }
    fn name(self) -> &'static str {
        match self {
            Self::Actor => "actor",
            Self::Creator => "creator",
        }
    }
}
impl Ring {
    fn parse(value: &str, used: &mut BTreeSet<[u8; 32]>) -> Result<Self, Error> {
        let mut parts = value.split(';');
        let active = parts
            .next()
            .and_then(|v| v.parse::<i32>().ok())
            .filter(|v| *v > 0)
            .ok_or(Error::Forbidden)?;
        let mut keys = BTreeMap::new();
        for entry in parts {
            let (version, encoded) = entry.split_once(':').ok_or(Error::Forbidden)?;
            let version = version
                .parse::<i32>()
                .ok()
                .filter(|v| *v > 0)
                .ok_or(Error::Forbidden)?;
            if encoded.len() != 64 || !encoded.is_ascii() || keys.contains_key(&version) {
                return Err(Error::Forbidden);
            }
            let mut raw = [0u8; 32];
            for (i, b) in raw.iter_mut().enumerate() {
                *b = u8::from_str_radix(&encoded[i * 2..i * 2 + 2], 16)
                    .map_err(|_| Error::Forbidden)?;
            }
            if !used.insert(raw) {
                return Err(Error::Forbidden);
            }
            keys.insert(
                version,
                TagMac::new_from_slice(&raw).map_err(|_| Error::Forbidden)?,
            );
        }
        if !keys.contains_key(&active) {
            return Err(Error::Forbidden);
        }
        Ok(Self { active, keys })
    }
    fn mac(
        &self,
        role: Role,
        version: i32,
        purpose: &[u8],
        fields: &[&[u8]],
    ) -> Result<Vec<u8>, Error> {
        let mut mac = self.keys.get(&version).ok_or(Error::Forbidden)?.clone();
        for field in [role.domain(), purpose, &version.to_be_bytes()]
            .into_iter()
            .chain(fields.iter().copied())
        {
            mac.update(&(field.len() as u64).to_be_bytes());
            mac.update(field);
        }
        Ok(mac.finalize().into_bytes().to_vec())
    }
    fn subject(
        &self,
        role: Role,
        version: i32,
        guild: &str,
        subject: &str,
    ) -> Result<Vec<u8>, Error> {
        self.mac(
            role,
            version,
            b"subject",
            &[guild.as_bytes(), subject.as_bytes()],
        )
    }
}
/// Two independently provisioned secrets, identical key bytes across versions
/// or roles are rejected. A missing/invalid ring cannot authorize new grants.
pub fn initialize(actor: &str, creator: &str) -> Result<(), Error> {
    let mut used = BTreeSet::new();
    let actor = Ring::parse(actor, &mut used)?;
    let creator = Ring::parse(creator, &mut used)?;
    KEYS.set(Keys { actor, creator })
        .map_err(|_| Error::Forbidden)
}

/// Operation-scoped I2 binding, distinct from grant-event lookup and MAC
/// purposes. Pin the original version for a resumed operation.
pub(crate) fn intent_binding(
    creator: bool,
    version: Option<i32>,
    guild: &str,
    subject: &str,
    op: Uuid,
    purpose: &[u8],
    facts: &[u8],
) -> Result<(i32, String), Error> {
    let keys = KEYS.get().ok_or(Error::Forbidden)?;
    let (role, ring) = if creator {
        (Role::Creator, &keys.creator)
    } else {
        (Role::Actor, &keys.actor)
    };
    let version = version.unwrap_or(ring.active);
    let tag = ring.mac(
        role,
        version,
        b"submission-intent-v1",
        &[
            purpose,
            guild.as_bytes(),
            subject.as_bytes(),
            op.as_bytes(),
            facts,
        ],
    )?;
    let encoded = tag.iter().map(|b| format!("{b:02x}")).collect::<String>();
    Ok((version, encoded))
}

#[derive(sqlx::FromRow)]
struct Event {
    actor_id: Option<String>,
    creator_id: Option<String>,
    facts_hash: Vec<u8>,
    actor_erased: Option<DateTime<Utc>>,
    creator_erased: Option<DateTime<Utc>>,
}
const EVENT_QUERY:&str="SELECT e.actor_id,e.creator_id,
 sha256(convert_to(jsonb_build_array(e.guild_id,e.event_id,e.grant_id,e.kind,e.mode,e.license_version,
 encode(l.wording_hash,'hex'),extract(epoch FROM e.effective_from),extract(epoch FROM e.history_from),
 extract(epoch FROM e.occurred_at),e.revision,e.scope_source_id)::text,'UTF8')) AS facts_hash,
 (SELECT last_erased_at FROM community_clips.erased_subjects WHERE subject_hash=community_clips.subject_hash(e.actor_id) AND e.occurred_at<=last_erased_at) AS actor_erased,
 (SELECT last_erased_at FROM community_clips.erased_subjects WHERE subject_hash=community_clips.subject_hash(e.creator_id) AND e.occurred_at<=last_erased_at) AS creator_erased
 FROM community_clips.grant_events e JOIN community_clips.license_versions l ON (e.guild_id,e.license_version)=(l.guild_id,l.version)
 WHERE e.guild_id=$1 AND e.event_id=$2";

fn evidence_tags(
    ring: &Ring,
    role: Role,
    version: i32,
    guild: &str,
    event: Uuid,
    subject: Option<&str>,
    facts: &[u8],
) -> Result<(&'static str, Option<Vec<u8>>, Vec<u8>), Error> {
    let kind = match subject {
        None => "absent",
        Some(s) if s.starts_with("system:") => "system",
        Some(_) => "person",
    };
    // A system actor is not a fabricated user or a creator lookup tag.
    let subject_tag = if kind == "person" {
        Some(ring.subject(role, version, guild, subject.ok_or(Error::Invalid)?)?)
    } else {
        None
    };
    let binding = ring.mac(
        role,
        version,
        b"event",
        &[
            guild.as_bytes(),
            event.as_bytes(),
            facts,
            kind.as_bytes(),
            subject_tag.as_deref().unwrap_or(&[]),
            subject
                .filter(|_| kind == "system")
                .unwrap_or("")
                .as_bytes(),
        ],
    )?;
    Ok((kind, subject_tag, binding))
}

async fn project_role(
    tx: &mut Transaction<'_, Postgres>,
    ring: &Ring,
    role: Role,
    guild: &str,
    event: Uuid,
    subject: Option<&str>,
    facts: &[u8],
    erased: Option<DateTime<Utc>>,
) -> Result<(), Error> {
    let version = ring.active;
    let (kind, subject_tag, binding) =
        evidence_tags(ring, role, version, guild, event, subject, facts)?;
    let table = role.table();
    let insert=format!("INSERT INTO {table}(guild_id,event_id,key_version,identity_kind,subject_tag,event_tag,facts_hash,erasure_requested_at)
        VALUES($1,$2,$3,$4,$5,$6,$7,$8) ON CONFLICT DO NOTHING");
    sqlx::query(&insert)
        .bind(guild)
        .bind(event)
        .bind(version)
        .bind(kind)
        .bind(&subject_tag)
        .bind(&binding)
        .bind(facts)
        .bind(erased)
        .execute(&mut **tx)
        .await
        .map_err(db)?;
    let check=format!("SELECT EXISTS(SELECT 1 FROM {table} WHERE guild_id=$1 AND event_id=$2 AND key_version=$3
      AND identity_kind=$4 AND subject_tag IS NOT DISTINCT FROM $5 AND event_tag=$6 AND facts_hash=$7)");
    let valid: bool = sqlx::query_scalar(&check)
        .bind(guild)
        .bind(event)
        .bind(version)
        .bind(kind)
        .bind(subject_tag)
        .bind(binding)
        .bind(facts)
        .fetch_one(&mut **tx)
        .await
        .map_err(db)?;
    if !valid {
        return Err(Error::Rights);
    }
    Ok(())
}
/// Called inside the same transaction as a new grant/receipt, after inserting
/// its immutable event. Safety revocations can instead be projected later.
pub async fn project_event(
    tx: &mut Transaction<'_, Postgres>,
    guild: &str,
    event: Uuid,
) -> Result<(), Error> {
    let keys = KEYS.get().ok_or(Error::Forbidden)?;
    let row: Event = sqlx::query_as(EVENT_QUERY)
        .bind(guild)
        .bind(event)
        .fetch_optional(&mut **tx)
        .await
        .map_err(db)?
        .ok_or(Error::NotFound)?;
    for (role, ring, subject, erased) in [
        (
            Role::Actor,
            &keys.actor,
            row.actor_id.as_deref(),
            row.actor_erased,
        ),
        (
            Role::Creator,
            &keys.creator,
            row.creator_id.as_deref(),
            row.creator_erased,
        ),
    ] {
        if subject == Some(format!("erased:{}:{event}", role.name()).as_str()) {
            // An erased identifier is not recoverable or rekeyable. Its original
            // key versions must remain available for verification and lookup.
            verify_role(tx, ring, role, guild, event, subject, &row.facts_hash).await?;
        } else {
            project_role(
                tx,
                ring,
                role,
                guild,
                event,
                subject,
                &row.facts_hash,
                erased,
            )
            .await?;
        }
    }
    Ok(())
}
/// Verify every stored key version, not just the presence of a projection.
pub async fn verify_event(
    tx: &mut Transaction<'_, Postgres>,
    guild: &str,
    event: Uuid,
) -> Result<(), Error> {
    let keys = KEYS.get().ok_or(Error::Forbidden)?;
    let row: Event = sqlx::query_as(EVENT_QUERY)
        .bind(guild)
        .bind(event)
        .fetch_optional(&mut **tx)
        .await
        .map_err(db)?
        .ok_or(Error::NotFound)?;
    for (role, ring, subject) in [
        (Role::Actor, &keys.actor, row.actor_id.as_deref()),
        (Role::Creator, &keys.creator, row.creator_id.as_deref()),
    ] {
        verify_role(tx, ring, role, guild, event, subject, &row.facts_hash).await?;
    }
    Ok(())
}

async fn verify_role(
    tx: &mut Transaction<'_, Postgres>,
    ring: &Ring,
    role: Role,
    guild: &str,
    event: Uuid,
    subject: Option<&str>,
    facts_hash: &[u8],
) -> Result<(), Error> {
    let minimized = subject == Some(format!("erased:{}:{event}", role.name()).as_str());
    let receipt: Option<i32> = sqlx::query_scalar(
        "SELECT key_version FROM community_clips.grant_minimization_receipts WHERE guild_id=$1 AND event_id=$2 AND role=$3")
        .bind(guild).bind(event).bind(role.name()).fetch_optional(&mut **tx).await.map_err(db)?;
    if minimized != receipt.is_some() {
        return Err(Error::Rights);
    }
    let q = format!(
        "SELECT key_version,identity_kind,subject_tag,event_tag,facts_hash FROM {} WHERE guild_id=$1 AND event_id=$2",
        role.table()
    );
    let projections: Vec<(i32, String, Option<Vec<u8>>, Vec<u8>, Vec<u8>)> = sqlx::query_as(&q)
        .bind(guild)
        .bind(event)
        .fetch_all(&mut **tx)
        .await
        .map_err(db)?;
    if projections.is_empty() || receipt.is_some_and(|v| !projections.iter().any(|p| p.0 == v)) {
        return Err(Error::Rights);
    }
    for (version, kind, subject_tag, event_tag, facts) in projections {
        let (expected_kind, expected_subject, expected_event) = if minimized {
            let tag = subject_tag
                .as_deref()
                .filter(|t| t.len() == 32)
                .ok_or(Error::Rights)?;
            let binding = ring.mac(
                role,
                version,
                b"event",
                &[
                    guild.as_bytes(),
                    event.as_bytes(),
                    facts_hash,
                    b"person",
                    tag,
                    b"",
                ],
            )?;
            ("person", subject_tag.clone(), binding)
        } else {
            evidence_tags(ring, role, version, guild, event, subject, facts_hash)?
        };
        if kind != expected_kind
            || subject_tag != expected_subject
            || event_tag != expected_event
            || facts.as_slice() != facts_hash
        {
            return Err(Error::Rights);
        }
    }
    Ok(())
}

pub async fn verify_grant(
    tx: &mut Transaction<'_, Postgres>,
    guild: &str,
    grant: Uuid,
) -> Result<(), Error> {
    let event: Uuid = sqlx::query_scalar("SELECT event_id FROM community_clips.grant_events WHERE guild_id=$1 AND grant_id=$2 AND kind='grant'")
        .bind(guild).bind(grant).fetch_optional(&mut **tx).await.map_err(db)?.ok_or(Error::NotFound)?;
    verify_event(tx, guild, event).await
}
/// Resume on missing active-version projections. Do not advance a cursor past
/// failed events; existing immutable events and new concurrent writes stay visible.
pub async fn backfill_batch(pool: &PgPool, limit: i64) -> Result<usize, Error> {
    let keys = KEYS.get().ok_or(Error::Forbidden)?;
    let mut tx = pool.begin().await.map_err(db)?;
    sqlx::query("SELECT community_clips.lock_privacy_fence()")
        .execute(&mut *tx)
        .await
        .map_err(db)?;
    let ids:Vec<(String,Uuid)>=sqlx::query_as("SELECT e.guild_id,e.event_id FROM community_clips.grant_events e
      WHERE (NOT EXISTS(SELECT 1 FROM community_clips.grant_minimization_receipts m WHERE (m.guild_id,m.event_id,m.role)=(e.guild_id,e.event_id,'actor'))
             AND NOT EXISTS(SELECT 1 FROM community_clips.grant_actor_evidence a WHERE (a.guild_id,a.event_id,a.key_version)=(e.guild_id,e.event_id,$1)))
         OR (NOT EXISTS(SELECT 1 FROM community_clips.grant_minimization_receipts m WHERE (m.guild_id,m.event_id,m.role)=(e.guild_id,e.event_id,'creator'))
             AND NOT EXISTS(SELECT 1 FROM community_clips.grant_creator_evidence c WHERE (c.guild_id,c.event_id,c.key_version)=(e.guild_id,e.event_id,$2)))
      ORDER BY e.guild_id,e.event_id LIMIT $3").bind(keys.actor.active).bind(keys.creator.active).bind(limit.clamp(1,100))
      .fetch_all(&mut *tx).await.map_err(db)?;
    for (g, e) in &ids {
        project_event(&mut tx, g, *e).await?;
        verify_event(&mut tx, g, *e).await?;
    }
    tx.commit().await.map_err(db)?;
    Ok(ids.len())
}

/// Restricted minimization worker. The connection must belong to the
/// dedicated minimizer principal, and no policy is active by default.
/// Verify both roles cryptographically before the identity-only SQL contract.
pub async fn minimize_erased_batch(pool: &PgPool, limit: i64) -> Result<usize, Error> {
    let keys = KEYS.get().ok_or(Error::Forbidden)?;
    let mut tx = pool.begin().await.map_err(db)?;
    sqlx::query("SELECT community_clips.lock_privacy_fence()")
        .execute(&mut *tx)
        .await
        .map_err(db)?;
    let mut count = 0;
    for (role, ring) in [(Role::Actor, &keys.actor), (Role::Creator, &keys.creator)] {
        let column = match role {
            Role::Actor => "actor_id",
            Role::Creator => "creator_id",
        };
        let q = format!("SELECT e.guild_id,e.event_id FROM community_clips.grant_events e
            JOIN community_clips.grant_minimization_policies p ON p.guild_id=e.guild_id AND p.role=$1 AND p.active
            JOIN community_clips.erased_subjects s ON s.subject_hash=community_clips.subject_hash(e.{column})
            JOIN {} x ON (x.guild_id,x.event_id,x.key_version)=(e.guild_id,e.event_id,$2)
            WHERE e.{column} ~ '^(discord|twitch):[1-9][0-9]{{0,19}}$' AND x.erasure_requested_at IS NOT NULL
            AND NOT EXISTS(SELECT 1 FROM community_clips.privacy_deliveries d WHERE d.guild_id=e.guild_id AND d.subject_hash=s.subject_hash AND d.acked_at IS NULL)
            AND NOT EXISTS(SELECT 1 FROM community_clips.retention_holds h WHERE h.guild_id=e.guild_id AND h.object_kind=$1||'_evidence' AND h.expires_at>clock_timestamp())
            AND ($1<>'creator' OR NOT EXISTS(SELECT 1 FROM community_clips.effective_grants g WHERE g.guild_id=e.guild_id AND g.grant_id=e.grant_id AND g.status<>'revoked'))
            ORDER BY e.guild_id,e.event_id LIMIT $3",role.table());
        let ids: Vec<(String, Uuid)> = sqlx::query_as(&q)
            .bind(role.name())
            .bind(ring.active)
            .bind(limit.clamp(1, 100))
            .fetch_all(&mut *tx)
            .await
            .map_err(db)?;
        for (g, e) in ids {
            verify_event(&mut tx, &g, e).await?;
            let row: Event = sqlx::query_as(EVENT_QUERY)
                .bind(&g)
                .bind(e)
                .fetch_one(&mut *tx)
                .await
                .map_err(db)?;
            let subject = match role {
                Role::Actor => row.actor_id.as_deref(),
                Role::Creator => row.creator_id.as_deref(),
            };
            let (_, tag, binding) =
                evidence_tags(ring, role, ring.active, &g, e, subject, &row.facts_hash)?;
            let ok: bool = sqlx::query_scalar(
                "SELECT community_clips.minimize_grant_identity($1,$2,$3,$4,$5,$6,$7)",
            )
            .bind(&g)
            .bind(e)
            .bind(role.name())
            .bind(ring.active)
            .bind(tag.ok_or(Error::Rights)?)
            .bind(binding)
            .bind(row.facts_hash)
            .fetch_one(&mut *tx)
            .await
            .map_err(db)?;
            if ok {
                verify_event(&mut tx, &g, e).await?;
                count += 1;
            }
        }
    }
    tx.commit().await.map_err(db)?;
    Ok(count)
}

/// Projection-level erasure disposition. Existing raw event association is
/// used only while the additive schema is in expand. This does NOT revoke a
/// creator merely because a different actor requested erasure.
pub async fn mark_erased(tx: &mut Transaction<'_, Postgres>, subject: &str) -> Result<(), Error> {
    for role in [Role::Actor, Role::Creator] {
        let table = role.table();
        let column = match role {
            Role::Actor => "actor_id",
            Role::Creator => "creator_id",
        };
        let q=format!("UPDATE {table} p SET erasure_requested_at=COALESCE(p.erasure_requested_at,clock_timestamp())
          FROM community_clips.grant_events e WHERE (p.guild_id,p.event_id)=(e.guild_id,e.event_id) AND e.{column}=$1");
        sqlx::query(&q)
            .bind(subject)
            .execute(&mut **tx)
            .await
            .map_err(db)?;
    }
    Ok(())
}
/// Minimal role-specific authenticated subject lookup; no digest or other
/// participant identity is included. Raw fallback only during expand.
pub async fn export_subject(pool: &PgPool, subject: &str) -> Result<Vec<serde_json::Value>, Error> {
    let mut tx = pool.begin().await.map_err(db)?;
    sqlx::query("SELECT community_clips.lock_privacy_read_fence()")
        .execute(&mut *tx)
        .await
        .map_err(db)?;
    let result = export_subject_in_transaction(&mut tx, subject).await?;
    tx.commit().await.map_err(db)?;
    Ok(result)
}

pub async fn export_subject_in_transaction(
    tx: &mut Transaction<'_, Postgres>,
    subject: &str,
) -> Result<Vec<serde_json::Value>, Error> {
    sqlx::query("SELECT community_clips.lock_privacy_read_fence()")
        .execute(&mut **tx)
        .await
        .map_err(db)?;
    if !sqlx::query_scalar::<_, bool>("SELECT community_clips.privacy_restore_ready()")
        .fetch_one(&mut **tx)
        .await
        .map_err(db)?
    {
        return Err(Error::Forbidden);
    }
    let keys = KEYS.get().ok_or(Error::Forbidden)?;
    let guilds: Vec<String> =
        sqlx::query_scalar("SELECT guild_id FROM community_clips.guild_settings")
            .fetch_all(&mut **tx)
            .await
            .map_err(db)?;
    let mut out = Vec::new();
    for (role, ring) in [(Role::Actor, &keys.actor), (Role::Creator, &keys.creator)] {
        let table = role.table();
        let column = match role {
            Role::Actor => "actor_id",
            Role::Creator => "creator_id",
        };
        for g in &guilds {
            let versions: Vec<i32> = ring.keys.keys().copied().collect();
            let tags = versions
                .iter()
                .map(|v| ring.subject(role, *v, g, subject))
                .collect::<Result<Vec<_>, _>>()?;
            let q=format!("SELECT jsonb_build_object('guild_id',e.guild_id,'event_id',e.event_id,'grant_id',e.grant_id,
              'role',$4::text,'kind',e.kind,'license_version',e.license_version,'revision',e.revision,'occurred_at',e.occurred_at)
              FROM community_clips.grant_events e WHERE e.guild_id=$1 AND (e.{column}=$5 OR EXISTS(
                SELECT 1 FROM {table} p JOIN unnest($2::int[],$3::bytea[]) t(v,tag) ON (p.key_version,p.subject_tag)=(t.v,t.tag)
                WHERE (p.guild_id,p.event_id)=(e.guild_id,e.event_id)))");
            let mut rows: Vec<serde_json::Value> = sqlx::query_scalar(&q)
                .bind(g)
                .bind(versions)
                .bind(tags)
                .bind(role.name())
                .bind(subject)
                .fetch_all(&mut **tx)
                .await
                .map_err(db)?;
            for row in &rows {
                let event: Uuid =
                    serde_json::from_value(row["event_id"].clone()).map_err(|_| Error::Storage)?;
                // Legacy events without projections remain readable during expand.
                // Once either projection exists, a partial or corrupt projection fails closed.
                let projected: bool = sqlx::query_scalar("SELECT EXISTS(SELECT 1 FROM community_clips.grant_actor_evidence WHERE guild_id=$1 AND event_id=$2) OR EXISTS(SELECT 1 FROM community_clips.grant_creator_evidence WHERE guild_id=$1 AND event_id=$2)")
                    .bind(g).bind(event).fetch_one(&mut **tx).await.map_err(db)?;
                if projected {
                    verify_event(tx, g, event).await?;
                }
            }
            out.append(&mut rows);
        }
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn evidence_domains_versions_tenants_and_roles_are_distinct() {
        let mut used = BTreeSet::new();
        let actor = Ring::parse(&format!("1;1:{}", "01".repeat(32)), &mut used).unwrap();
        assert!(Ring::parse(&format!("2;2:{}", "01".repeat(32)), &mut used).is_err());
        let creator = Ring::parse(&format!("2;2:{}", "02".repeat(32)), &mut used).unwrap();
        let tag = actor.subject(Role::Actor, 1, "1", "discord:42").unwrap();
        assert_ne!(
            tag,
            actor.subject(Role::Actor, 1, "2", "discord:42").unwrap()
        );
        assert_ne!(
            tag,
            creator
                .subject(Role::Creator, 2, "1", "discord:42")
                .unwrap()
        );
        assert_ne!(
            tag,
            actor.subject(Role::Actor, 1, "1", "discord:43").unwrap()
        );
        assert_ne!(
            actor
                .mac(Role::Actor, 1, b"event", &[b"event-a", &tag])
                .unwrap(),
            actor
                .mac(Role::Actor, 1, b"event", &[b"event-b", &tag])
                .unwrap()
        );
    }
}
