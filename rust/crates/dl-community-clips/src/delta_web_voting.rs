//! Website voting. All data changes use the same privacy and guild locks as
//! editorial/rights operations. Neither the browser nor an outbox hint may
//! assert publication visibility, candidate identity or voter identity.
use super::{
    db,
    delta_web_permissions::{check_actor, Action},
    Store,
};
use crate::{
    contract::{Error, Snowflake},
    rights::Actor,
};
use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use sqlx::{Postgres, Transaction};
use uuid::Uuid;

#[derive(Debug, Clone, Copy, Deserialize, Serialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum TieRule {
    SharedRank,
    PublicationPosition,
}
impl TieRule {
    fn parse(v: &str) -> Result<Self, Error> {
        match v {
            "shared_rank" => Ok(Self::SharedRank),
            "publication_position" => Ok(Self::PublicationPosition),
            _ => Err(Error::Storage),
        }
    }
}
#[derive(Debug, Serialize, PartialEq, Eq)]
pub struct Rank {
    pub clip_id: Uuid,
    pub position: i32,
    pub votes: i64,
    pub rank: usize,
}
fn rank(mut rows: Vec<(Uuid, i32, i64)>, rule: TieRule) -> Vec<Rank> {
    rows.sort_by(|a, b| b.2.cmp(&a.2).then_with(|| a.1.cmp(&b.1)));
    let mut previous = None;
    let mut last_rank = 0;
    rows.into_iter()
        .enumerate()
        .map(|(i, (clip_id, position, votes))| {
            if rule == TieRule::PublicationPosition || previous != Some(votes) {
                last_rank = i + 1;
            }
            previous = Some(votes);
            Rank {
                clip_id,
                position,
                votes,
                rank: last_rank,
            }
        })
        .collect()
}
/// Must be implemented by PRIVACY, with protected key custody, purpose/contest
/// separation, stable replay across rotation and erasure under the same fence.
/// No default/test key in product. Never deserialize a voter key from HTTP.
#[async_trait::async_trait]
pub trait VoterIdentity: Send + Sync {
    /// Must return an approved positive key version; never from client input.
    async fn active_key_version(&self) -> Result<i32, Error>;
    async fn voter_key(
        &self,
        tx: &mut Transaction<'_, Postgres>,
        actor: &Actor,
        contest: Uuid,
        key_version: i32,
    ) -> Result<[u8; 32], Error>;
}
/// A concrete protected identity adapter. Key bytes are injected through the
/// authorized secret manager by QA; never serialized, logged or derived from
/// a public identifier. A contest pins a key version for its whole lifetime.
pub struct VoterKeys {
    active: i32,
    keys: std::collections::BTreeMap<i32, [u8; 32]>,
}
impl VoterKeys {
    pub fn new(
        active: i32,
        keys: std::collections::BTreeMap<i32, [u8; 32]>,
    ) -> Result<Self, Error> {
        if active <= 0
            || !keys.contains_key(&active)
            || keys.keys().any(|v| *v <= 0)
            || keys
                .values()
                .collect::<std::collections::BTreeSet<_>>()
                .len()
                != keys.len()
        {
            return Err(Error::Storage);
        }
        Ok(Self { active, keys })
    }
    fn derive(
        &self,
        guild: &str,
        subject: &str,
        contest: Uuid,
        version: i32,
    ) -> Result<[u8; 32], Error> {
        use hmac::{Hmac, Mac};
        let key = self.keys.get(&version).ok_or(Error::Storage)?;
        let mut mac = Hmac::<sha2::Sha256>::new_from_slice(key).map_err(|_| Error::Storage)?;
        // All identifiers use unambiguous canonical encodings and a dedicated
        // purpose. The same user in another contest/tenant is unlinkable.
        mac.update(b"ccs:web-vote:v1\0");
        mac.update(&version.to_be_bytes());
        mac.update(guild.as_bytes());
        mac.update(b"\0");
        mac.update(subject.as_bytes());
        mac.update(b"\0");
        mac.update(contest.as_bytes());
        Ok(mac.finalize().into_bytes().into())
    }
    /// I3 integration hook, called exclusively inside PRIVACY's existing
    /// exclusive subject/guild transaction. Missing historical keys are a
    /// retryable erasure blocker, never a silent success. No raw subject
    /// enters the ballot table or the return value.
    pub async fn erase_ballots(
        &self,
        tx: &mut Transaction<'_, Postgres>,
        guild: &str,
        subject: &str,
    ) -> Result<u64, Error> {
        if !subject.strip_prefix("discord:").is_some_and(|id| {
            id.parse::<u64>()
                .is_ok_and(|n| n > 0 && n.to_string() == id)
        }) {
            return Err(Error::Invalid);
        }
        let contests:Vec<(Uuid,i32)>=sqlx::query_as("SELECT contest_id,voter_key_version FROM community_clips.web_vote_contests WHERE guild_id=$1")
            .bind(guild).fetch_all(&mut **tx).await.map_err(db)?;
        // Compute every required key before removing any row. Transaction
        // rollback still protects the caller if a later statement fails.
        let keyed = contests
            .into_iter()
            .map(|(id, v)| Ok((id, self.derive(guild, subject, id, v)?)))
            .collect::<Result<Vec<_>, Error>>()?;
        let mut count = 0u64;
        for (id, key) in keyed {
            let removed=sqlx::query("DELETE FROM community_clips.web_vote_ballots WHERE guild_id=$1 AND contest_id=$2 AND voter_key=$3")
                .bind(guild).bind(id).bind(key.as_slice()).execute(&mut **tx).await.map_err(db)?.rows_affected();
            if removed > 0 {
                // Do not disclose an immutable pre-erasure aggregate where a
                // small electorate might permit inference of the removed vote.
                sqlx::query("UPDATE community_clips.web_vote_contests SET tally_redacted=true WHERE guild_id=$1 AND contest_id=$2 AND state='finalized'")
                    .bind(guild).bind(id).execute(&mut **tx).await.map_err(db)?;
            }
            count = count.checked_add(removed).ok_or(Error::Storage)?;
        }
        Ok(count)
    }
}
#[async_trait::async_trait]
impl VoterIdentity for VoterKeys {
    async fn active_key_version(&self) -> Result<i32, Error> {
        Ok(self.active)
    }
    async fn voter_key(
        &self,
        tx: &mut Transaction<'_, Postgres>,
        actor: &Actor,
        contest: Uuid,
        version: i32,
    ) -> Result<[u8; 32], Error> {
        member_gate(tx, actor).await?;
        self.derive(
            actor.guild_id.as_str(),
            actor.actor_id.as_str(),
            contest,
            version,
        )
    }
}
fn member(actor: &Actor, guild: &Snowflake) -> Result<(), Error> {
    if &actor.guild_id != guild {
        return Err(Error::NotFound);
    }
    let id = actor
        .discord_user_id
        .as_ref()
        .ok_or(Error::Unauthenticated)?
        .as_str();
    if !actor.member || actor.actor_id.as_str() != format!("discord:{id}") {
        return Err(Error::Forbidden);
    }
    Ok(())
}
async fn member_gate(tx: &mut Transaction<'_, Postgres>, actor: &Actor) -> Result<(), Error> {
    member(actor, &actor.guild_id)?;
    let enabled: bool=sqlx::query_scalar("SELECT enabled AND community_clips.privacy_restore_ready() AND NOT EXISTS(SELECT 1 FROM community_clips.erased_subjects WHERE subject_hash=community_clips.subject_hash($2)) AND NOT EXISTS(SELECT 1 FROM core.user_privacy WHERE user_id=$3 AND (opted_out OR deleted_at IS NOT NULL)) FROM community_clips.guild_settings WHERE guild_id=$1")
        .bind(actor.guild_id.as_str()).bind(actor.actor_id.as_str()).bind(actor.discord_user_id.as_ref().ok_or(Error::Unauthenticated)?.as_str().parse::<i64>().map_err(|_|Error::Forbidden)?).fetch_one(&mut **tx).await.map_err(db)?;
    if !enabled {
        return Err(Error::Forbidden);
    }
    Ok(())
}
/// Exact durable public event, not client-supplied video state or a scheduling
/// intent. A new event must match the authoritative current publication tuple.
pub async fn open_from_confirmation(
    store: &Store,
    actor: &Actor,
    publication: Uuid,
    event: Uuid,
    generation: i64,
    policy: i64,
    key_version: i32,
) -> Result<Uuid, Error> {
    if generation <= 0 || publication.is_nil() || event.is_nil() || policy <= 0 || key_version <= 0
    {
        return Err(Error::Invalid);
    }
    let g = actor.guild_id.as_str();
    let mut tx = store.lock(&actor.guild_id).await?;
    check_actor(&mut tx, g, actor, Action::VoteManage).await?;
    // The management API cannot manufacture a second voting mode for a
    // previously native announcement or bypass evidence-bound cutover.
    let pinned: bool = sqlx::query_scalar("SELECT EXISTS(SELECT 1 FROM community_clips.web_vote_dispatch_modes WHERE guild_id=$1 AND publication_id=$2 AND mode='web' AND confirmation_event=$3 AND policy_version=$4)")
        .bind(g).bind(publication).bind(event).bind(policy).fetch_one(&mut *tx).await.map_err(db)?;
    if !pinned {
        return Err(Error::Rights);
    }
    let id = open_locked(
        &mut tx,
        g,
        publication,
        event,
        generation,
        policy,
        key_version,
    )
    .await?
    .ok_or(Error::Rights)?;
    tx.commit().await.map_err(db)?;
    Ok(id)
}
async fn open_locked(
    tx: &mut Transaction<'_, Postgres>,
    g: &str,
    publication: Uuid,
    event: Uuid,
    generation: i64,
    policy: i64,
    key_version: i32,
) -> Result<Option<Uuid>, Error> {
    let proof: Option<(String,DateTime<Utc>)>=sqlx::query_as("SELECT p.manifest_hash,k.public_at FROM community_clips.publications p JOIN community_clips.publication_intents i USING(guild_id,publication_id) JOIN community_clips.publication_public_confirmations k USING(guild_id,publication_id) WHERE p.guild_id=$1 AND p.publication_id=$2 AND p.lease_generation=$3 AND k.generation=p.lease_generation AND k.video_id=p.video_id AND k.content_identity=i.content_identity AND p.state='public' AND p.privacy='public' AND p.public_url IS NOT NULL AND k.public_at<=clock_timestamp() AND k.event_id=$4 AND NOT EXISTS(SELECT 1 FROM community_clips.publication_quarantines q WHERE q.guild_id=p.guild_id AND q.publication_id=p.publication_id AND q.released_at IS NULL)")
        .bind(g).bind(publication).bind(generation).bind(event).fetch_optional(&mut **tx).await.map_err(db)?;
    let (manifest_hash, confirmed_at) = proof.ok_or(Error::Rights)?;
    let previous:Option<(Uuid,Uuid,i64,i32)>=sqlx::query_as("SELECT contest_id,confirmation_event,policy_version,voter_key_version FROM community_clips.web_vote_contests WHERE guild_id=$1 AND publication_id=$2 AND generation=$3")
        .bind(g).bind(publication).bind(generation).fetch_optional(&mut **tx).await.map_err(db)?;
    if let Some((id, e, p, k)) = previous {
        // Key rotation never rewrites the key version pinned by an existing contest.
        if (e, p) != (event, policy) || k <= 0 {
            return Err(Error::Rights);
        }
        return Ok(Some(id));
    }
    let duration: i32=sqlx::query_scalar("SELECT duration_seconds FROM community_clips.web_vote_policies WHERE guild_id=$1 AND version=$2 AND approved_at<=clock_timestamp()")
        .bind(g).bind(policy).fetch_optional(&mut **tx).await.map_err(db)?.ok_or(Error::Forbidden)?;
    let candidates: Vec<(Uuid,i32,Uuid)>=sqlx::query_as("SELECT i.clip_id,min(i.position),c.grant_id FROM community_clips.publication_items i JOIN community_clips.guild_clips c ON (c.guild_id,c.clip_id,c.grant_id)=(i.guild_id,i.clip_id,i.grant_id) JOIN community_clips.effective_grants e ON (e.guild_id,e.grant_id)=(i.guild_id,i.grant_id) WHERE i.guild_id=$1 AND i.publication_id=$2 AND c.rights='active' AND e.status='active' AND i.grant_revision=e.revision AND community_clips.grant_attestation_ok(c.guild_id,c.grant_id) GROUP BY i.clip_id,c.grant_id ORDER BY min(i.position)")
        .bind(g).bind(publication).fetch_all(&mut **tx).await.map_err(db)?;
    let candidates = verified_candidates(tx, g, candidates).await?;
    if candidates.len() < 2 {
        return Ok(None);
    }
    let closes = confirmed_at
        .checked_add_signed(chrono::Duration::seconds(i64::from(duration)))
        .ok_or(Error::Storage)?;
    let now: DateTime<Utc> = sqlx::query_scalar("SELECT clock_timestamp()")
        .fetch_one(&mut **tx)
        .await
        .map_err(db)?;
    if now >= closes {
        return Ok(None);
    }
    let id = Uuid::new_v4();
    sqlx::query("INSERT INTO community_clips.web_vote_contests(guild_id,contest_id,publication_id,generation,confirmation_event,manifest_hash,policy_version,voter_key_version,opens_at,closes_at) VALUES($1,$2,$3,$4,$5,$6,$7,$8,$9,$9+make_interval(secs=>$10::double precision))")
        .bind(g).bind(id).bind(publication).bind(generation).bind(event).bind(manifest_hash).bind(policy).bind(key_version).bind(confirmed_at).bind(f64::from(duration)).execute(&mut **tx).await.map_err(db)?;
    for (clip, pos) in candidates {
        sqlx::query("INSERT INTO community_clips.web_vote_candidates VALUES($1,$2,$3,$4)")
            .bind(g)
            .bind(id)
            .bind(clip)
            .bind(pos)
            .execute(&mut **tx)
            .await
            .map_err(db)?;
    }
    Ok(Some(id))
}

