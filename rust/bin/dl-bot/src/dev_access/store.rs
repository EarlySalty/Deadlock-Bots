use std::sync::Arc;
use std::time::Duration;

use sqlx::{PgPool, Row};

use super::ports::{
    Action, Claim, DevAccessStore, Grant, LinkDelivery, NewRequest, Request, StepRecord, StepState,
};

pub struct PgDevAccessStore {
    pool: PgPool,
}

impl PgDevAccessStore {
    pub fn new(pool: PgPool) -> Arc<Self> {
        Arc::new(Self { pool })
    }
}

fn db(err: sqlx::Error) -> String {
    format!("Datenbank: {err}")
}

fn id(value: u64) -> i64 {
    i64::try_from(value).unwrap_or(i64::MAX)
}

fn uid(value: i64) -> u64 {
    u64::try_from(value).unwrap_or_default()
}

fn request_from_row(row: &sqlx::postgres::PgRow) -> Result<Request, String> {
    let action: String = row.try_get("action").map_err(db)?;
    Ok(Request {
        id: row.try_get("id").map_err(db)?,
        action: Action::parse(&action).ok_or_else(|| format!("unbekannte Aktion {action}"))?,
        guild_id: uid(row.try_get("guild_id").map_err(db)?),
        channel_id: uid(row.try_get("channel_id").map_err(db)?),
        prompt_message_id: row
            .try_get::<Option<i64>, _>("prompt_message_id")
            .map_err(db)?
            .map(uid),
        requested_by: row
            .try_get::<Option<i64>, _>("requested_by")
            .map_err(db)?
            .map(uid)
            .unwrap_or_default(),
        target_user_id: uid(row.try_get("target_user_id").map_err(db)?),
        github_login: row.try_get("github_login").map_err(db)?,
        github_user_id: row
            .try_get::<Option<i64>, _>("github_user_id")
            .map_err(db)?
            .map(uid),
        claim: row.try_get("claim_seq").map_err(db)?,
        cancelled: row.try_get("cancelled").map_err(db)?,
    })
}

const REQUEST_COLUMNS: &str = "id, action, guild_id, channel_id, prompt_message_id, requested_by, target_user_id, github_login, github_user_id, claim_seq, status = 'cancelled' AS cancelled";

#[async_trait::async_trait]
impl DevAccessStore for PgDevAccessStore {
    async fn create(&self, request: &NewRequest) -> Result<i64, String> {
        sqlx::query_scalar(
            "INSERT INTO core.dev_access_requests
                (action, guild_id, channel_id, source_message_id, requested_by, target_user_id,
                 github_login, github_user_id, status, expires_at)
             VALUES ($1, $2, $3, $4, $5, $6, $7, $8, 'pending', now() + make_interval(secs => $9))
             RETURNING id",
        )
        .bind(request.action.as_str())
        .bind(id(request.guild_id))
        .bind(id(request.channel_id))
        .bind(id(request.source_message_id))
        .bind(id(request.requested_by))
        .bind(id(request.target_user_id))
        .bind(&request.github_login)
        .bind(request.github_user_id.map(id))
        .bind(request.ttl_secs as f64)
        .fetch_one(&self.pool)
        .await
        .map_err(db)
    }

    async fn set_prompt(&self, request_id: i64, message_id: u64) -> Result<(), String> {
        sqlx::query("UPDATE core.dev_access_requests SET prompt_message_id = $2 WHERE id = $1")
            .bind(request_id)
            .bind(id(message_id))
            .execute(&self.pool)
            .await
            .map(|_| ())
            .map_err(db)
    }

    async fn get(&self, request_id: i64) -> Result<Option<Request>, String> {
        let row = sqlx::query(&format!(
            "SELECT {REQUEST_COLUMNS} FROM core.dev_access_requests WHERE id = $1"
        ))
        .bind(request_id)
        .fetch_optional(&self.pool)
        .await
        .map_err(db)?;
        row.as_ref().map(request_from_row).transpose()
    }

