use anyhow::{bail, ensure, Context};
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
    let columns = server_columns(&mut tx).await?;
    refuse_other_servers(&mut tx, &columns, previous).await?;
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
    move_home_rows(&mut tx, &columns, previous, guild_id).await?;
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

async fn server_columns(conn: &mut PgConnection) -> sqlx::Result<Vec<(String, String)>> {
    sqlx::query_as(
        "SELECT format('%I.%I', c.table_schema, c.table_name), quote_ident(c.column_name) \
         FROM information_schema.columns c \
         JOIN information_schema.tables t USING (table_schema, table_name) \
         WHERE t.table_type = 'BASE TABLE' AND c.column_name LIKE '%guild\\_id' \
         AND c.table_schema NOT IN ('pg_catalog', 'information_schema') \
         ORDER BY 1, 2",
    )
    .fetch_all(conn)
    .await
}

async fn refuse_other_servers(
    conn: &mut PgConnection,
    columns: &[(String, String)],
    home: i64,
) -> anyhow::Result<()> {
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

async fn move_home_rows(
    conn: &mut PgConnection,
    columns: &[(String, String)],
    previous: i64,
    home: i64,
) -> anyhow::Result<()> {
    sqlx::query("SET LOCAL session_replication_role = replica")
        .execute(&mut *conn)
        .await
        .context("moving append-only rows needs a superuser")?;
    for (table, column) in columns {
        sqlx::query(&format!(
            "UPDATE {table} SET {column} = '{home}' WHERE {column}::text = $1"
        ))
        .bind(previous.to_string())
        .execute(&mut *conn)
        .await
        .with_context(|| format!("moving {table}.{column}"))?;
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

    async fn rows_on_another_server(pool: &PgPool) -> Vec<(String, i64)> {
        let tables: Vec<String> = sqlx::query_scalar(
            "SELECT a.attrelid::regclass::text FROM pg_attribute a \
             JOIN pg_class c ON c.oid = a.attrelid AND c.relkind IN ('r', 'p') \
             WHERE a.attname = 'guild_id' AND NOT a.attisdropped ORDER BY 1",
        )
        .fetch_all(pool)
        .await
        .expect("server tables");
        assert!(tables.len() > 99);
        let mut hits = Vec::new();
        for table in tables {
            let count: i64 = sqlx::query_scalar(&format!(
                "SELECT count(*) FROM {table} \
                 WHERE guild_id::text <> core.home_guild_id()::text"
            ))
            .fetch_one(pool)
            .await
            .expect("count rows");
            if count > 0 {
                hits.push((table, count));
            }
        }
        hits
    }

    #[tokio::test]
    async fn takes_the_seeded_rows_along_and_can_run_again() {
        let db = test_pool().await.expect("test database");
        let first = home(&db).await.0;
        for (previous, next) in [(first, 4242), (4242, 4343)] {
            assert_eq!(run(&db, next).await.expect("test home"), previous);
            assert_eq!(home(&db).await, (next, next));
            assert_eq!(rows_on_another_server(&db).await, []);
        }
        let preset: i64 = sqlx::query_scalar(
            "SELECT id FROM turnier.tournament_presets WHERE preset_key = 'quick_pug_6v6'",
        )
        .fetch_one(&*db)
        .await
        .expect("seeded preset");
        for insert in [
            "INSERT INTO turnier.pug_requests (preset_id, requested_by, start_at) \
             VALUES ($1, 9, now())",
            "INSERT INTO turnier.tournament_proposals \
             (preset_id, config_json, created_at, source, state) \
             VALUES ($1, '{}', now(), 'x', 'x')",
            "INSERT INTO turnier.tournaments \
             (preset_id, auto_lobby_enabled, bracket_format, created_at, created_by, \
              exclude_from_leaderboard, invite_mode, is_test, match_objective, name, \
              no_show_grace_minutes, series_format, source, status, team_formation, team_size, \
              tournament_game_mode, tournament_mode, updated_at) \
             VALUES ($1, false, 'x', now(), 9, false, 'x', true, 'x', 'x', \
                     1, 1, 'x', 'x', 'auto', 6, 'x', 'x', now())",
        ] {
            sqlx::query(insert)
                .bind(preset)
                .execute(&*db)
                .await
                .unwrap_or_else(|err| panic!("{insert}: {err}"));
        }
        sqlx::query("UPDATE scrim.runtime_control_history SET guild_id = guild_id")
            .execute(&*db)
            .await
            .expect_err("the journal must refuse updates again");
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
