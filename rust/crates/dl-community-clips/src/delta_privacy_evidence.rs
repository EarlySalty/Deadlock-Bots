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
 (SELECT created_at FROM community_clips.erased_subjects WHERE subject_hash=community_clips.subject_hash(e.actor_id)) AS actor_erased,
 (SELECT created_at FROM community_clips.erased_subjects WHERE subject_hash=community_clips.subject_hash(e.creator_id)) AS creator_erased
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

fn minimized_subject(role: Role, event: Uuid, subject: Option<&str>) -> bool {
    subject.is_some_and(|s| s == format!("erased:{}:{event}", role.name()))
}
fn minimization_proof(
    ring: &Ring,
    role: Role,
    version: i32,
    guild: &str,
    event: Uuid,
    rev: i64,
    subject_tag: &[u8],
    event_tag: &[u8],
    facts: &[u8],
) -> Result<Vec<u8>, Error> {
    ring.mac(
        role,
        version,
        b"minimization",
        &[
            guild.as_bytes(),
            event.as_bytes(),
            &rev.to_be_bytes(),
            subject_tag,
            event_tag,
            facts,
        ],
    )
}
async fn verify_minimized(
    tx: &mut Transaction<'_, Postgres>,
    ring: &Ring,
    role: Role,
    guild: &str,
    event: Uuid,
    facts: &[u8],
) -> Result<(), Error> {
    let (version,revision,subject_tag,event_tag,proof):(i32,i64,Vec<u8>,Vec<u8>,Vec<u8>)=sqlx::query_as(
        "SELECT key_version,policy_revision,subject_tag,event_tag,proof FROM community_clips.grant_minimization_receipts WHERE guild_id=$1 AND event_id=$2 AND role=$3")
        .bind(guild).bind(event).bind(role.name()).fetch_optional(&mut **tx).await.map_err(db)?.ok_or(Error::Rights)?;
    if proof
        != minimization_proof(
            ring,
            role,
            version,
            guild,
            event,
            revision,
            &subject_tag,
            &event_tag,
            facts,
        )?
    {
        return Err(Error::Rights);
    }
    let q = format!(
        "SELECT key_version,identity_kind,subject_tag,event_tag,facts_hash FROM {} WHERE guild_id=$1 AND event_id=$2",
        role.table()
    );
    let rows: Vec<(i32, String, Option<Vec<u8>>, Vec<u8>, Vec<u8>)> = sqlx::query_as(&q)
        .bind(guild)
        .bind(event)
        .fetch_all(&mut **tx)
        .await
        .map_err(db)?;
    let mut found = false;
    for (v, kind, tag, binding, stored_facts) in rows {
        let tag = tag.ok_or(Error::Rights)?;
        if kind != "person"
            || stored_facts != facts
            || binding
                != ring.mac(
                    role,
                    v,
                    b"event",
                    &[
                        guild.as_bytes(),
                        event.as_bytes(),
                        facts,
                        b"person",
                        &tag,
                        b"",
                    ],
                )?
        {
            return Err(Error::Rights);
        }
        if v == version && tag == subject_tag && binding == event_tag {
            found = true;
        }
    }
    if !found {
        return Err(Error::Rights);
    }
    Ok(())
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
    if minimized_subject(role, event, subject) {
        return verify_minimized(tx, ring, role, guild, event, facts).await;
    }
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
    project_role(
        tx,
        &keys.actor,
        Role::Actor,
        guild,
        event,
        row.actor_id.as_deref(),
        &row.facts_hash,
        row.actor_erased,
    )
    .await?;
    project_role(
        tx,
        &keys.creator,
        Role::Creator,
        guild,
        event,
        row.creator_id.as_deref(),
        &row.facts_hash,
        row.creator_erased,
    )
    .await?;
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
        if minimized_subject(role, event, subject) {
            verify_minimized(tx, ring, role, guild, event, &row.facts_hash).await?;
            continue;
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
        if projections.is_empty() {
            return Err(Error::Rights);
        }
        for (version, kind, subject_tag, event_tag, facts) in projections {
            let (expected_kind, expected_subject, expected_event) =
                evidence_tags(ring, role, version, guild, event, subject, &row.facts_hash)?;
            if kind != expected_kind
                || subject_tag != expected_subject
                || event_tag != expected_event
                || facts != row.facts_hash
            {
                return Err(Error::Rights);
            }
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
      WHERE ((e.actor_id IS NULL OR e.actor_id NOT LIKE 'erased:actor:%') AND NOT EXISTS(SELECT 1 FROM community_clips.grant_actor_evidence a WHERE (a.guild_id,a.event_id,a.key_version)=(e.guild_id,e.event_id,$1)))
         OR ((e.creator_id IS NULL OR e.creator_id NOT LIKE 'erased:creator:%') AND NOT EXISTS(SELECT 1 FROM community_clips.grant_creator_evidence c WHERE (c.guild_id,c.event_id,c.key_version)=(e.guild_id,e.event_id,$2)))
      ORDER BY e.guild_id,e.event_id LIMIT $3").bind(keys.actor.active).bind(keys.creator.active).bind(limit.clamp(1,100))
      .fetch_all(&mut *tx).await.map_err(db)?;
    for (g, e) in &ids {
        project_event(&mut tx, g, *e).await?;
        verify_event(&mut tx, g, *e).await?;
    }
    tx.commit().await.map_err(db)?;
    Ok(ids.len())
}

/// The separate, approved minimizer role may process already-erased events.
/// Missing Legal policy, missing key version or mismatched evidence keeps raw
/// evidence protected and pending. No general runtime UPDATE is granted.
pub async fn minimize_erased_batch(pool: &PgPool, limit: i64) -> Result<usize, Error> {
    let keys = KEYS.get().ok_or(Error::Forbidden)?;
    let mut tx = pool.begin().await.map_err(db)?;
    sqlx::query("SELECT community_clips.lock_privacy_fence()")
        .execute(&mut *tx)
        .await
        .map_err(db)?;
    let candidates:Vec<(String,Uuid,String,String,i64)>=sqlx::query_as(
        "SELECT e.guild_id,e.event_id,p.role,CASE WHEN p.role='actor' THEN e.actor_id ELSE e.creator_id END,p.revision
        FROM community_clips.grant_events e CROSS JOIN community_clips.grant_minimization_policy p
        WHERE p.enabled AND p.approved_at IS NOT NULL
        AND EXISTS(SELECT 1 FROM community_clips.erased_subjects x WHERE x.subject_hash=community_clips.subject_hash(CASE WHEN p.role='actor' THEN e.actor_id ELSE e.creator_id END))
        AND NOT EXISTS(SELECT 1 FROM community_clips.grant_minimization_receipts r WHERE (r.guild_id,r.event_id,r.role)=(e.guild_id,e.event_id,p.role))
        AND (p.role='actor' OR NOT EXISTS(SELECT 1 FROM community_clips.effective_grants g WHERE (g.guild_id,g.grant_id)=(e.guild_id,e.grant_id) AND g.status='active'))
        AND ((p.role='actor' AND EXISTS(SELECT 1 FROM community_clips.grant_actor_evidence a WHERE (a.guild_id,a.event_id)=(e.guild_id,e.event_id) AND a.identity_kind='person' AND a.erasure_requested_at IS NOT NULL))
          OR (p.role='creator' AND EXISTS(SELECT 1 FROM community_clips.grant_creator_evidence c WHERE (c.guild_id,c.event_id)=(e.guild_id,e.event_id) AND c.identity_kind='person' AND c.erasure_requested_at IS NOT NULL)))
        ORDER BY e.guild_id,e.event_id,p.role LIMIT $1")
        .bind(limit.clamp(1,100)).fetch_all(&mut *tx).await.map_err(db)?;
    for (guild, event, which, subject, revision) in &candidates {
        verify_event(&mut tx, guild, *event).await?;
        let (role, ring) = match which.as_str() {
            "actor" => (Role::Actor, &keys.actor),
            "creator" => (Role::Creator, &keys.creator),
            _ => return Err(Error::Storage),
        };
        let row: Event = sqlx::query_as(EVENT_QUERY)
            .bind(guild)
            .bind(event)
            .fetch_one(&mut *tx)
            .await
            .map_err(db)?;
        let q = format!(
            "SELECT key_version,subject_tag,event_tag FROM {} WHERE guild_id=$1 AND event_id=$2 AND identity_kind='person' AND erasure_requested_at IS NOT NULL ORDER BY key_version DESC LIMIT 1",
            role.table()
        );
        let (version, tag, event_tag): (i32, Vec<u8>, Vec<u8>) = sqlx::query_as(&q)
            .bind(guild)
            .bind(event)
            .fetch_optional(&mut *tx)
            .await
            .map_err(db)?
            .ok_or(Error::Rights)?;
        let proof = minimization_proof(
            ring,
            role,
            version,
            guild,
            *event,
            *revision,
            &tag,
            &event_tag,
            &row.facts_hash,
        )?;
        let applied: bool = sqlx::query_scalar(
            "SELECT community_clips.minimize_grant_identity($1,$2,$3,$4,$5,$6,$7,$8,$9)",
        )
        .bind(guild)
        .bind(event)
        .bind(which)
        .bind(subject)
        .bind(revision)
        .bind(version)
        .bind(tag)
        .bind(event_tag)
        .bind(proof)
        .fetch_one(&mut *tx)
        .await
        .map_err(db)?;
        if !applied {
            return Err(Error::Rights);
        }
        verify_event(&mut tx, guild, *event).await?;
    }
    tx.commit().await.map_err(db)?;
    Ok(candidates.len())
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
