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
    let previous = move_home(&mut tx, guild_id).await?;
    tx.commit().await?;
    Ok(previous)
}

async fn move_home(conn: &mut PgConnection, guild_id: i64) -> anyhow::Result<i64> {
    let previous: i64 = sqlx::query_scalar("SELECT core.home_guild_id()")
        .fetch_one(&mut *conn)
        .await?;
    let columns = server_columns(&mut *conn).await?;
    refuse_other_servers(&mut *conn, &columns, previous).await?;
    let keys = server_foreign_keys(&mut *conn).await?;
    defer_checks(&mut *conn, &columns, &keys).await?;
    sqlx::query(&format!(
        "CREATE OR REPLACE FUNCTION core.home_guild_id() RETURNS bigint \
         LANGUAGE sql IMMUTABLE PARALLEL SAFE AS $$ SELECT {guild_id}::bigint $$"
    ))
    .execute(&mut *conn)
    .await?;
    let moved =
        sqlx::query("UPDATE core.guild_installs SET guild_id = $1 WHERE guild_id = $2 AND is_home")
            .bind(guild_id)
            .bind(previous)
            .execute(&mut *conn)
            .await?
            .rows_affected();
    ensure!(moved == 1, "home install row is missing");
    move_home_rows(&mut *conn, &columns, previous, guild_id).await?;
    restore_checks(&mut *conn, &columns, &keys).await?;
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

async fn server_foreign_keys(conn: &mut PgConnection) -> sqlx::Result<Vec<(String, String)>> {
    sqlx::query_as(
        "SELECT format('%I.%I', n.nspname, c.relname), quote_ident(f.conname) \
         FROM pg_constraint f \
         JOIN pg_class c ON c.oid = f.conrelid \
         JOIN pg_namespace n ON n.oid = c.relnamespace \
         WHERE f.contype = 'f' AND NOT f.condeferrable AND f.conparentid = 0 \
         AND EXISTS (SELECT 1 FROM pg_attribute a WHERE a.attrelid = f.conrelid \
                     AND a.attnum = ANY (f.conkey) AND a.attname LIKE '%guild\\_id') \
         ORDER BY 1, 2",
    )
    .fetch_all(conn)
    .await
}

fn for_each(entries: &[(String, String)], statement: &str) -> String {
    entries
        .iter()
        .map(|(table, name)| statement.replace("{table}", table).replace("{name}", name))
        .collect()
}

async fn defer_checks(
    conn: &mut PgConnection,
    columns: &[(String, String)],
    keys: &[(String, String)],
) -> anyhow::Result<()> {
    let statements = [
        for_each(
            keys,
            "ALTER TABLE {table} ALTER CONSTRAINT {name} DEFERRABLE; ",
        ),
        for_each(columns, "ALTER TABLE {table} DISABLE TRIGGER USER; "),
        "SET CONSTRAINTS ALL DEFERRED".to_string(),
    ]
    .concat();
    sqlx::raw_sql(&statements)
        .execute(conn)
        .await
        .context("preparing the server tables")?;
    Ok(())
}

async fn move_home_rows(
    conn: &mut PgConnection,
    columns: &[(String, String)],
    previous: i64,
    home: i64,
) -> anyhow::Result<()> {
    for (table, column) in columns {
        sqlx::raw_sql(&format!(
            "UPDATE {table} SET {column} = '{home}' WHERE {column}::text = '{previous}'"
        ))
        .execute(&mut *conn)
        .await
        .with_context(|| format!("moving {table}.{column}"))?;
    }
    Ok(())
}

async fn restore_checks(
    conn: &mut PgConnection,
    columns: &[(String, String)],
    keys: &[(String, String)],
) -> anyhow::Result<()> {
    let statements = [
        "SET CONSTRAINTS ALL IMMEDIATE; ".to_string(),
        for_each(
            keys,
            "ALTER TABLE {table} ALTER CONSTRAINT {name} NOT DEFERRABLE; ",
        ),
        for_each(columns, "ALTER TABLE {table} ENABLE TRIGGER USER; "),
    ]
    .concat();
    sqlx::raw_sql(&statements)
        .execute(conn)
        .await
        .context("restoring the server tables")?;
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

    async fn trigger_states(conn: &mut PgConnection) -> Vec<(String, String)> {
        sqlx::query_as(
            "SELECT tgrelid::regclass::text || '.' || tgname, tgenabled::text \
             FROM pg_trigger ORDER BY 1",
        )
        .fetch_all(conn)
        .await
        .expect("trigger states")
    }

    #[tokio::test]
    async fn the_owner_needs_no_superuser_and_every_trigger_is_on_again() {
        let db = test_pool().await.expect("test database");
        let mut tx = db.begin().await.expect("transaction");
        let before = trigger_states(&mut tx).await;
        sqlx::raw_sql(
            "CREATE ROLE test_home_owner; \
             DO $$ DECLARE item record; BEGIN \
               FOR item IN SELECT nspname FROM pg_namespace \
                 WHERE nspname !~ '^pg_' AND nspname <> 'information_schema' LOOP \
                 EXECUTE format('ALTER SCHEMA %I OWNER TO test_home_owner', item.nspname); \
               END LOOP; \
               FOR item IN SELECT schemaname, tablename FROM pg_tables \
                 WHERE schemaname !~ '^pg_' AND schemaname <> 'information_schema' LOOP \
                 EXECUTE format('ALTER TABLE %I.%I OWNER TO test_home_owner', \
                                item.schemaname, item.tablename); \
               END LOOP; \
             END $$; \
             ALTER FUNCTION core.home_guild_id() OWNER TO test_home_owner; \
             SET LOCAL ROLE test_home_owner",
        )
        .execute(&mut *tx)
        .await
        .expect("owner role");
        let superuser: bool =
            sqlx::query_scalar("SELECT rolsuper FROM pg_roles WHERE rolname = current_user")
                .fetch_one(&mut *tx)
                .await
                .expect("role");
        assert!(!superuser);
        move_home(&mut tx, 4242).await.expect("test home");
        let history: Vec<i64> =
            sqlx::query_scalar("SELECT DISTINCT guild_id FROM scrim.runtime_control_history")
                .fetch_all(&mut *tx)
                .await
                .expect("history");
        assert_eq!(history, [4242]);
        assert_eq!(trigger_states(&mut tx).await, before);
    }

    #[tokio::test]
    async fn takes_a_filled_clip_studio_along() {
        let db = test_pool().await.expect("test database");
        sqlx::raw_sql(
            "INSERT INTO clip_studio.license_versions (version, text, checkbox, text_hash) \
             VALUES ('x', 't', 'c', decode(repeat('00', 32), 'hex')); \
             INSERT INTO clip_studio.settings (guild_id, license_version) \
             VALUES (core.home_guild_id(), 'x'); \
             INSERT INTO clip_studio.consents (subject_kind, subject_id, mode, license_version) \
             VALUES ('discord', '9', 'manual', 'x'); \
             INSERT INTO clip_studio.clips (guild_id, source_kind, credit_name, consent_id, state) \
             SELECT core.home_guild_id(), 'file', 'x', id, 'ready' FROM clip_studio.consents; \
             INSERT INTO clip_studio.projects (guild_id, title) \
             VALUES (core.home_guild_id(), 'x'); \
             INSERT INTO clip_studio.project_items (project_id, clip_id, position) \
             SELECT p.id, c.id, 1 FROM clip_studio.projects p, clip_studio.clips c; \
             INSERT INTO clip_studio.publications (project_id, content_hash) \
             SELECT id, decode(repeat('00', 32), 'hex') FROM clip_studio.projects",
        )
        .execute(&*db)
        .await
        .expect("filled clip studio");
        let constraints = "SELECT conrelid::regclass::text || '.' || conname, \
                                  pg_get_constraintdef(oid) \
                           FROM pg_constraint ORDER BY 1, 2";
        let before: Vec<(String, String)> = sqlx::query_as(constraints)
            .fetch_all(&*db)
            .await
            .expect("constraints before");
        run(&db, 4242).await.expect("test home");
        assert_eq!(rows_on_another_server(&db).await, []);
        let after: Vec<(String, String)> = sqlx::query_as(constraints)
            .fetch_all(&*db)
            .await
            .expect("constraints after");
        assert_eq!(after, before);
        let error = sqlx::query("UPDATE clip_studio.clips SET guild_id = 5")
            .execute(&*db)
            .await
            .expect_err("the keys must check at once again");
        assert_eq!(
            error
                .as_database_error()
                .and_then(|db| db.code())
                .as_deref(),
            Some("23503")
        );
    }

    #[tokio::test]
    async fn takes_the_features_of_the_home_server_along() {
        let db = test_pool().await.expect("test database");
        sqlx::query(
            "INSERT INTO guild_config.feature (guild_id, feature, enabled) \
             VALUES (core.home_guild_id(), 'coaching', true)",
        )
        .execute(&*db)
        .await
        .expect("feature");
        for next in [4242, 4343] {
            run(&db, next).await.expect("test home");
            let features: Vec<(i64, String, bool)> =
                sqlx::query_as("SELECT guild_id, feature, enabled FROM guild_config.feature")
                    .fetch_all(&*db)
                    .await
                    .expect("features");
            assert_eq!(features, [(next, "coaching".to_string(), true)]);
        }
        let error = sqlx::query("UPDATE guild_config.feature SET guild_id = 5")
            .execute(&*db)
            .await
            .expect_err("a feature must need an installed server again");
        assert_eq!(
            error
                .as_database_error()
                .and_then(|db| db.code())
                .as_deref(),
            Some("23503")
        );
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