/// Trusted fanout entry point. No synthetic owner identity, client policy or
/// public URL is authority. The leased announcement, current confirmation and
/// approved cutover select a durable mode in one privacy/guild transaction.
/// A stopped website after cutover defers delivery instead of starting a poll.
pub async fn announcement_mode(
    store: &Store,
    guild: &Snowflake,
    event: Uuid,
    lease_generation: i64,
    identity: Option<&dyn VoterIdentity>,
    host_ready: bool,
) -> Result<bool, Error> {
    let g = guild.as_str();
    let mut tx = store.lock(guild).await?;
    let payload: Value=sqlx::query_scalar("SELECT o.payload FROM community_clips.outbox o JOIN community_clips.guild_settings s USING(guild_id) WHERE o.guild_id=$1 AND o.event_id=$2 AND o.event_type='discord.announce' AND o.lease_generation=$3 AND o.lease_until>clock_timestamp() AND o.delivered_at IS NULL AND NOT o.dead_letter AND s.enabled AND community_clips.privacy_restore_ready() FOR UPDATE OF o")
        .bind(g).bind(event).bind(lease_generation).fetch_optional(&mut *tx).await.map_err(db)?.ok_or(Error::Rights)?;
    let publication: Uuid =
        serde_json::from_value(payload["publication_id"].clone()).map_err(|_| Error::Invalid)?;
    let previous:Option<(Uuid,String,Option<i64>,Option<Uuid>)>=sqlx::query_as("SELECT announcement_event,mode,policy_version,confirmation_event FROM community_clips.web_vote_dispatch_modes WHERE guild_id=$1 AND publication_id=$2")
        .bind(g).bind(publication).fetch_optional(&mut *tx).await.map_err(db)?;
    let (mode, policy, confirmation) = if let Some((old, mode, policy, confirmation)) = previous {
        if old != event {
            return Err(Error::Rights);
        }
        (mode, policy, confirmation)
    } else {
        let approved:Option<i64>=sqlx::query_scalar("SELECT policy_version FROM community_clips.web_vote_cutovers WHERE guild_id=$1 AND approved_at<=clock_timestamp()")
            .bind(g).fetch_optional(&mut *tx).await.map_err(db)?;
        // A legacy native effect must drain under its original body. No
        // second announcement or replacement poll is created at cutover.
        let legacy:bool=sqlx::query_scalar("SELECT EXISTS(SELECT 1 FROM community_clips.discord_effects WHERE guild_id=$1 AND operation=ANY($2::text[]))")
            .bind(g).bind(vec![format!("announce:{publication}"),format!("poll:{publication}")]).fetch_one(&mut *tx).await.map_err(db)?;
        if approved.is_none() || legacy {
            ("native".to_owned(), None, None)
        } else {
            let confirmation:Uuid=sqlx::query_scalar("SELECT k.event_id FROM community_clips.publication_public_confirmations k JOIN community_clips.publications p USING(guild_id,publication_id) JOIN community_clips.publication_intents i USING(guild_id,publication_id) WHERE k.guild_id=$1 AND k.publication_id=$2 AND p.state='public' AND p.privacy='public' AND p.public_url=$3 AND k.video_id=p.video_id AND k.generation=p.lease_generation AND k.content_identity=i.content_identity")
                .bind(g).bind(publication).bind(payload["public_url"].as_str().ok_or(Error::Invalid)?).fetch_optional(&mut *tx).await.map_err(db)?.ok_or(Error::Rights)?;
            ("web".to_owned(), approved, Some(confirmation))
        }
    };
    if mode == "web" {
        if !host_ready {
            return Err(Error::Storage);
        }
        let key = identity.ok_or(Error::Storage)?.active_key_version().await?;
        if key <= 0 {
            return Err(Error::Storage);
        }
        let confirmation = confirmation.ok_or(Error::Storage)?;
        let generation:i64=sqlx::query_scalar("SELECT generation FROM community_clips.publication_public_confirmations WHERE guild_id=$1 AND publication_id=$2 AND event_id=$3")
            .bind(g).bind(publication).bind(confirmation).fetch_optional(&mut *tx).await.map_err(db)?.ok_or(Error::Rights)?;
        // Fewer than two eligible candidates or an elapsed interval means
        // no contest, not a fresh native poll. The website shows no voting.
        open_locked(
            &mut tx,
            g,
            publication,
            confirmation,
            generation,
            policy.ok_or(Error::Storage)?,
            key,
        )
        .await?;
    } else if mode != "native" {
        return Err(Error::Storage);
    }
    sqlx::query("INSERT INTO community_clips.web_vote_dispatch_modes(guild_id,publication_id,announcement_event,mode,policy_version,confirmation_event) VALUES($1,$2,$3,$4,$5,$6) ON CONFLICT(guild_id,publication_id) DO NOTHING")
        .bind(g).bind(publication).bind(event).bind(&mode).bind(policy).bind(confirmation).execute(&mut *tx).await.map_err(db)?;
    tx.commit().await.map_err(db)?;
    Ok(mode == "web")
}
#[derive(sqlx::FromRow)]
struct Contest {
    state: String,
    revision: i64,
    voter_key_version: i32,
    tally_redacted: bool,
    max_choices: i16,
    tie_rule: String,
    opens_at: DateTime<Utc>,
    closes_at: DateTime<Utc>,
    publication_id: Uuid,
    now: DateTime<Utc>,
}
async fn current(tx: &mut Transaction<'_, Postgres>, g: &str, id: Uuid) -> Result<Contest, Error> {
    sqlx::query_as("SELECT c.state,c.revision,c.voter_key_version,c.tally_redacted,c.opens_at,c.closes_at,c.publication_id,r.max_choices,r.tie_rule,clock_timestamp() AS now FROM community_clips.web_vote_contests c JOIN community_clips.web_vote_policies r ON (r.guild_id,r.version)=(c.guild_id,c.policy_version) JOIN community_clips.publications p ON (p.guild_id,p.publication_id)=(c.guild_id,c.publication_id) JOIN community_clips.publication_intents i ON (i.guild_id,i.publication_id)=(p.guild_id,p.publication_id) JOIN community_clips.publication_public_confirmations k ON (k.guild_id,k.publication_id)=(p.guild_id,p.publication_id) WHERE k.event_id=c.confirmation_event AND k.generation=p.lease_generation AND k.video_id=p.video_id AND k.content_identity=i.content_identity AND c.guild_id=$1 AND c.contest_id=$2 AND p.state='public' AND p.privacy='public' AND p.public_url IS NOT NULL AND p.lease_generation=c.generation AND p.manifest_hash=c.manifest_hash AND NOT EXISTS(SELECT 1 FROM community_clips.publication_quarantines q WHERE q.guild_id=p.guild_id AND q.publication_id=p.publication_id AND q.released_at IS NULL)")
        .bind(g).bind(id).fetch_optional(&mut **tx).await.map_err(db)?.ok_or(Error::NotFound)
}
async fn eligible(
    tx: &mut Transaction<'_, Postgres>,
    g: &str,
    id: Uuid,
    pub_id: Uuid,
) -> Result<Vec<(Uuid, i32)>, Error> {
    let rows: Vec<(Uuid, i32, Uuid)> = sqlx::query_as("SELECT DISTINCT v.clip_id,v.position,c.grant_id FROM community_clips.web_vote_candidates v JOIN community_clips.publication_items i ON (i.guild_id,i.clip_id)=(v.guild_id,v.clip_id) JOIN community_clips.guild_clips c ON (c.guild_id,c.clip_id,c.grant_id)=(i.guild_id,i.clip_id,i.grant_id) JOIN community_clips.effective_grants e ON (e.guild_id,e.grant_id)=(i.guild_id,i.grant_id) WHERE v.guild_id=$1 AND v.contest_id=$2 AND i.publication_id=$3 AND c.rights='active' AND e.status='active' AND i.grant_revision=e.revision AND community_clips.grant_attestation_ok(c.guild_id,c.grant_id) ORDER BY v.position")
        .bind(g).bind(id).bind(pub_id).fetch_all(&mut **tx).await.map_err(db)?;
    verified_candidates(tx, g, rows).await
}
// The SQL predicate is necessary but not sufficient: the canonical PRIVACY
// verifier authenticates the grant evidence with its versioned keys. Verify
// each distinct grant inside the existing fenced transaction before using
// candidate IDs or exposing an aggregate. Missing keys fail closed.
async fn verified_candidates(
    tx: &mut Transaction<'_, Postgres>,
    guild: &str,
    rows: Vec<(Uuid, i32, Uuid)>,
) -> Result<Vec<(Uuid, i32)>, Error> {
    let grants: std::collections::BTreeSet<_> = rows.iter().map(|(_, _, grant)| *grant).collect();
    for grant in grants {
        crate::rights::attestation::require_grant(tx, guild, grant).await?;
    }
    Ok(rows.into_iter().map(|(id, pos, _)| (id, pos)).collect())
}
fn selections(mut ids: Vec<Uuid>, max: i16) -> Result<Vec<Uuid>, Error> {
    if ids.is_empty() || ids.len() > usize::try_from(max).map_err(|_| Error::Storage)? {
        return Err(Error::Invalid);
    }
    ids.sort_unstable();
    if ids.windows(2).any(|p| p[0] == p[1]) {
        return Err(Error::Invalid);
    }
    Ok(ids)
}
pub async fn list(store: &Store, actor: &Actor) -> Result<Value, Error> {
    let g = actor.guild_id.as_str();
    let mut tx = store.read_lock(&actor.guild_id).await?;
    member_gate(&mut tx, actor).await?;
    let ids:Vec<Uuid>=sqlx::query_scalar("SELECT c.contest_id FROM community_clips.web_vote_contests c JOIN community_clips.publications p ON (p.guild_id,p.publication_id)=(c.guild_id,c.publication_id) JOIN community_clips.publication_intents i ON (i.guild_id,i.publication_id)=(p.guild_id,p.publication_id) JOIN community_clips.publication_public_confirmations k ON (k.guild_id,k.publication_id)=(p.guild_id,p.publication_id) WHERE k.event_id=c.confirmation_event AND k.generation=p.lease_generation AND k.video_id=p.video_id AND k.content_identity=i.content_identity AND c.guild_id=$1 AND c.state IN ('open','finalized') AND p.state='public' AND p.privacy='public' AND p.lease_generation=c.generation AND p.manifest_hash=c.manifest_hash AND p.public_url IS NOT NULL AND NOT EXISTS(SELECT 1 FROM community_clips.publication_quarantines q WHERE q.guild_id=p.guild_id AND q.publication_id=p.publication_id AND q.released_at IS NULL) ORDER BY c.opens_at DESC LIMIT 50").bind(g).fetch_all(&mut *tx).await.map_err(db)?;
    let mut contests = Vec::new();
    for id in ids {
        let c = current(&mut tx, g, id).await?;
        let candidates = eligible(&mut tx, g, id, c.publication_id).await?;
        if candidates.len() >= 2 {
            contests.push(json!({"contest_id":id,"publication_id":c.publication_id,"opens_at":c.opens_at,"closes_at":c.closes_at,"state":c.state}));
        }
    }
    tx.commit().await.map_err(db)?;
    Ok(json!({"items":contests}))
}

