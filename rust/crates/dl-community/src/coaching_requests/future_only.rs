use super::*;

pub const FUTURE_ONLY_STEP: &str = "future_only";

pub(super) fn future_only_sql() -> &'static str {
    "EXISTS (SELECT 1 FROM coaching.launch_steps fo
              JOIN coaching.launch_steps la ON la.step = 'launch'
               AND la.started_at = fo.started_at AND la.done_at IS NOT NULL
              WHERE fo.step = 'future_only' AND fo.done_at IS NOT NULL)"
}

pub async fn future_only_active(pool: &PgPool) -> Result<bool, String> {
    let (present, valid): (bool, bool) = sqlx::query_as(&format!(
        "SELECT EXISTS (SELECT 1 FROM coaching.launch_steps WHERE step = 'future_only'), {}",
        future_only_sql()
    ))
    .fetch_one(pool)
    .await
    .map_err(|err| err.to_string())?;
    if present && !valid {
        return Err("Future-only launch marker is incomplete or inconsistent".into());
    }
    Ok(valid)
}

pub async fn activate_future_only(pool: &PgPool) -> Result<bool, String> {
    let mut tx = pool.begin().await.map_err(|err| err.to_string())?;
    advisory_lock(&mut tx, super::launch::LAUNCH_LOCK_KEY)
        .await
        .map_err(|err| err.to_string())?;
    let existing: Vec<String> =
        sqlx::query_scalar("SELECT step FROM coaching.launch_steps ORDER BY step")
            .fetch_all(&mut *tx)
            .await
            .map_err(|err| err.to_string())?;
    if !existing.is_empty() {
        let active: bool = sqlx::query_scalar(&format!("SELECT {}", future_only_sql()))
            .fetch_one(&mut *tx)
            .await
            .map_err(|err| err.to_string())?;
        if active {
            tx.commit().await.map_err(|err| err.to_string())?;
            return Ok(false);
        }
        return Err("Coaching launch already started; future-only activation refused".into());
    }
    sqlx::query(
        "INSERT INTO coaching.launch_steps(step, started_at, done_at)
         VALUES ('launch', statement_timestamp(), statement_timestamp()),
                ('future_only', statement_timestamp(), statement_timestamp())",
    )
    .execute(&mut *tx)
    .await
    .map_err(|err| err.to_string())?;
    tx.commit().await.map_err(|err| err.to_string())?;
    Ok(true)
}

impl CoachingRequests {
    pub(super) async fn request_delivery_allowed(&self, request_id: i64) -> Result<bool, String> {
        sqlx::query_scalar(&format!(
            "SELECT CASE WHEN NOT ({mode}) AND NOT $2 THEN TRUE ELSE ({mode}) AND EXISTS (
                SELECT 1 FROM coaching.requests r
                 WHERE r.bot_request_id = $1 AND {after_launch}
            ) END",
            mode = future_only_sql(),
            after_launch = after_launch_sql("r.created_at"),
        ))
        .bind(i64_to_i32(request_id, "request_id").map_err(|err| err.to_string())?)
        .bind(self.port.future_only_delivery_required())
        .fetch_one(&self.pool)
        .await
        .map_err(|err| err.to_string())
    }

    pub(super) async fn session_delivery_allowed(&self, session_id: &str) -> Result<bool, String> {
        sqlx::query_scalar(&format!(
            "SELECT CASE WHEN NOT ({mode}) AND NOT $2 THEN TRUE ELSE ({mode}) AND EXISTS (
                SELECT 1 FROM coaching.sessions s
                JOIN coaching.requests r ON (
                    r.bot_request_id = s.bot_request_id
                    OR (s.bot_request_id IS NULL AND s.website_request_id IS NOT NULL
                        AND s.website_request_id = r.website_request_id)
                )
                 WHERE s.id = $1 AND {session_after_launch} AND {request_after_launch}
            ) END",
            mode = future_only_sql(),
            session_after_launch = after_launch_sql("s.created_at"),
            request_after_launch = after_launch_sql("r.created_at"),
        ))
        .bind(session_id)
        .bind(self.port.future_only_delivery_required())
        .fetch_one(&self.pool)
        .await
        .map_err(|err| err.to_string())
    }
}
