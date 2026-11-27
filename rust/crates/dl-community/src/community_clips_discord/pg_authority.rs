//! PostgreSQL adapter for A's actual v1 outbox, publication ledger and C effect
//! migration. No HTTP or transaction held across Discord writes.
use super::dispatch_adapter::SettingsPort;
use super::repo_bridge::{Authority, Authorized};
use super::*;
use async_trait::async_trait;
use serde_json::Value;
use sqlx::{PgPool, Row};
use std::sync::Arc;

fn db(_: sqlx::Error) -> Error {
    Error::Backend
}
fn i64rev(r: u64) -> Result<i64, Error> {
    i64::try_from(r).map_err(|_| Error::Invalid)
}

#[derive(Clone)]
pub struct PgSettings(pub PgPool);
impl PgSettings {
    pub async fn load(&self, guild: &str) -> Result<(Settings, i64), Error> {
        let r=sqlx::query("SELECT s.enabled,s.revision,s.current_license_version,l.approved_at IS NOT NULL AS approved,c.* FROM community_clips.guild_settings s JOIN community_clips.discord_config c USING(guild_id) LEFT JOIN community_clips.license_versions l ON (l.guild_id,l.version)=(s.guild_id,s.current_license_version) WHERE s.guild_id=$1")
            .bind(guild).fetch_optional(&self.0).await.map_err(db)?.ok_or(Error::Disabled)?;
        let revision: i64 = r.try_get("revision").map_err(db)?;
        let s = Settings {
            guild_id: guild.into(),
            enabled: r.try_get("enabled").map_err(db)?,
            submit_channel_id: r.try_get("submit_channel_id").map_err(db)?,
            announce_channel_id: r.try_get("announce_channel_id").map_err(db)?,
            license_version: r
                .try_get::<Option<String>, _>("current_license_version")
                .map_err(db)?
                .unwrap_or_default(),
            license_url: r.try_get("license_url").map_err(db)?,
            legally_approved: r.try_get::<bool, _>("approved").map_err(db)?
                && r.try_get::<bool, _>("readonly_verified").map_err(db)?,
            poll_hours: u16::try_from(r.try_get::<i32, _>("poll_hours").map_err(db)?)
                .map_err(|_| Error::Backend)?,
            max_upload_bytes: u64::try_from(r.try_get::<i64, _>("max_upload_bytes").map_err(db)?)
                .map_err(|_| Error::Backend)?,
        };
        Ok((s, revision))
    }
}
#[async_trait]
impl SettingsPort for PgSettings {
    async fn settings(&self, guild: &str) -> Result<Settings, Error> {
        Ok(self.load(guild).await?.0)
    }
    async fn web_submission_ready(&self, guild: &str) -> Result<bool, Error> {
        // Cutover is an independently approved release receipt, not an
        // inference from the presence of a website route. No runtime writer.
        sqlx::query_scalar("SELECT EXISTS(SELECT 1 FROM community_clips.submission_cutovers WHERE guild_id=$1 AND website_ready_at<=clock_timestamp())")
            .bind(guild).fetch_one(&self.0).await.map_err(db)
    }
    async fn native_policy(&self, guild: &str) -> Result<Option<NativePolicy>, Error> {
        let (version,revision,wording_hash):(String,i64,String)=sqlx::query_as("SELECT p.license_version,p.revision,encode(p.wording_hash,'hex') FROM community_clips.grant_attestation_policies p JOIN community_clips.guild_settings s ON s.guild_id=p.guild_id JOIN community_clips.license_versions l ON (l.guild_id,l.version)=(p.guild_id,p.license_version) WHERE p.guild_id=$1 AND s.enabled AND s.current_license_version=p.license_version AND p.active AND p.approved_at IS NOT NULL AND p.revoked_at IS NULL AND l.approved_at IS NOT NULL AND p.wording_hash=l.wording_hash AND community_clips.privacy_restore_ready()").bind(guild).fetch_optional(&self.0).await.map_err(db)?.ok_or(Error::Disabled)?;
        Ok(Some(NativePolicy {
            license_version: version,
            revision,
            wording_hash,
        }))
    }
}

