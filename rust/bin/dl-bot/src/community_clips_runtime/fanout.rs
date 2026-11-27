//! Single A outbox claim loop; each concrete consumer has a durable receipt.
use super::{a, a_media_consumer::Lifecycle, discord_clips, DiscordAdapter};
use a::{
    contract::Error,
    worker::{Consumer, Delivery},
};
use sqlx::PgPool;
use std::sync::Arc;
pub struct Mux {
    pool: PgPool,
    discord: Arc<DiscordAdapter>,
    links: Arc<discord_clips::pg_authority::PgVerifiedLinks>,
    lifecycle: Lifecycle,
    web_vote_ready: Arc<std::sync::atomic::AtomicBool>,
}
impl Mux {
    pub fn new(pool: PgPool, discord: Arc<DiscordAdapter>, lifecycle: Lifecycle) -> Self {
        let links = Arc::new(discord_clips::pg_authority::PgVerifiedLinks {
            pool: pool.clone(),
            discord: discord.clone(),
        });
        Self {
            pool,
            discord,
            links,
            lifecycle,
            web_vote_ready: Arc::new(std::sync::atomic::AtomicBool::new(false)),
        }
    }
    pub fn with_voting_readiness(mut self, ready: Arc<std::sync::atomic::AtomicBool>) -> Self {
        self.web_vote_ready = ready;
        self
    }
    async fn received(&self, d: &Delivery, consumer: &str) -> Result<bool, Error> {
        sqlx::query_scalar("SELECT EXISTS(SELECT 1 FROM community_clips.delivery_log WHERE guild_id=$1 AND event_id=$2 AND consumer=$3)")
            .bind(d.event.guild_id.as_str()).bind(d.event.event_id).bind(consumer)
            .fetch_one(&self.pool).await.map_err(|_|Error::Storage)
    }
    async fn record(&self, d: &Delivery, consumer: &str) -> Result<(), Error> {
        let mut tx = self.pool.begin().await.map_err(|_| Error::Storage)?;
        // Fence the receipt by the current generation, not by an earlier check.
        let live:Option<uuid::Uuid>=sqlx::query_scalar("SELECT o.event_id FROM community_clips.outbox o JOIN community_clips.guild_settings s USING(guild_id) WHERE o.guild_id=$1 AND o.event_id=$2 AND o.lease_generation=$3 AND o.lease_until>clock_timestamp() AND o.delivered_at IS NULL AND NOT o.dead_letter AND s.enabled FOR UPDATE OF o")
            .bind(d.event.guild_id.as_str()).bind(d.event.event_id).bind(d.generation).fetch_optional(&mut *tx).await.map_err(|_|Error::Storage)?;
        if live.is_none() {
            return Err(Error::Rights);
        }
        sqlx::query("INSERT INTO community_clips.delivery_log(guild_id,event_id,consumer) VALUES($1,$2,$3) ON CONFLICT DO NOTHING")
            .bind(d.event.guild_id.as_str()).bind(d.event.event_id).bind(consumer).execute(&mut *tx).await.map_err(|_|Error::Storage)?;
        tx.commit().await.map_err(|_| Error::Storage)
    }
}
#[async_trait::async_trait]
impl Consumer for Mux {
    fn name(&self) -> &'static str {
        "community-clips-fanout-v1"
    }
    async fn deliver(&self, d: &Delivery) -> Result<(), Error> {
        // Unknown events are not silently acknowledged. D reads DB projections;
        // its SSE refresh is not an external consumer and needs no fake send.
        let consumers: &[&str] = match d.event_type.as_str() {
            "discord.announce" | "creator.notify" | "team.alert" => &["community-clips-discord"],
            "publication.public" => &["community-clips-media-retention", "community-clips-ledger"],
            "retention.due" => &["community-clips-media-retention"],
            "grant.changed"
            | "source.upserted"
            | "clip.blocked"
            | "project.changed"
            | "export.ready"
            | "publication.processing"
            | "publication.failed"
            | "publication.uncertain" => &["community-clips-ledger"],
            _ => return Err(Error::Invalid),
        };
        for consumer in consumers {
            if self.received(d, consumer).await? {
                continue;
            }
            if !a::worker::Worker::new(self.pool.clone())
                .lease_valid(d)
                .await?
            {
                return Err(Error::Rights);
            }
            match *consumer {
                "community-clips-discord" => {
                    let web_mode = if d.event_type == "discord.announce" {
                        let keys = a::delta_qa_runtime_keys::voters();
                        a::store::delta_web_voting::announcement_mode(
                            &a::store::Store::new(self.pool.clone()),
                            &d.event.guild_id,
                            d.event.event_id,
                            d.generation,
                            keys.as_deref()
                                .map(|k| k as &dyn a::store::delta_web_voting::VoterIdentity),
                            self.web_vote_ready
                                .load(std::sync::atomic::Ordering::Acquire),
                        )
                        .await?
                    } else {
                        false
                    };
                    discord_clips::pg_authority::handle_leased_event_mode(
                        self.pool.clone(),
                        self.discord.clone(),
                        self.links.clone(),
                        d.event.guild_id.as_str(),
                        &d.event.event_id.to_string(),
                        d.generation,
                        web_mode,
                    )
                    .await
                    .map_err(|_| Error::Storage)?;
                    // C already persists its own receipt. If its effect is uncertain,
                    // its handler returns an error and the parent is not ACKed.
                    if !self.received(d, consumer).await? {
                        return Err(Error::Storage);
                    }
                }
                "community-clips-media-retention" => {
                    let lifecycle = self.lifecycle.clone();
                    let id = d.event.event_id;
                    let gen = d.generation;
                    tokio::task::spawn_blocking(move || {
                        lifecycle.authority.retention_event(
                            &lifecycle.store,
                            id,
                            gen,
                            lifecycle.orphan_ttl,
                        )
                    })
                    .await
                    .map_err(|_| Error::Storage)?
                    .map_err(|_| Error::Storage)?;
                    self.record(d, consumer).await?;
                }
                "community-clips-ledger" => {
                    // The domain mutation and event already committed in one
                    // transaction. This is a durable local observation, not a
                    // claim that Discord, YouTube, or a browser was notified.
                    self.record(d, consumer).await?;
                }
                _ => return Err(Error::Invalid),
            }
        }
        Ok(())
    }
}
