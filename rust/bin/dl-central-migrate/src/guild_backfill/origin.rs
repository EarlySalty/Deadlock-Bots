use std::collections::BTreeMap;

use sqlx::PgConnection;

use super::sql::execute;
use super::tables::{Pair, Proof, SourceGuild, Target, PAIRS};

type Marks = BTreeMap<String, Vec<i64>>;

pub struct Origin {
    cluster: String,
    recorded: bool,
    runs: Vec<i64>,
    others: Marks,
    known_others: Marks,
}

impl Origin {
    pub async fn load(
        conn: &mut PgConnection,
        copies: bool,
        accept_others: bool,
    ) -> Result<Self, sqlx::Error> {
        let (cluster, recorded): (String, bool) = sqlx::query_as(
            "SELECT system_identifier::text,
                    EXISTS (SELECT 1 FROM bot.kv_store WHERE ns = 'guild_backfill')
               FROM pg_control_system()",
        )
        .fetch_one(&mut *conn)
        .await?;
        let mut runs: Vec<i64> = sqlx::query_scalar(
            "SELECT run.id::bigint % 4294967296
               FROM bot.kv_store s, jsonb_array_elements_text(s.v::jsonb) AS run(id)
              WHERE s.ns = 'guild_backfill' AND s.k = 'runs:' || $1
                AND pg_snapshot_xmax(pg_current_snapshot())::text::bigint - run.id::bigint
                    BETWEEN 0 AND 4294967295",
        )
        .bind(&cluster)
        .fetch_all(&mut *conn)
        .await?;
        if copies {
            let current = "SELECT pg_current_xact_id()::text::bigint % 4294967296";
            runs.push(sqlx::query_scalar(current).fetch_one(&mut *conn).await?);
        }
        let known_others = known_others(conn, &cluster).await?;
        let mut origin = Self {
            cluster,
            recorded,
            runs,
            others: known_others.clone(),
            known_others,
        };
        if accept_others || !recorded {
            origin.others = origin.present_others(conn).await?;
        }
        Ok(origin)
    }

    async fn present_others(&self, conn: &mut PgConnection) -> Result<Marks, sqlx::Error> {
        let mut others = Marks::new();
        for pair in PAIRS.iter().filter(|pair| pair.guild == SourceGuild::Own) {
            let marks: Vec<i64> = sqlx::query_scalar(&format!(
                "SELECT DISTINCT n.xmin::text::bigint FROM {} n \
                  WHERE n.guild_id <> core.home_guild_id() AND NOT {} ORDER BY 1",
                pair.new,
                self.wrote_row("n")
            ))
            .fetch_all(&mut *conn)
            .await?;
            if !marks.is_empty() {
                others.insert(pair.new.into(), marks);
            }
        }
        Ok(others)
    }

    pub fn wrote_row(&self, alias: &str) -> String {
        marked(alias, &self.runs)
    }

    pub fn unknown_foreign_row(&self, pair: &Pair, home: i64) -> String {
        if pair.guild == SourceGuild::Home {
            return "false".into();
        }
        let others = self.others.get(pair.new).map_or(&[][..], Vec::as_slice);
        format!(
            "(n.guild_id <> {home} AND NOT {} AND NOT {})",
            self.wrote_row("n"),
            marked("n", others)
        )
    }

    pub fn wrote_value(&self, target: &Target) -> String {
        match target.proof {
            Proof::Row(_) => holds_noted_value(target),
            Proof::Run => format!(
                "({} AND {})",
                holds_noted_value(target),
                self.wrote_row("c")
            ),
            Proof::OpenCase => {
                format!("({} AND c.review_post IS NULL)", holds_noted_value(target))
            }
        }
    }