/// A/B supply authoritative fresh link lookup (no arbitrary actor in event).
/// A verified Discord creator can map to itself only with fresh tenant
/// identity verification; do not infer Twitch link from a username.
#[async_trait]
pub trait VerifiedLinks: Send + Sync {
    async fn linked_discord(&self, guild: &str, creator: &str) -> Result<Option<String>, Error>;
}

/// Use the existing verified Discord profile connection table; no new account
/// mapping or display-name heuristic. For manual Discord creators, use the
/// immutable discord:<id> subject. Check membership freshly via the bot REST API.
pub struct PgVerifiedLinks {
    pub pool: PgPool,
    pub discord: Arc<dl_discord::DiscordAdapter>,
}
#[async_trait]
impl VerifiedLinks for PgVerifiedLinks {
    async fn linked_discord(&self, guild: &str, creator: &str) -> Result<Option<String>, Error> {
        let guild_id = super::repo_bridge::parse_id(guild)?;
        let Some((provider, subject)) = creator.split_once(':') else {
            return Ok(None);
        };
        if !snowflake(subject) {
            return Ok(None);
        }
        let id: Option<i64> = match provider {
            "discord" => subject.parse::<i64>().ok().filter(|id| *id > 0),
            "twitch" => sqlx::query_scalar("SELECT discord_id FROM core.discord_platform_connections WHERE platform='twitch' AND platform_user_id=$1 AND verified")
                .bind(subject).fetch_optional(&self.pool).await.map_err(db)?,
            _ => return Ok(None),
        };
        let Some(id) = id.filter(|id| *id > 0) else {
            return Ok(None);
        };
        let allowed: bool = sqlx::query_scalar("SELECT NOT EXISTS(SELECT 1 FROM core.user_privacy WHERE user_id=$1 AND (opted_out OR deleted_at IS NOT NULL)) AND NOT EXISTS(SELECT 1 FROM community_clips.erased_subjects WHERE subject_hash IN (community_clips.subject_hash($2),community_clips.subject_hash('discord:'||$1::bigint::text)))")
            .bind(id).bind(creator).fetch_one(&self.pool).await.map_err(db)?;
        if !allowed {
            return Ok(None);
        }
        use serenity::all::{GuildId, UserId};
        match self
            .discord
            .http
            .get_member(GuildId::new(guild_id), UserId::new(id as u64))
            .await
        {
            Ok(member)
                if member.user.id.get() == id as u64 && member.guild_id.get() == guild_id =>
            {
                Ok(Some(id.to_string()))
            }
            Ok(_) => Err(Error::Forbidden),
            Err(serenity::Error::Http(serenity::http::HttpError::UnsuccessfulRequest(resp)))
                if resp.status_code.as_u16() == 404 && resp.error.code == 10007 =>
            {
                Ok(None)
            }
            Err(_) => Err(Error::Retry),
        }
    }
}

#[derive(Clone)]
enum Scope {
    Event {
        id: String,
        generation: i64,
        event_type: String,
        payload: Value,
    },
    Panel {
        owner: String,
    },
}

pub struct PgAuthority<L> {
    pool: PgPool,
    links: Arc<L>,
    guild: String,
    revision: i64,
    scope: Scope,
}