/// Editorial setup reads only durable confirmations and approved policies.
/// A public URL or an outbox hint on its own is never sufficient.
pub async fn manage_view(store: &Store, actor: &Actor) -> Result<Value, Error> {
    let g = actor.guild_id.as_str();
    let mut tx = store.read_lock(&actor.guild_id).await?;
    check_actor(&mut tx, g, actor, Action::VoteManage).await?;
    let policies: Vec<Value>=sqlx::query_scalar("SELECT jsonb_build_object('version',version,'max_choices',max_choices,'duration_seconds',duration_seconds,'eligibility',eligibility,'tie_rule',tie_rule) FROM community_clips.web_vote_policies WHERE guild_id=$1 AND approved_at<=clock_timestamp() ORDER BY version DESC").bind(g).fetch_all(&mut *tx).await.map_err(db)?;
    let mut publications: Vec<Value>=sqlx::query_scalar("SELECT jsonb_build_object('publication_id',p.publication_id,'event_id',k.event_id,'generation',k.generation,'public_at',k.public_at,'policy_version',d.policy_version,'mode',d.mode,'contest_id',c.contest_id,'state',c.state,'revision',c.revision,'opens_at',c.opens_at,'closes_at',c.closes_at,'can_finalize',coalesce(c.state='open' AND c.closes_at<=clock_timestamp(),false)) FROM community_clips.publications p JOIN community_clips.publication_intents i USING(guild_id,publication_id) JOIN community_clips.publication_public_confirmations k USING(guild_id,publication_id) JOIN community_clips.web_vote_dispatch_modes d ON (d.guild_id,d.publication_id,d.confirmation_event)=(k.guild_id,k.publication_id,k.event_id) AND d.mode='web' LEFT JOIN community_clips.web_vote_contests c ON (c.guild_id,c.publication_id,c.generation)=(p.guild_id,p.publication_id,p.lease_generation) WHERE p.guild_id=$1 AND p.state='public' AND p.privacy='public' AND p.public_url IS NOT NULL AND k.generation=p.lease_generation AND k.video_id=p.video_id AND k.content_identity=i.content_identity AND k.public_at<=clock_timestamp() AND NOT EXISTS(SELECT 1 FROM community_clips.publication_quarantines q WHERE q.guild_id=p.guild_id AND q.publication_id=p.publication_id AND q.released_at IS NULL) ORDER BY k.public_at DESC LIMIT 100")
        .bind(g).fetch_all(&mut *tx).await.map_err(db)?;
    for row in &mut publications {
        if row["state"] == "finalized" {
            let id: Uuid =
                serde_json::from_value(row["contest_id"].clone()).map_err(|_| Error::Storage)?;
            let c = current(&mut tx, g, id).await?;
            let candidates = eligible(&mut tx, g, id, c.publication_id).await?;
            row["result"] = tally_view(&mut tx, g, id, &c, &candidates)
                .await?
                .unwrap_or(Value::Null);
        }
    }
    tx.commit().await.map_err(db)?;
    Ok(json!({"policies":policies,"publications":publications}))
}

