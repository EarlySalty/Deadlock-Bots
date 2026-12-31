use super::CoachingRequests;
use crate::db::u64_to_i64;

const ERASURE_BATCH: i64 = 25;

impl CoachingRequests {
    pub(super) async fn queue_discord_erasure(
        &self,
        kind: &str,
        channel_id: u64,
        message_id: u64,
    ) -> Result<(), String> {
        let channel = u64_to_i64(channel_id, "channel_id").map_err(|error| error.to_string())?;
        let message = u64_to_i64(message_id, "message_id").map_err(|error| error.to_string())?;
        sqlx::query(
            "INSERT INTO coaching.discord_erasure_queue(kind, channel_id, message_id)
             VALUES ($1, $2, $3)
             ON CONFLICT DO NOTHING",
        )
        .bind(kind)
        .bind(channel)
        .bind(message)
        .execute(&self.pool)
        .await
        .map_err(|error| error.to_string())?;
        Ok(())
    }

    pub(super) async fn process_discord_erasure_queue(&self) {
        let rows: Vec<(String, i64, i64)> = match sqlx::query_as(
            "SELECT kind, channel_id, message_id
               FROM coaching.discord_erasure_queue
              ORDER BY attempts, updated_at, created_at
              LIMIT $1",
        )
        .bind(ERASURE_BATCH)
        .fetch_all(&self.pool)
        .await
        {
            Ok(rows) => rows,
            Err(error) => {
                tracing::warn!(%error, "Discord-Löschwarteschlange für Coaching konnte nicht gelesen werden");
                return;
            }
        };
        for (kind, channel_id, message_id) in rows {
            let outcome = self
                .erase_discord_target(&kind, channel_id, message_id)
                .await;
            let statement = match &outcome {
                Ok(()) => {
                    "DELETE FROM coaching.discord_erasure_queue
                      WHERE kind = $1 AND channel_id = $2 AND message_id = $3"
                }
                Err(error) => {
                    tracing::warn!(%error, %kind, channel_id, message_id, "Coaching-Inhalt konnte noch nicht gelöscht werden");
                    "UPDATE coaching.discord_erasure_queue
                        SET attempts = attempts + 1, updated_at = now()
                      WHERE kind = $1 AND channel_id = $2 AND message_id = $3"
                }
            };
            if let Err(error) = sqlx::query(statement)
                .bind(&kind)
                .bind(channel_id)
                .bind(message_id)
                .execute(&self.pool)
                .await
            {
                tracing::warn!(%error, %kind, channel_id, message_id, "Coaching-Löschung konnte nicht verbucht werden");
            }
        }
    }

    async fn erase_discord_target(
        &self,
        kind: &str,
        channel_id: i64,
        message_id: i64,
    ) -> Result<(), String> {
        let channel = u64::try_from(channel_id).map_err(|error| error.to_string())?;
        if kind == "thread" {
            return self.port.delete_thread(channel).await;
        }
        let message = u64::try_from(message_id).map_err(|error| error.to_string())?;
        self.port.delete_message(channel, message).await
    }
}