impl<L: VerifiedLinks> PgAuthority<L> {
    /// Only call with trusted guild/event/generation from A's leased worker.
    /// Load exact envelope from the database; no trust in caller payload.
    pub async fn for_event(
        pool: PgPool,
        links: Arc<L>,
        guild: &str,
        event_id: &str,
        generation: i64,
    ) -> Result<(Self, Settings, Envelope<Value>), Error> {
        if !snowflake(guild) || !uuid(event_id) || generation < 1 {
            return Err(Error::Invalid);
        }
        let (settings, revision) = PgSettings(pool.clone()).load(guild).await?;
        let r=sqlx::query("SELECT event_type,request_id,payload,occurred_at FROM community_clips.outbox WHERE guild_id=$1 AND event_id=$2::text::uuid AND community_clips.discord_event_valid($1,$2::text::uuid,$3)")
            .bind(guild).bind(event_id).bind(generation).fetch_optional(&pool).await.map_err(db)?.ok_or(Error::Forbidden)?;
        let payload: Value = r.try_get("payload").map_err(db)?;
        let event_type: String = r.try_get("event_type").map_err(db)?;
        let at: chrono::DateTime<chrono::Utc> = r.try_get("occurred_at").map_err(db)?;
        let event = Envelope {
            version: 1,
            event_id: event_id.into(),
            request_id: r.try_get("request_id").map_err(db)?,
            guild_id: guild.into(),
            occurred_at: at.to_rfc3339(),
            payload: payload.clone(),
        };
        let this = Self {
            pool,
            links,
            guild: guild.into(),
            revision,
            scope: Scope::Event {
                id: event_id.into(),
                generation,
                event_type,
                payload,
            },
        };
        Ok((this, settings, event))
    }

    /// The owner must originate in authenticated dashboard/Discord context.
    /// DB gate verifies current owner. Panel channel moves are not implicit.
    pub async fn for_panel(
        pool: PgPool,
        links: Arc<L>,
        guild: &str,
        owner: &str,
        revision: u64,
    ) -> Result<(Self, Settings), Error> {
        let (s, current) = PgSettings(pool.clone()).load(guild).await?;
        if current != i64rev(revision)? || !snowflake(owner) {
            return Err(Error::Forbidden);
        }
        Ok((
            Self {
                pool,
                links,
                guild: guild.into(),
                revision: current,
                scope: Scope::Panel {
                    owner: owner.into(),
                },
            },
            s,
        ))
    }
    fn params(&self) -> (Option<&str>, Option<i64>, Option<&str>) {
        match &self.scope {
            Scope::Event { id, generation, .. } => (Some(id), Some(*generation), None),
            Scope::Panel { owner } => (None, None, Some(owner)),
        }
    }
    fn tenant(&self, g: &str) -> Result<(), Error> {
        if g == self.guild {
            Ok(())
        } else {
            Err(Error::Forbidden)
        }
    }
    fn event_publication(&self) -> Result<&str, Error> {
        match &self.scope {
            Scope::Event { payload, .. } => {
                payload["publication_id"].as_str().ok_or(Error::Invalid)
            }
            _ => Err(Error::Forbidden),
        }
    }
    async fn valid_dm_target(&self, g: &str, effect: &Effect, target: &str) -> Result<(), Error> {
        if *effect != Effect::Dm {
            return Ok(());
        }
        let Scope::Event {
            event_type,
            payload,
            ..
        } = &self.scope
        else {
            return Err(Error::Forbidden);
        };
        if event_type != "creator.notify" {
            return Err(Error::Forbidden);
        }
        let creator = payload["creator_id"].as_str().ok_or(Error::Invalid)?;
        if self.links.linked_discord(g, creator).await?.as_deref() != Some(target) {
            return Err(Error::Forbidden);
        }
        if dl_central_db::is_dm_opted_out(&self.pool, target.parse().map_err(|_| Error::Invalid)?)
            .await
            .map_err(|_| Error::Backend)?
        {
            return Err(Error::Forbidden);
        }
        Ok(())
    }
    async fn mark_event_received(&self) -> Result<(), Error> {
        let Scope::Event {
            id,
            generation,
            event_type,
            ..
        } = &self.scope
        else {
            return Err(Error::Forbidden);
        };
        let mut tx = self.pool.begin().await.map_err(db)?;
        // Use A's lock order: tenant first, then exact outbox lease.
        let enabled: Option<bool> = sqlx::query_scalar(
            "SELECT enabled FROM community_clips.guild_settings WHERE guild_id=$1 FOR UPDATE",
        )
        .bind(&self.guild)
        .fetch_optional(&mut *tx)
        .await
        .map_err(db)?;
        if enabled.is_none() || (enabled != Some(true) && event_type != "team.alert") {
            return Err(Error::Forbidden);
        }
        // Lock the exact outbox row so stale workers cannot record terminal receipt.
        let valid:Option<i64>=sqlx::query_scalar("SELECT lease_generation FROM community_clips.outbox WHERE guild_id=$1 AND event_id=$2::text::uuid AND lease_generation=$3 AND lease_until>clock_timestamp() AND delivered_at IS NULL AND NOT dead_letter FOR UPDATE")
          .bind(&self.guild).bind(id).bind(generation).fetch_optional(&mut *tx).await.map_err(db)?;
        if valid.is_none() {
            return Err(Error::Forbidden);
        }
        sqlx::query("INSERT INTO community_clips.delivery_log(guild_id,event_id,consumer) VALUES($1,$2::text::uuid,'community-clips-discord') ON CONFLICT DO NOTHING")
          .bind(&self.guild).bind(id).execute(&mut *tx).await.map_err(db)?;
        tx.commit().await.map_err(db)?;
        Ok(())
    }
}

