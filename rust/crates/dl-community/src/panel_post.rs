use chrono::{DateTime, Utc};
use dl_central_db::kv;
use sqlx::PgPool;

pub(crate) const PENDING_KV_KEY: &str = "post_pending_since";

pub(crate) async fn pending_since(
    pool: &PgPool,
    ns: &str,
) -> Result<Option<DateTime<Utc>>, String> {
    let raw = kv::get(pool, ns, PENDING_KV_KEY)
        .await
        .map_err(|err| err.to_string())?;
    raw.map(|value| {
        DateTime::parse_from_rfc3339(&value)
            .map(|at| at.with_timezone(&Utc))
            .map_err(|err| err.to_string())
    })
    .transpose()
}

pub(crate) async fn mark_pending(pool: &PgPool, ns: &str) -> Result<(), String> {
    kv::set_if_absent(pool, ns, PENDING_KV_KEY, &Utc::now().to_rfc3339())
        .await
        .map(|_| ())
        .map_err(|err| err.to_string())
}

pub(crate) async fn clear_pending(pool: &PgPool, ns: &str) {
    if let Err(err) = kv::delete(pool, ns, PENDING_KV_KEY).await {
        tracing::warn!(%err, ns, "Vormerkung für den Panel-Post konnte nicht gelöscht werden");
    }
}
