use sqlx::PgPool;

use crate::CentralDbError;

pub async fn get(pool: &PgPool, ns: &str, key: &str) -> Result<Option<String>, CentralDbError> {
    let row = sqlx::query!(
        r#"
        SELECT v
        FROM bot.kv_store
        WHERE ns = $1
          AND k = $2
        "#,
        ns,
        key,
    )
    .fetch_optional(pool)
    .await?;

    Ok(row.map(|row| row.v))
}

pub async fn set(pool: &PgPool, ns: &str, key: &str, value: &str) -> Result<(), CentralDbError> {
    sqlx::query!(
        r#"
        INSERT INTO bot.kv_store (ns, k, v)
        VALUES ($1, $2, $3)
        ON CONFLICT (ns, k) DO UPDATE
        SET v = EXCLUDED.v
        "#,
        ns,
        key,
        value,
    )
    .execute(pool)
    .await?;

    Ok(())
}

pub async fn set_if_absent(
    pool: &PgPool,
    ns: &str,
    key: &str,
    value: &str,
) -> Result<bool, CentralDbError> {
    let result = sqlx::query(
        r#"
        INSERT INTO bot.kv_store (ns, k, v)
        VALUES ($1, $2, $3)
        ON CONFLICT (ns, k) DO NOTHING
        "#,
    )
    .bind(ns)
    .bind(key)
    .bind(value)
    .execute(pool)
    .await?;

    Ok(result.rows_affected() == 1)
}

pub async fn delete(pool: &PgPool, ns: &str, key: &str) -> Result<(), CentralDbError> {
    sqlx::query!(
        r#"
        DELETE FROM bot.kv_store
        WHERE ns = $1
          AND k = $2
        "#,
        ns,
        key,
    )
    .execute(pool)
    .await?;

    Ok(())
}

fn guild_key(guild_id: i64, key: &str) -> String {
    format!("g:{guild_id}:{key}")
}

pub async fn guild_get(
    pool: &PgPool,
    guild_id: i64,
    ns: &str,
    key: &str,
) -> Result<Option<String>, CentralDbError> {
    get(pool, ns, &guild_key(guild_id, key)).await
}

pub async fn guild_set(
    pool: &PgPool,
    guild_id: i64,
    ns: &str,
    key: &str,
    value: &str,
) -> Result<(), CentralDbError> {
    set(pool, ns, &guild_key(guild_id, key), value).await
}

pub async fn guild_delete(
    pool: &PgPool,
    guild_id: i64,
    ns: &str,
    key: &str,
) -> Result<(), CentralDbError> {
    delete(pool, ns, &guild_key(guild_id, key)).await
}