/// Calls the isolated domain through the repository transport or a fake
/// transport backed by PgAuthority. A owns ack/retry of the outbox lease.
pub async fn process_event<L: VerifiedLinks>(
    a: &PgAuthority<L>,
    s: &Settings,
    e: Envelope<Value>,
    port: &impl DeliveryPort,
) -> Result<(), Error> {
    process_event_with_vote_mode(a, s, e, port, false).await
}
/// The mode is trusted composition configuration, never event/browser data.
/// New Website effects are forbidden until readiness is explicitly confirmed.
pub async fn process_event_with_vote_mode<L: VerifiedLinks>(
    a: &PgAuthority<L>,
    s: &Settings,
    e: Envelope<Value>,
    port: &impl DeliveryPort,
    website_ready: bool,
) -> Result<(), Error> {
    let Scope::Event {
        id,
        event_type,
        payload,
        ..
    } = &a.scope
    else {
        return Err(Error::Forbidden);
    };
    if e.guild_id != a.guild || e.event_id != *id || e.payload != *payload {
        return Err(Error::Forbidden);
    }
    if e.version != 1 || s.guild_id != a.guild {
        return Err(Error::Forbidden);
    }
    let received:bool=sqlx::query_scalar("SELECT EXISTS(SELECT 1 FROM community_clips.delivery_log WHERE guild_id=$1 AND event_id=$2::text::uuid AND consumer='community-clips-discord')")
       .bind(&a.guild).bind(id).fetch_one(&a.pool).await.map_err(db)?;
    if received {
        return a.mark_event_received().await;
    }
    let terminal = match event_type.as_str() {
        "team.alert" => {
            let target: Option<String> = sqlx::query_scalar(
                "SELECT team_channel_id FROM community_clips.discord_config WHERE guild_id=$1",
            )
            .bind(&a.guild)
            .fetch_one(&a.pool)
            .await
            .map_err(db)?;
            let target = target.ok_or(Error::Retry)?;
            if e.payload["alert_id"].as_str() != Some(id.as_str()) {
                return Err(Error::Invalid);
            }
            matches!(
                team_notify(&a.guild, id, &target, port).await?,
                Delivery::Done
            )
        }
        "discord.announce" => {
            let typed: Envelope<Announce> = Envelope {
                version: e.version,
                event_id: e.event_id,
                request_id: e.request_id,
                guild_id: e.guild_id,
                occurred_at: e.occurred_at,
                payload: serde_json::from_value(e.payload).map_err(|_| Error::Invalid)?,
            };
            if website_ready {
                let pub_id = typed.payload.publication_id.to_ascii_lowercase();
                let key = format!("announce:{pub_id}");
                let poll_key = format!("poll:{pub_id}");
                // Never overwrite or retry an old native effect with different
                // content. A cutover must drain old nonterminal receipts first.
                let pending:bool=sqlx::query_scalar("SELECT EXISTS(SELECT 1 FROM community_clips.discord_effects WHERE guild_id=$1 AND operation=$2 AND state NOT IN ('sent','skipped'))")
                    .bind(&a.guild).bind(poll_key).fetch_one(&a.pool).await.map_err(db)?;
                if pending {
                    return Err(Error::Uncertain);
                }
                let existing:Option<(String,Value)>=sqlx::query_as("SELECT state,expected_body FROM community_clips.discord_effects WHERE guild_id=$1 AND operation=$2")
                    .bind(&a.guild).bind(&key).fetch_optional(&a.pool).await.map_err(db)?;
                let expected = website_announcement_body(&typed.payload)?;
                match existing {
                    Some((state, body)) if body != expected => {
                        if state != "sent" && state != "skipped" {
                            return Err(Error::Uncertain);
                        }
                        // Preserve already completed announcement; do not send
                        // a replacement or create a new native poll.
                        true
                    }
                    _ => matches!(announce_website(s, &typed, port).await?, Delivery::Done),
                }
            } else {
                let (announce, poll) = announce(s, &typed, port).await?;
                announce == Delivery::Done && poll.is_none_or(|p| p == Delivery::Done)
            }
        }
        "creator.notify" => {
            let expected:Vec<i32>=sqlx::query_scalar("SELECT i.position FROM community_clips.publication_items i JOIN community_clips.effective_grants g USING(guild_id,grant_id) WHERE i.guild_id=$1 AND i.publication_id=$2::text::uuid AND g.creator_id=$3 ORDER BY i.position").bind(&a.guild).bind(a.event_publication()?).bind(e.payload["creator_id"].as_str().ok_or(Error::Invalid)?).fetch_all(&a.pool).await.map_err(db)?;
            let supplied: Vec<i32> = serde_json::from_value(e.payload["clip_numbers"].clone())
                .map_err(|_| Error::Invalid)?;
            if expected.is_empty() || expected != supplied {
                return Err(Error::Invalid);
            }
            let typed = Envelope {
                version: e.version,
                event_id: e.event_id,
                request_id: e.request_id,
                guild_id: e.guild_id,
                occurred_at: e.occurred_at,
                payload: serde_json::from_value(e.payload).map_err(|_| Error::Invalid)?,
            };
            matches!(
                notify(s, &typed, port).await?,
                Delivery::Done | Delivery::Skipped
            )
        }
        _ => return Err(Error::Forbidden),
    };
    if !terminal {
        return Err(Error::Retry);
    }
    a.mark_event_received().await
}

