use anyhow::{bail, ensure};
use sqlx::{PgConnection, PgPool};

const LIVE_DATABASES: [&str; 1] = ["deadlock"];

pub async fn run(pool: &PgPool, guild_id: i64) -> anyhow::Result<i64> {
    ensure!(guild_id > 0, "guild id must be positive");
    let mut tx = pool.begin().await?;
    let database: String = sqlx::query_scalar("SELECT current_database()")
        .fetch_one(&mut *tx)
        .await?;
    refuse_live(&database)?;
    let previous: i64 = sqlx::query_scalar("SELECT core.home_guild_id()")
        .fetch_one(&mut *tx)
        .await?;
    refuse_other_servers(&mut tx, previous).await?;
    sqlx::query(&format!(
        "CREATE OR REPLACE FUNCTION core.home_guild_id() RETURNS bigint \
         LANGUAGE sql IMMUTABLE PARALLEL SAFE AS $$ SELECT {guild_id}::bigint $$"
    ))
    .execute(&mut *tx)
    .await?;
    let moved =
        sqlx::query("UPDATE core.guild_installs SET guild_id = $1 WHERE guild_id = $2 AND is_home")
            .bind(guild_id)
            .bind(previous)
            .execute(&mut *tx)
            .await?
            .rows_affected();
    ensure!(moved == 1, "home install row is missing");
    tx.commit().await?;
    Ok(previous)
}

fn refuse_live(database: &str) -> anyhow::Result<()> {
    ensure!(
        !LIVE_DATABASES.contains(&database),
        "refused: {database} is the live database"
    );
    Ok(())
}

async fn refuse_other_servers(conn: &mut PgConnection, home: i64) -> anyhow::Result<()> {
    let columns: Vec<(String, String)> = sqlx::query_as(
        "SELECT format('%I.%I', c.table_schema, c.table_name), quote_ident(c.column_name) \
         FROM information_schema.columns c \
         JOIN information_schema.tables t USING (table_schema, table_name) \
         WHERE t.table_type = 'BASE TABLE' AND c.column_name LIKE '%guild\\_id' \
         AND c.table_schema NOT IN ('pg_catalog', 'information_schema') \
         ORDER BY 1, 2",
    )
    .fetch_all(&mut *conn)
    .await?;
    for (table, column) in columns {
        let foreign: bool = sqlx::query_scalar(&format!(
            "SELECT EXISTS(SELECT 1 FROM {table} \
             WHERE {column} IS NOT NULL AND {column}::text <> $1)"
        ))
        .bind(home.to_string())
        .fetch_one(&mut *conn)
        .await?;
        if foreign {
            bail!("refused: {table} already holds another server");
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use dl_central_db::test_pool;

    use super::*;

    async fn home(pool: &PgPool) -> (i64, i64) {
        sqlx::query_as(
            "SELECT core.home_guild_id(), guild_id FROM core.guild_installs WHERE is_home",
        )
        .fetch_one(pool)
        .await
        .expect("home")
    }

    #[tokio::test]
    async fn moves_the_function_and_the_home_row_on_a_fresh_database() {
        let db = test_pool().await.expect("test database");
        run(&db, 4242).await.expect("test home");
        assert_eq!(home(&db).await, (4242, 4242));
    }

    #[tokio::test]
    async fn refuses_a_database_with_another_server() {
        let db = test_pool().await.expect("test database");
        let before = home(&db).await;
        sqlx::query("INSERT INTO core.guild_installs (guild_id) VALUES (111)")
            .execute(&*db)
            .await
            .expect("other server");
        assert!(run(&db, 4242).await.is_err());
        assert_eq!(home(&db).await, before);
    }

    #[test]
    fn refuses_the_live_database() {
        assert!(refuse_live("deadlock").is_err());
        assert!(refuse_live("deadlock_test").is_ok());
    }
}
