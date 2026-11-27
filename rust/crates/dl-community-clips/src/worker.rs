//! Outbox pump with fencing. Consumers must implement durable idempotency
//! by (guild,event_id) and check rights/lease immediately before external effects.
use crate::{contract::*, store::db};
use chrono::{DateTime, Utc};
use serde_json::Value;
use sqlx::{PgPool, Row};
use uuid::Uuid;

#[derive(Debug, Clone)]
pub struct Delivery {
    pub event: Event,
    pub event_type: String,
    pub generation: i64,
    pub lease_until: DateTime<Utc>,
}
#[async_trait::async_trait]
pub trait Consumer: Send + Sync {
    /// Stable consumer identifier; receiver must deduplicate by tenant + event ID.
    fn name(&self) -> &'static str {
        "community-clips-dispatch"
    }
    async fn deliver(&self, delivery: &Delivery) -> Result<(), Error>;
}
pub struct Worker {
    pool: PgPool,
}
impl Worker {
    pub fn new(pool: PgPool) -> Self {
        Self { pool }
    }
    pub async fn lease_valid(&self, d: &Delivery) -> Result<bool, Error> {
        sqlx::query_scalar("SELECT EXISTS(SELECT 1 FROM community_clips.outbox o JOIN community_clips.guild_settings s USING(guild_id) WHERE o.guild_id=$1 AND event_id=$2 AND lease_generation=$3 AND lease_until>clock_timestamp() AND delivered_at IS NULL AND NOT dead_letter AND (s.enabled OR o.event_type='team.alert'))")
          .bind(d.event.guild_id.as_str()).bind(d.event.event_id).bind(d.generation).fetch_one(&self.pool).await.map_err(db)
    }
    pub async fn run_once(
        &self,
        guild: &Snowflake,
        consumer: &dyn Consumer,
    ) -> Result<bool, Error> {
        self.run_once_mode(guild, consumer, true).await
    }
    pub async fn run_once_mode(
        &self,
        guild: &Snowflake,
        consumer: &dyn Consumer,
        active: bool,
    ) -> Result<bool, Error> {
        let row = sqlx::query("SELECT * FROM community_clips.claim_outbox_mode($1,60,$2)")
            .bind(guild.as_str())
            .bind(active)
            .fetch_optional(&self.pool)
            .await
            .map_err(db)?;
        let Some(r) = row else { return Ok(false) };
        let d = Delivery {
            event: Envelope {
                version: 1,
                event_id: r.try_get::<Uuid, _>("event_id").map_err(db)?,
                guild_id: guild.clone(),
                request_id: r.try_get::<String, _>("request_id").map_err(db)?,
                occurred_at: r.try_get::<DateTime<Utc>, _>("occurred_at").map_err(db)?,
                payload: r.try_get::<Value, _>("payload").map_err(db)?,
            },
            event_type: r.try_get("event_type").map_err(db)?,
            generation: r.try_get("lease_generation").map_err(db)?,
            lease_until: r.try_get("lease_until").map_err(db)?,
        };
        if !self.lease_valid(&d).await? {
            return Err(Error::Rights);
        }
        let delivered = matches!(
            tokio::time::timeout(std::time::Duration::from_secs(45), consumer.deliver(&d)).await,
            Ok(Ok(()))
        );
        let query = if delivered {
            "SELECT community_clips.ack_outbox($1,$2,$3)"
        } else {
            "SELECT community_clips.retry_outbox($1,$2,$3)"
        };
        let mut tx = self.pool.begin().await.map_err(db)?;
        let fenced: bool = sqlx::query_scalar(query)
            .bind(guild.as_str())
            .bind(d.event.event_id)
            .bind(d.generation)
            .fetch_one(&mut *tx)
            .await
            .map_err(db)?;
        if !fenced {
            return Err(Error::Rights);
        }
        if delivered {
            sqlx::query("INSERT INTO community_clips.delivery_log(guild_id,event_id,consumer) VALUES($1,$2,$3) ON CONFLICT DO NOTHING")
                .bind(guild.as_str()).bind(d.event.event_id).bind(consumer.name())
                .execute(&mut *tx).await.map_err(db)?;
        }
        tx.commit().await.map_err(db)?;
        Ok(true)
    }
}