    pub async fn note(&self, conn: &mut PgConnection, changed: bool) -> Result<(), sqlx::Error> {
        if changed {
            sqlx::query(
                "INSERT INTO bot.kv_store AS s (ns, k, v)
                 VALUES ('guild_backfill', 'runs:' || $1,
                         jsonb_build_array(pg_current_xact_id()::text)::text)
                 ON CONFLICT (ns, k) DO UPDATE SET v = (s.v::jsonb || EXCLUDED.v::jsonb)::text",
            )
            .bind(&self.cluster)
            .execute(&mut *conn)
            .await?;
        }
        if (changed || self.recorded) && self.others != self.known_others {
            sqlx::query(
                "INSERT INTO bot.kv_store (ns, k, v)
                 SELECT 'guild_backfill', 'others:' || $1,
                        coalesce(jsonb_object_agg(o.name, o.marks), '{}')::text
                   FROM (SELECT m.name, jsonb_agg(m.mark ORDER BY m.mark) AS marks
                           FROM unnest($2::text[], $3::bigint[]) AS m(name, mark)
                          GROUP BY m.name) o
                 ON CONFLICT (ns, k) DO UPDATE SET v = EXCLUDED.v",
            )
            .bind(&self.cluster)
            .bind(self.flat_others().map(|(name, _)| name).collect::<Vec<_>>())
            .bind(self.flat_others().map(|(_, mark)| mark).collect::<Vec<_>>())
            .execute(&mut *conn)
            .await?;
        }
        Ok(())
    }

    fn flat_others(&self) -> impl Iterator<Item = (&str, i64)> {
        self.others
            .iter()
            .flat_map(|(name, marks)| marks.iter().map(move |mark| (name.as_str(), *mark)))
    }
}

async fn known_others(conn: &mut PgConnection, cluster: &str) -> Result<Marks, sqlx::Error> {
    let rows: Vec<(String, i64)> = sqlx::query_as(
        "SELECT t.name, mark.id::bigint
           FROM bot.kv_store s, jsonb_each(s.v::jsonb) AS t(name, marks),
                jsonb_array_elements_text(t.marks) AS mark(id)
          WHERE s.ns = 'guild_backfill' AND s.k = 'others:' || $1
          ORDER BY 1, 2",
    )
    .bind(cluster)
    .fetch_all(conn)
    .await?;
    let mut others = Marks::new();
    for (name, mark) in rows {
        others.entry(name).or_default().push(mark);
    }
    Ok(others)
}

fn marked(alias: &str, transactions: &[i64]) -> String {
    let list = transactions
        .iter()
        .map(i64::to_string)
        .collect::<Vec<_>>()
        .join(",");
    format!("{alias}.xmin::text::bigint = ANY ('{{{list}}}'::bigint[])")
}

pub fn holds_noted_value(target: &Target) -> String {
    let noted = format!(
        "FROM bot.kv_store s, jsonb_each_text(s.v::jsonb) e \
          WHERE s.ns = 'guild_backfill' AND s.k = '{}'",
        target.table
    );
    let column = target.column;
    match target.proof {
        Proof::Row(row) => {
            format!("(c.{row}::text, c.{column}::text) IN (SELECT e.key, e.value {noted})")
        }
        Proof::Run => format!("c.{column}::text IN (SELECT e.key {noted})"),
        Proof::OpenCase => format!(
            "(c.guild_id = core.home_guild_id() AND EXISTS (SELECT 1 {noted} \
               AND e.key = c.{column}::text AND c.created_at <= e.value::timestamptz))"
        ),
    }
}

pub fn noting(target: &Target, update: &str) -> String {
    let column = target.column;
    let (key, value) = match target.proof {
        Proof::Row(row) => (format!("c.{row}"), format!("to_jsonb(c.{column}::text)")),
        Proof::Run => (format!("c.{column}"), "to_jsonb(true)".into()),
        Proof::OpenCase => (
            format!("c.{column}"),
            "to_jsonb(clock_timestamp())".to_string(),
        ),
    };
    format!(
        "WITH written AS ({update} RETURNING {key}::text AS key, {value} AS value), \
         noted AS (INSERT INTO bot.kv_store AS s (ns, k, v) \
           SELECT 'guild_backfill', '{}', jsonb_object_agg(key, value ORDER BY value)::text \
             FROM written HAVING count(*) > 0 \
           ON CONFLICT (ns, k) DO UPDATE SET v = (s.v::jsonb || EXCLUDED.v::jsonb)::text) \
         SELECT count(*) FROM written",
        target.table
    )
}

pub async fn forget(conn: &mut PgConnection) -> Result<(), sqlx::Error> {
    execute(conn, "DELETE FROM bot.kv_store WHERE ns = 'guild_backfill'").await?;
    Ok(())
}