#[async_trait]
impl<L: VerifiedLinks> Authority for PgAuthority<L> {
    async fn claim(&self, g: &str, k: &str, t: &str, b: &Value) -> Result<Claim, Error> {
        self.tenant(g)?;
        let (e, gen, owner) = self.params();
        let r = sqlx::query(
            "SELECT * FROM community_clips.discord_claim($1,$2,$3,$4,$5::text::uuid,$6,$7,$8)",
        )
        .bind(g)
        .bind(k)
        .bind(t)
        .bind(b)
        .bind(e)
        .bind(gen)
        .bind(self.revision)
        .bind(owner)
        .fetch_one(&self.pool)
        .await
        .map_err(db)?;
        Ok(
            match r.try_get::<String, _>("result").map_err(db)?.as_str() {
                "acquired" => Claim::Acquired(r.try_get("lease").map_err(db)?),
                "sent" => Claim::Complete,
                "skipped" => Claim::Skipped,
                "busy" => Claim::Busy,
                "uncertain" => Claim::NeedsReconcile,
                "denied" => return Err(Error::Forbidden),
                "conflict" => return Err(Error::Invalid),
                _ => return Err(Error::Backend),
            },
        )
    }
    async fn finish(&self, g: &str, k: &str, lease: &str, o: &Outcome) -> Result<(), Error> {
        self.tenant(g)?;
        let (result, msg) = match o {
            Outcome::Sent(id) => ("sent", Some(id.as_str())),
            Outcome::Retry => ("retry", None),
            Outcome::Uncertain => ("uncertain", None),
            Outcome::Skipped => ("skipped", None),
        };
        let ok: bool = sqlx::query_scalar("SELECT community_clips.discord_finish($1,$2,$3,$4,$5)")
            .bind(g)
            .bind(k)
            .bind(lease.parse::<i64>().map_err(|_| Error::Invalid)?)
            .bind(result)
            .bind(msg)
            .fetch_one(&self.pool)
            .await
            .map_err(db)?;
        if ok {
            Ok(())
        } else {
            Err(Error::Uncertain)
        }
    }
    async fn public_matches(&self, g: &str, p: &str, url: &str) -> Result<bool, Error> {
        self.tenant(g)?;
        if self.event_publication()? != p || !uuid(p) {
            return Ok(false);
        }
        sqlx::query_scalar("SELECT EXISTS(SELECT 1 FROM community_clips.publications WHERE guild_id=$1 AND publication_id=$2::text::uuid AND state='public' AND privacy='public' AND video_id IS NOT NULL AND public_url=$3)")
          .bind(g).bind(p).bind(url).fetch_one(&self.pool).await.map_err(db)
    }
    async fn resolve_candidates(
        &self,
        g: &str,
        p: &str,
        ids: &[String],
    ) -> Result<Vec<Candidate>, Error> {
        self.tenant(g)?;
        if self.event_publication()? != p {
            return Err(Error::Forbidden);
        }
        let mut result = Vec::new();
        for id in ids {
            if !uuid(id) {
                return Err(Error::Invalid);
            }
            let numbers:Vec<i32>=sqlx::query_scalar("SELECT position FROM community_clips.publication_items WHERE guild_id=$1 AND publication_id=$2::text::uuid AND clip_id=$3::text::uuid ORDER BY position")
              .bind(g).bind(p).bind(id).fetch_all(&self.pool).await.map_err(db)?;
            if numbers.len() != 1 {
                return Err(Error::Invalid);
            }
            result.push(Candidate {
                clip_id: id.clone(),
                clip_number: u32::try_from(numbers[0]).map_err(|_| Error::Invalid)?,
            });
        }
        Ok(result)
    }
    async fn linked_discord(&self, g: &str, c: &str) -> Result<Option<String>, Error> {
        self.tenant(g)?;
        match &self.scope {
            Scope::Event {
                event_type,
                payload,
                ..
            } if event_type == "creator.notify" && payload["creator_id"].as_str() == Some(c) => {
                self.links.linked_discord(g, c).await
            }
            _ => Err(Error::Forbidden),
        }
    }
    async fn authorize(
        &self,
        g: &str,
        k: &str,
        lease: &str,
        effect: &Effect,
        t: &str,
        b: &Value,
    ) -> Result<Authorized, Error> {
        self.tenant(g)?;
        self.valid_dm_target(g, effect, t).await?;
        let (e, gen, owner) = self.params();
        let ok: bool = sqlx::query_scalar(
            "SELECT community_clips.discord_start($1,$2,$3,$4,$5,$6::text::uuid,$7,$8,$9)",
        )
        .bind(g)
        .bind(k)
        .bind(t)
        .bind(b)
        .bind(lease.parse::<i64>().map_err(|_| Error::Invalid)?)
        .bind(e)
        .bind(gen)
        .bind(self.revision)
        .bind(owner)
        .fetch_one(&self.pool)
        .await
        .map_err(db)?;
        if !ok {
            return Err(Error::Retry);
        }
        let existing_panel_id = if *effect == Effect::Panel {
            let id:Option<String>=sqlx::query_scalar("SELECT message_id FROM community_clips.discord_panels WHERE guild_id=$1 AND channel_id=$2")
              .bind(g).bind(t).fetch_optional(&self.pool).await.map_err(db)?;
            id.map(|id| id.parse::<u64>().map_err(|_| Error::Backend))
                .transpose()?
        } else {
            None
        };
        let nonce: String = sqlx::query_scalar("SELECT community_clips.discord_nonce($1,$2)")
            .bind(g)
            .bind(k)
            .fetch_one(&self.pool)
            .await
            .map_err(db)?;
        Ok(Authorized {
            existing_panel_id,
            nonce,
        })
    }
    async fn recheck(
        &self,
        g: &str,
        k: &str,
        lease: &str,
        effect: &Effect,
        t: &str,
        b: &Value,
    ) -> Result<(), Error> {
        self.tenant(g)?;
        self.valid_dm_target(g, effect, t).await?;
        let (e, gen, owner) = self.params();
        let ok: bool = sqlx::query_scalar(
            "SELECT community_clips.discord_recheck($1,$2,$3,$4,$5,$6::text::uuid,$7,$8,$9)",
        )
        .bind(g)
        .bind(k)
        .bind(t)
        .bind(b)
        .bind(lease.parse::<i64>().map_err(|_| Error::Invalid)?)
        .bind(e)
        .bind(gen)
        .bind(self.revision)
        .bind(owner)
        .fetch_one(&self.pool)
        .await
        .map_err(db)?;
        if ok {
            Ok(())
        } else {
            Err(Error::Retry)
        }
    }
}
/// Entry point for A's existing Worker::Consumer multiplexer.
/// The lease and stored envelope are reloaded, never inferred from an event claim.
pub async fn handle_leased_event<L: VerifiedLinks>(
    pool: PgPool,
    discord: Arc<dl_discord::DiscordAdapter>,
    links: Arc<L>,
    guild: &str,
    event_id: &str,
    generation: i64,
) -> Result<(), Error> {
    handle_leased_event_mode(pool, discord, links, guild, event_id, generation, false).await
}
pub async fn handle_leased_event_mode<L: VerifiedLinks>(
    pool: PgPool,
    discord: Arc<dl_discord::DiscordAdapter>,
    links: Arc<L>,
    guild: &str,
    event_id: &str,
    generation: i64,
    website_ready: bool,
) -> Result<(), Error> {
    let (authority, settings, envelope) =
        PgAuthority::for_event(pool.clone(), links, guild, event_id, generation).await?;
    let authority = Arc::new(authority);
    let port = super::repo_bridge::RepoDelivery {
        authority: authority.clone(),
        discord,
        pool,
    };
    process_event_with_vote_mode(&authority, &settings, envelope, &port, website_ready).await
}
/// Explicit owner operation, never a public route accepting arbitrary owner ID.
pub async fn handle_owner_panel<L: VerifiedLinks>(
    pool: PgPool,
    discord: Arc<dl_discord::DiscordAdapter>,
    links: Arc<L>,
    guild: &str,
    owner: &str,
    revision: u64,
) -> Result<Delivery, Error> {
    handle_owner_panel_mode(pool, discord, links, guild, owner, revision, false).await
}
pub async fn handle_owner_panel_mode<L: VerifiedLinks>(
    pool: PgPool,
    discord: Arc<dl_discord::DiscordAdapter>,
    links: Arc<L>,
    guild: &str,
    owner: &str,
    revision: u64,
    web_ready: bool,
) -> Result<Delivery, Error> {
    let (authority, settings) =
        PgAuthority::for_panel(pool.clone(), links, guild, owner, revision).await?;
    let port = super::repo_bridge::RepoDelivery {
        authority: Arc::new(authority),
        discord,
        pool,
    };
    publish_panel_mode(&settings, &port, revision, web_ready).await
}