async fn tally_view(
    tx: &mut Transaction<'_, Postgres>,
    g: &str,
    id: Uuid,
    c: &Contest,
    candidates: &[(Uuid, i32)],
) -> Result<Option<Value>, Error> {
    let tally = if c.state == "finalized" && !c.tally_redacted && candidates.len() >= 2 {
        let v:Value=sqlx::query_scalar("SELECT result FROM community_clips.web_vote_tallies WHERE guild_id=$1 AND contest_id=$2").bind(g).bind(id).fetch_one(&mut **tx).await.map_err(db)?;
        if v.as_array().is_some_and(|rows| {
            rows.iter().all(|row| {
                row["clip_id"]
                    .as_str()
                    .and_then(|x| Uuid::parse_str(x).ok())
                    .is_some_and(|x| candidates.iter().any(|(cid, _)| *cid == x))
            })
        }) {
            Some(v)
        } else {
            None
        }
    } else {
        None
    };
    Ok(tally)
}
pub async fn view(store: &Store, actor: &Actor, id: Uuid) -> Result<Value, Error> {
    let g = actor.guild_id.as_str();
    let mut tx = store.read_lock(&actor.guild_id).await?;
    member_gate(&mut tx, actor).await?;
    let c = current(&mut tx, g, id).await?;
    if c.state == "cancelled" {
        return Err(Error::NotFound);
    }
    let candidates = eligible(&mut tx, g, id, c.publication_id).await?;
    let open =
        c.state == "open" && c.now >= c.opens_at && c.now < c.closes_at && candidates.len() >= 2;
    // A finalized tally is an immutable evidence snapshot. If any previously
    // included candidate loses rights, conceal the entire snapshot rather than
    // disclosing its former existence/rank through a filtered count.
    let tally = tally_view(&mut tx, g, id, &c, &candidates).await?;
    let result = json!({"contest_id":id,"publication_id":c.publication_id,"revision":c.revision,
        "opens_at":c.opens_at,"closes_at":c.closes_at,"open":open,"state":c.state,
        "max_choices":c.max_choices,"tie_rule":c.tie_rule,"result":tally,
        "candidates":candidates.iter().map(|(clip_id,position)|json!({"clip_id":clip_id,"position":position})).collect::<Vec<_>>()});
    tx.commit().await.map_err(db)?;
    Ok(result)
}
pub async fn cast(
    store: &Store,
    identity: &dyn VoterIdentity,
    actor: &Actor,
    id: Uuid,
    operation: Uuid,
    revision: i64,
    choices: Vec<Uuid>,
) -> Result<(), Error> {
    if operation.is_nil() || revision < 0 {
        return Err(Error::Invalid);
    }
    let g = actor.guild_id.as_str();
    let mut tx = store.lock(&actor.guild_id).await?;
    member_gate(&mut tx, actor).await?;
    let c = current(&mut tx, g, id).await?;
    let choices = selections(choices, c.max_choices)?;
    let key = identity
        .voter_key(&mut tx, actor, id, c.voter_key_version)
        .await?;
    let candidates = eligible(&mut tx, g, id, c.publication_id).await?;
    if candidates.len() < 2
        || choices
            .iter()
            .any(|id| !candidates.iter().any(|(x, _)| x == id))
    {
        return Err(Error::Rights);
    }
    let previous:Option<(Uuid,Vec<Uuid>)>=sqlx::query_as("SELECT operation_id,choices FROM community_clips.web_vote_ballots WHERE guild_id=$1 AND contest_id=$2 AND voter_key=$3")
        .bind(g).bind(id).bind(key.as_slice()).fetch_optional(&mut *tx).await.map_err(db)?;
    if let Some((op, old)) = previous {
        if op != operation || old != choices || c.state == "cancelled" {
            return Err(Error::Rights);
        }
        tx.commit().await.map_err(db)?;
        return Ok(());
    }
    if c.revision != revision {
        return Err(Error::Conflict(
            u64::try_from(c.revision).map_err(|_| Error::Storage)?,
        ));
    }
    // Server clock at actual insert, not a browser timestamp or stale snapshot.
    let inserted=sqlx::query("INSERT INTO community_clips.web_vote_ballots(guild_id,contest_id,voter_key,operation_id,choices) SELECT $1,$2,$3,$4,$5 FROM community_clips.web_vote_contests c WHERE c.guild_id=$1 AND c.contest_id=$2 AND c.state='open' AND clock_timestamp()>=c.opens_at AND clock_timestamp()<c.closes_at ON CONFLICT DO NOTHING")
        .bind(g).bind(id).bind(key.as_slice()).bind(operation).bind(&choices).execute(&mut *tx).await.map_err(db)?;
    if inserted.rows_affected() != 1 {
        return Err(Error::Rights);
    }
    tx.commit().await.map_err(db)
}
pub async fn finalize(
    store: &Store,
    actor: &Actor,
    id: Uuid,
    revision: i64,
) -> Result<Value, Error> {
    let g = actor.guild_id.as_str();
    let mut tx = store.lock(&actor.guild_id).await?;
    check_actor(&mut tx, g, actor, Action::VoteManage).await?;
    let c = current(&mut tx, g, id).await?;
    if c.state == "finalized" && revision.checked_add(1) == Some(c.revision) {
        let candidates = eligible(&mut tx, g, id, c.publication_id).await?;
        let result = tally_view(&mut tx, g, id, &c, &candidates)
            .await?
            .ok_or(Error::Rights)?;
        tx.commit().await.map_err(db)?;
        return Ok(result);
    }
    if c.state != "open" || c.now < c.closes_at {
        return Err(Error::Rights);
    }
    if c.revision != revision {
        return Err(Error::Conflict(
            u64::try_from(c.revision).map_err(|_| Error::Storage)?,
        ));
    }
    let candidates = eligible(&mut tx, g, id, c.publication_id).await?;
    if candidates.len() < 2 {
        return Err(Error::Rights);
    }
    let mut rows = Vec::with_capacity(candidates.len());
    for (clip, pos) in candidates {
        let n:i64=sqlx::query_scalar("SELECT count(*) FROM community_clips.web_vote_ballots WHERE guild_id=$1 AND contest_id=$2 AND $3=ANY(choices)")
            .bind(g).bind(id).bind(clip).fetch_one(&mut *tx).await.map_err(db)?;
        rows.push((clip, pos, n));
    }
    let result = json!(rank(rows, TieRule::parse(&c.tie_rule)?));
    sqlx::query(
        "INSERT INTO community_clips.web_vote_tallies(guild_id,contest_id,result) VALUES($1,$2,$3)",
    )
    .bind(g)
    .bind(id)
    .bind(&result)
    .execute(&mut *tx)
    .await
    .map_err(db)?;
    sqlx::query("UPDATE community_clips.web_vote_contests SET state='finalized',revision=revision+1 WHERE guild_id=$1 AND contest_id=$2").bind(g).bind(id).execute(&mut *tx).await.map_err(db)?;
    tx.commit().await.map_err(db)?;
    Ok(result)
}
pub async fn cancel(store: &Store, actor: &Actor, id: Uuid, revision: i64) -> Result<(), Error> {
    let g = actor.guild_id.as_str();
    let mut tx = store.lock(&actor.guild_id).await?;
    check_actor(&mut tx, g, actor, Action::VoteManage).await?;
    let current:Option<(String,i64)>=sqlx::query_as("SELECT state,revision FROM community_clips.web_vote_contests WHERE guild_id=$1 AND contest_id=$2").bind(g).bind(id).fetch_optional(&mut *tx).await.map_err(db)?;
    if current
        .as_ref()
        .is_some_and(|(state, rev)| state == "cancelled" && revision.checked_add(1) == Some(*rev))
    {
        tx.commit().await.map_err(db)?;
        return Ok(());
    }
    let changed=sqlx::query("UPDATE community_clips.web_vote_contests SET state='cancelled',revision=revision+1 WHERE guild_id=$1 AND contest_id=$2 AND revision=$3 AND state='open'")
        .bind(g).bind(id).bind(revision).execute(&mut *tx).await.map_err(db)?;
    if changed.rows_affected() != 1 {
        return Err(Error::Rights);
    }
    tx.commit().await.map_err(db)
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn voter_key_is_purpose_contest_tenant_and_version_bound() {
        let keys = VoterKeys::new(2, [(1, [11; 32]), (2, [22; 32])].into_iter().collect()).unwrap();
        let contest = Uuid::from_u128(1);
        let old = keys.derive("123", "discord:42", contest, 1).unwrap();
        assert_eq!(old, keys.derive("123", "discord:42", contest, 1).unwrap());
        assert_ne!(old, keys.derive("123", "discord:42", contest, 2).unwrap());
        assert_ne!(old, keys.derive("456", "discord:42", contest, 1).unwrap());
        assert_ne!(old, keys.derive("123", "discord:43", contest, 1).unwrap());
        assert_ne!(
            old,
            keys.derive("123", "discord:42", Uuid::from_u128(2), 1)
                .unwrap()
        );
        assert!(keys.derive("123", "discord:42", contest, 3).is_err());
    }
    #[test]
    fn tie_rules_and_duplicate_votes() {
        let a = Uuid::from_u128(1);
        let b = Uuid::from_u128(2);
        let c = Uuid::from_u128(3);
        let rows = vec![(c, 3, 1), (b, 2, 4), (a, 1, 4)];
        assert_eq!(
            rank(rows.clone(), TieRule::SharedRank)
                .iter()
                .map(|x| x.rank)
                .collect::<Vec<_>>(),
            vec![1, 1, 3]
        );
        assert_eq!(
            rank(rows, TieRule::PublicationPosition)
                .iter()
                .map(|x| x.rank)
                .collect::<Vec<_>>(),
            vec![1, 2, 3]
        );
        assert!(selections(vec![a, a], 2).is_err());
        assert!(selections(vec![a, b], 1).is_err());
        assert_eq!(selections(vec![b, a], 2).unwrap(), vec![a, b]);
    }
}
