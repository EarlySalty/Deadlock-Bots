use sqlx::{Postgres, Transaction};

use crate::StoreError;

pub(crate) async fn storable(
    tx: &mut Transaction<'_, Postgres>,
    person: Option<i64>,
) -> Result<Option<i64>, StoreError> {
    let Some(person) = person else {
        return Ok(None);
    };
    let hidden = dl_central_db::lock_user_privacy_and_is_opted_out(tx, person).await?;
    Ok((!hidden).then_some(person))
}
