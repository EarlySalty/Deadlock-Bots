use sqlx::PgConnection;

use super::sql::{count, execute};
use super::tables::Target;

pub struct Origin {
    runs: Vec<i64>,
}

impl Origin {
    pub async fn load(conn: &mut PgConnection, copies: bool) -> Result<Self, sqlx::Error> {
        let mut runs: Vec<i64> = sqlx::query_scalar(
            "SELECT run.id::bigint % 4294967296
               FROM bot.kv_store s, jsonb_array_elements_text(s.v::jsonb) AS run(id)
              WHERE s.ns = 'guild_backfill' AND s.k = 'runs'
                AND pg_snapshot_xmax(pg_current_snapshot())::text::bigint - run.id::bigint
                    BETWEEN 0 AND 4294967295",
        )
        .fetch_all(&mut *conn)
        .await?;
        if copies {
            let current = "SELECT pg_current_xact_id()::text::bigint % 4294967296";
            runs.push(count(conn, current).await?);
        }
        Ok(Self { runs })
    }

    pub fn wrote_row(&self, alias: &str) -> String {
        let runs = self
            .runs
            .iter()
            .map(i64::to_string)
            .collect::<Vec<_>>()
            .join(",");
        format!("{alias}.xmin::text::bigint = ANY ('{{{runs}}}'::bigint[])")
    }

    pub fn wrote_value(&self, target: &Target) -> String {
        if target.row_is_unique {
            noted_value(target)
        } else {
            format!("({} AND {})", noted_value(target), self.wrote_row("c"))
        }
    }
}

pub fn noted_value(target: &Target) -> String {
    format!(
        "(c.{}::text, c.{}::text) IN (SELECT e.key, e.value \
           FROM bot.kv_store s, jsonb_each_text(s.v::jsonb) e \
          WHERE s.ns = 'guild_backfill' AND s.k = '{}')",
        target.row, target.column, target.table
    )
}

pub fn noting(target: &Target, update: &str) -> String {
    format!(
        "WITH written AS ({update} RETURNING c.{}::text AS row_key, c.{}::text AS value), \
         noted AS (INSERT INTO bot.kv_store AS s (ns, k, v) \
           SELECT 'guild_backfill', '{}', jsonb_object_agg(row_key, value)::text \
             FROM written HAVING count(*) > 0 \
           ON CONFLICT (ns, k) DO UPDATE SET v = (s.v::jsonb || EXCLUDED.v::jsonb)::text) \
         SELECT count(*) FROM written",
        target.row, target.column, target.table
    )
}

pub async fn note_run(conn: &mut PgConnection) -> Result<(), sqlx::Error> {
    execute(
        conn,
        "INSERT INTO bot.kv_store AS s (ns, k, v)
         VALUES ('guild_backfill', 'runs', jsonb_build_array(pg_current_xact_id()::text)::text)
         ON CONFLICT (ns, k) DO UPDATE SET v = (s.v::jsonb || EXCLUDED.v::jsonb)::text",
    )
    .await?;
    Ok(())
}

pub async fn forget(conn: &mut PgConnection) -> Result<(), sqlx::Error> {
    execute(conn, "DELETE FROM bot.kv_store WHERE ns = 'guild_backfill'").await?;
    Ok(())
}