    async fn claim(&self, request_id: i64, clicker: u64) -> Result<Claim, String> {
        let claimed = sqlx::query(&format!(
            "UPDATE core.dev_access_requests AS r
                SET status = 'running', claim_seq = claim_seq + 1, claimed_at = now(),
                    confirmed_at = COALESCE(confirmed_at, now())
              WHERE id = $1 AND requested_by = $2
                AND NOT EXISTS (SELECT 1 FROM core.dev_access_requests newer
                                 WHERE newer.target_user_id = r.target_user_id
                                   AND newer.id > r.id AND newer.confirmed_at IS NOT NULL)
                AND ((status = 'pending' AND expires_at > now()) OR status = 'partial')
          RETURNING {REQUEST_COLUMNS}"
        ))
        .bind(request_id)
        .bind(id(clicker))
        .fetch_optional(&self.pool)
        .await;
        let claimed = match claimed {
            Ok(claimed) => claimed,
            Err(err)
                if err
                    .as_database_error()
                    .is_some_and(|err| err.is_unique_violation()) =>
            {
                return Ok(Claim::TargetBusy)
            }
            Err(err) => return Err(db(err)),
        };
        if let Some(row) = claimed {
            return request_from_row(&row).map(Claim::Claimed);
        }
        let expired = sqlx::query(
            "UPDATE core.dev_access_requests SET status = 'expired'
              WHERE id = $1 AND status IN ('pending', 'expired') AND expires_at <= now()
          RETURNING id",
        )
        .bind(request_id)
        .fetch_optional(&self.pool)
        .await
        .map_err(db)?;
        if expired.is_some() {
            return Ok(Claim::Expired);
        }
        let superseded: Option<bool> = sqlx::query_scalar(
            "SELECT EXISTS (SELECT 1 FROM core.dev_access_requests newer
                             WHERE newer.target_user_id = r.target_user_id
                               AND newer.id > r.id AND newer.confirmed_at IS NOT NULL)
               FROM core.dev_access_requests r WHERE r.id = $1",
        )
        .bind(request_id)
        .fetch_optional(&self.pool)
        .await
        .map_err(db)?;
        Ok(match superseded {
            Some(true) => Claim::Superseded,
            Some(false) => Claim::Busy,
            None => Claim::Missing,
        })
    }

    async fn cancel(&self, request_id: i64, clicker: u64) -> Result<bool, String> {
        sqlx::query(
            "UPDATE core.dev_access_requests SET status = 'cancelled', finished_at = now()
              WHERE id = $1 AND requested_by = $2 AND status = 'pending'",
        )
        .bind(request_id)
        .bind(id(clicker))
        .execute(&self.pool)
        .await
        .map(|result| result.rows_affected() == 1)
        .map_err(db)
    }

    async fn steps(&self, request_id: i64) -> Result<Vec<StepRecord>, String> {
        let rows = sqlx::query(
            "SELECT step_key, status, external_id, detail FROM core.dev_access_steps WHERE request_id = $1",
        )
        .bind(request_id)
        .fetch_all(&self.pool)
        .await
        .map_err(db)?;
        rows.iter()
            .map(|row| {
                let status: String = row.try_get("status").map_err(db)?;
                Ok(StepRecord {
                    key: row.try_get("step_key").map_err(db)?,
                    state: StepState::parse(&status),
                    external_id: row.try_get("external_id").map_err(db)?,
                    detail: row.try_get("detail").map_err(db)?,
                })
            })
            .collect()
    }

    async fn record_step(&self, request_id: i64, step: &StepRecord) -> Result<(), String> {
        sqlx::query(
            "INSERT INTO core.dev_access_steps (request_id, step_key, status, external_id, detail)
             VALUES ($1, $2, $3, $4, $5)
             ON CONFLICT (request_id, step_key) DO UPDATE
                SET status = EXCLUDED.status,
                    external_id = COALESCE(EXCLUDED.external_id, core.dev_access_steps.external_id),
                    detail = EXCLUDED.detail,
                    attempts = core.dev_access_steps.attempts + 1,
                    updated_at = now()",
        )
        .bind(request_id)
        .bind(&step.key)
        .bind(step.state.as_str())
        .bind(&step.external_id)
        .bind(&step.detail)
        .execute(&self.pool)
        .await
        .map(|_| ())
        .map_err(db)
    }

    async fn hold(&self, request_id: i64, claim: i64) -> Result<bool, String> {
        sqlx::query(
            "UPDATE core.dev_access_requests SET claimed_at = now()
              WHERE id = $1 AND claim_seq = $2 AND status = 'running'",
        )
        .bind(request_id)
        .bind(claim)
        .execute(&self.pool)
        .await
        .map(|result| result.rows_affected() == 1)
        .map_err(db)
    }

    async fn finish(&self, request_id: i64, claim: i64, complete: bool) -> Result<bool, String> {
        sqlx::query(
            "UPDATE core.dev_access_requests SET status = $3, finished_at = now()
              WHERE id = $1 AND claim_seq = $2 AND status = 'running'",
        )
        .bind(request_id)
        .bind(claim)
        .bind(if complete { "done" } else { "partial" })
        .execute(&self.pool)
        .await
        .map(|result| result.rows_affected() == 1)
        .map_err(db)
    }

    async fn release_running(
        &self,
        older_than: Duration,
        target_user_id: Option<u64>,
    ) -> Result<Vec<Request>, String> {
        let rows = sqlx::query(&format!(
            "UPDATE core.dev_access_requests SET status = 'partial', claim_seq = claim_seq + 1
              WHERE status = 'running'
                AND claimed_at <= now() - make_interval(secs => $1)
                AND ($2::bigint IS NULL OR target_user_id = $2)
          RETURNING {REQUEST_COLUMNS}"
        ))
        .bind(older_than.as_secs_f64())
        .bind(target_user_id.map(id))
        .fetch_all(&self.pool)
        .await
        .map_err(db)?;
        rows.iter().map(request_from_row).collect()
    }

    async fn mark_link_sent(
        &self,
        target_user_id: u64,
        resource: &str,
        external_id: &str,
    ) -> Result<(), String> {
        sqlx::query(
            "UPDATE core.dev_access_grants
                SET link_sent_at = now(),
                    link_uncertain_request_id = NULL
              WHERE target_user_id = $1 AND resource = $2 AND external_id = $3
                AND revoked_at IS NULL",
        )
        .bind(id(target_user_id))
        .bind(resource)
        .bind(external_id)
        .execute(&self.pool)
        .await
        .map(|_| ())
        .map_err(db)
    }

    async fn mark_link_uncertain(
        &self,
        target_user_id: u64,
        resource: &str,
        external_id: &str,
        request_id: i64,
    ) -> Result<(), String> {
        sqlx::query(
            "UPDATE core.dev_access_grants
                SET link_uncertain_request_id = $4
              WHERE target_user_id = $1 AND resource = $2 AND external_id = $3
                AND revoked_at IS NULL
                AND link_sent_at IS NULL",
        )
        .bind(id(target_user_id))
        .bind(resource)
        .bind(external_id)
        .bind(request_id)
        .execute(&self.pool)
        .await
        .map(|_| ())
        .map_err(db)
    }

    async fn clear_link_uncertain(
        &self,
        target_user_id: u64,
        resource: &str,
        external_id: &str,
        request_id: i64,
    ) -> Result<(), String> {
        sqlx::query(
            "UPDATE core.dev_access_grants
                SET link_uncertain_request_id = NULL
              WHERE target_user_id = $1 AND resource = $2 AND external_id = $3
                AND revoked_at IS NULL
                AND link_sent_at IS NULL
                AND link_uncertain_request_id = $4",
        )
        .bind(id(target_user_id))
        .bind(resource)
        .bind(external_id)
        .bind(request_id)
        .execute(&self.pool)
        .await
        .map(|_| ())
        .map_err(db)
    }

    async fn active_grants(&self, target_user_id: u64) -> Result<Vec<Grant>, String> {
        let rows = sqlx::query(
            "SELECT resource, github_login, github_user_id, external_id,
                    link_sent_at IS NOT NULL AS link_sent,
                    link_uncertain_request_id,
                    prior_share_unknown
               FROM core.dev_access_grants
              WHERE target_user_id = $1 AND revoked_at IS NULL
              ORDER BY granted_at DESC",
        )
        .bind(id(target_user_id))
        .fetch_all(&self.pool)
        .await
        .map_err(db)?;
        rows.iter()
            .map(|row| {
                let link_sent: bool = row.try_get("link_sent").map_err(db)?;
                let uncertain_request_id: Option<i64> =
                    row.try_get("link_uncertain_request_id").map_err(db)?;
                let link_delivery = if link_sent {
                    LinkDelivery::Sent
                } else if let Some(request_id) = uncertain_request_id {
                    LinkDelivery::Uncertain { request_id }
                } else {
                    LinkDelivery::Pending
                };
                Ok(Grant {
                    resource: row.try_get("resource").map_err(db)?,
                    github_login: row.try_get("github_login").map_err(db)?,
                    github_user_id: row
                        .try_get::<Option<i64>, _>("github_user_id")
                        .map_err(db)?
                        .map(uid),
                    external_id: row.try_get("external_id").map_err(db)?,
                    link_delivery,
                    prior_share_unknown: row.try_get("prior_share_unknown").map_err(db)?,
                })
            })
            .collect()
    }

    async fn record_grant(
        &self,
        target_user_id: u64,
        request_id: i64,
        grant: &Grant,
    ) -> Result<(), String> {
        sqlx::query(
            "INSERT INTO core.dev_access_grants
                (target_user_id, resource, github_login, external_id, granted_request_id, github_user_id,
                 prior_share_unknown)
             VALUES ($1, $2, $3, $4, $5, $6, $7)
             ON CONFLICT (target_user_id, resource) DO UPDATE
                SET github_login = EXCLUDED.github_login,
                    github_user_id = EXCLUDED.github_user_id,
                    external_id = EXCLUDED.external_id,
                    granted_request_id = EXCLUDED.granted_request_id,
                    granted_at = now(),
                    link_sent_at = NULL,
                    link_uncertain_request_id = NULL,
                    prior_share_unknown = EXCLUDED.prior_share_unknown
                        OR (core.dev_access_grants.revoked_at IS NULL
                            AND core.dev_access_grants.prior_share_unknown),
                    revoked_request_id = NULL,
                    revoked_at = NULL",
        )
        .bind(id(target_user_id))
        .bind(&grant.resource)
        .bind(&grant.github_login)
        .bind(&grant.external_id)
        .bind(request_id)
        .bind(grant.github_user_id.map(id))
        .bind(grant.prior_share_unknown)
        .execute(&self.pool)
        .await
        .map(|_| ())
        .map_err(db)
    }

    async fn revoke_grant(
        &self,
        target_user_id: u64,
        request_id: i64,
        resource: &str,
    ) -> Result<(), String> {
        sqlx::query(
            "UPDATE core.dev_access_grants SET revoked_request_id = $3, revoked_at = now()
              WHERE target_user_id = $1 AND resource = $2 AND revoked_at IS NULL",
        )
        .bind(id(target_user_id))
        .bind(resource)
        .bind(request_id)
        .execute(&self.pool)
        .await
        .map(|_| ())
        .map_err(db)
    }

    async fn account_holder(
        &self,
        github_user_id: u64,
        except_target: u64,
    ) -> Result<Option<u64>, String> {
        sqlx::query_scalar::<_, i64>(
            "SELECT target_user_id FROM core.dev_access_grants
              WHERE github_user_id = $1 AND target_user_id <> $2 AND revoked_at IS NULL
              ORDER BY granted_at DESC LIMIT 1",
        )
        .bind(id(github_user_id))
        .bind(id(except_target))
        .fetch_optional(&self.pool)
        .await
        .map(|holder| holder.map(uid))
        .map_err(db)
    }

    async fn reminder_sent(&self, key: &str) -> Result<bool, String> {
        sqlx::query_scalar::<_, bool>(
            "SELECT EXISTS (SELECT 1 FROM core.dev_access_reminders WHERE reminder_key = $1)",
        )
        .bind(key)
        .fetch_one(&self.pool)
        .await
        .map_err(db)
    }

    async fn mark_reminder(&self, key: &str) -> Result<(), String> {
        sqlx::query(
            "INSERT INTO core.dev_access_reminders (reminder_key) VALUES ($1) ON CONFLICT DO NOTHING",
        )
        .bind(key)
        .execute(&self.pool)
        .await
        .map(|_| ())
        .map_err(db)
    }
}
