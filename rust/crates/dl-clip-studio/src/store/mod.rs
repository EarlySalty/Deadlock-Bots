pub mod audit;
pub mod clips;
pub mod outbox;
pub mod projects;
pub mod publications;
pub mod retention;
pub mod settings;

use crate::model::Page;
use crate::{Error, Result, PAGE_SIZE};
use sqlx::PgExecutor;

pub(crate) async fn cas_miss<'e>(
    executor: impl PgExecutor<'e>,
    table: &'static str,
    id: i64,
) -> Result<Error> {
    let sql = format!("SELECT EXISTS(SELECT 1 FROM clip_studio.{table} WHERE id = $1)");
    let exists: bool = sqlx::query_scalar(&sql)
        .bind(id)
        .fetch_one(executor)
        .await?;
    Ok(if exists {
        Error::Conflict
    } else {
        Error::NotFound
    })
}

pub(crate) const USABLE_CONSENT: &str = "EXISTS (SELECT 1 FROM clip_studio.consents k
     WHERE k.id = c.consent_id AND k.end_reason IS DISTINCT FROM 'revoked')";

pub(crate) fn usable_clip() -> String {
    format!("(c.state IN ('ready', 'published') AND c.media_path IS NOT NULL AND {USABLE_CONSENT})")
}

pub(crate) fn page<T>(mut rows: Vec<T>, id_of: impl Fn(&T) -> i64) -> Page<T> {
    let limit = usize::try_from(PAGE_SIZE).unwrap_or(50);
    let next_before_id = if rows.len() > limit {
        rows.truncate(limit);
        rows.last().map(id_of)
    } else {
        None
    };
    Page {
        rows,
        next_before_id,
    }
}
