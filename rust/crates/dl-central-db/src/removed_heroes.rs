use sqlx::PgConnection;

pub const REMOVED_HEROES_KV_NS: &str = "tierlist:removed_heroes";

pub async fn mark_hero_removed(conn: &mut PgConnection, hero_id: i64) -> Result<(), sqlx::Error> {
    sqlx::query(
        r#"
        INSERT INTO bot.kv_store (ns, k, v)
        VALUES ($1, $2::BIGINT::TEXT, EXTRACT(EPOCH FROM now())::BIGINT::TEXT)
        ON CONFLICT (ns, k) DO UPDATE
        SET v = EXCLUDED.v
        "#,
    )
    .bind(REMOVED_HEROES_KV_NS)
    .bind(hero_id)
    .execute(conn)
    .await?;
    Ok(())
}

pub async fn clear_hero_removal(conn: &mut PgConnection, hero_id: i64) -> Result<(), sqlx::Error> {
    sqlx::query("DELETE FROM bot.kv_store WHERE ns = $1 AND k = $2::BIGINT::TEXT")
        .bind(REMOVED_HEROES_KV_NS)
        .bind(hero_id)
        .execute(conn)
        .await?;
    Ok(())
}
