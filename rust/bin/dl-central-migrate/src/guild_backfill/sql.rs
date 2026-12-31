use sqlx::PgConnection;

use super::tables::{Fill, Pair, Parent, SourceGuild};

pub async fn count(conn: &mut PgConnection, sql: &str) -> Result<i64, sqlx::Error> {
    sqlx::query_scalar(sql).fetch_one(conn).await
}

pub async fn execute(conn: &mut PgConnection, sql: &str) -> Result<i64, sqlx::Error> {
    let done = sqlx::query(sql).execute(conn).await?;
    Ok(i64::try_from(done.rows_affected()).unwrap_or(i64::MAX))
}

fn list(columns: impl Iterator<Item = &'static str>, alias: &str) -> String {
    columns
        .map(|column| format!("{alias}{column}"))
        .collect::<Vec<_>>()
        .join(", ")
}

fn source_guild(pair: &Pair, home: i64) -> String {
    match pair.guild {
        SourceGuild::Home => format!("{home}::bigint"),
        SourceGuild::Own => "o.guild_id".into(),
    }
}

fn same_key(pair: &Pair, home: i64) -> String {
    let mut parts = vec![format!("n.guild_id = {}", source_guild(pair, home))];
    parts.extend(pair.keys.iter().map(|key| format!("n.{key} = o.{key}")));
    parts.join(" AND ")
}

pub fn delete_without_source(pair: &Pair, home: i64) -> String {
    format!(
        "DELETE FROM {} n WHERE n.guild_id = {home} AND NOT EXISTS (SELECT 1 FROM {} o WHERE {})",
        pair.new,
        pair.old,
        same_key(pair, home)
    )
}

pub fn upsert(pair: &Pair, home: i64) -> String {
    let conflict = std::iter::once("guild_id")
        .chain(pair.keys.iter().copied())
        .collect::<Vec<_>>()
        .join(", ");
    let assignments = pair
        .values
        .iter()
        .map(|column| format!("{column} = EXCLUDED.{column}"))
        .collect::<Vec<_>>()
        .join(", ");
    format!(
        "WITH written AS (\
           INSERT INTO {new} AS n (guild_id, {columns}) \
           SELECT {guild}, {source} FROM {old} o ORDER BY {conflict_order} \
           ON CONFLICT ({conflict}) DO UPDATE SET {assignments} \
           WHERE ROW({current}) IS DISTINCT FROM ROW({incoming}) \
           RETURNING (n.xmax = 0) AS inserted) \
         SELECT count(*) FILTER (WHERE inserted), count(*) FILTER (WHERE NOT inserted) FROM written",
        new = pair.new,
        old = pair.old,
        columns = list(pair.copied(), ""),
        source = list(pair.copied(), "o."),
        guild = source_guild(pair, home),
        conflict_order = (1..=pair.keys.len() + 1)
            .map(|position| position.to_string())
            .collect::<Vec<_>>()
            .join(", "),
        current = list(pair.values.iter().copied(), "n."),
        incoming = list(pair.values.iter().copied(), "EXCLUDED."),
    )
}

fn old_rows(pair: &Pair, home: i64) -> String {
    format!(
        "SELECT {}, {} FROM {} o",
        source_guild(pair, home),
        list(pair.copied(), "o."),
        pair.old
    )
}

fn new_rows(pair: &Pair) -> String {
    format!(
        "SELECT n.guild_id, {} FROM {} n",
        list(pair.copied(), "n."),
        pair.new
    )
}

pub fn missing_in_new(pair: &Pair, home: i64) -> String {
    format!(
        "SELECT count(*) FROM ({} EXCEPT ALL {}) d",
        old_rows(pair, home),
        new_rows(pair)
    )
}

pub fn extra_in_new(pair: &Pair, home: i64) -> String {
    format!(
        "SELECT count(*) FROM ({} WHERE n.guild_id = {home} EXCEPT ALL {}) d",
        new_rows(pair),
        old_rows(pair, home)
    )
}

pub fn home_without_source(pair: &Pair, home: i64) -> String {
    format!(
        "SELECT count(*) FROM {} n WHERE n.guild_id = {home} AND NOT EXISTS (SELECT 1 FROM {} o WHERE {})",
        pair.new,
        pair.old,
        same_key(pair, home)
    )
}

pub fn foreign_without_source(pair: &Pair, home: i64) -> String {
    format!(
        "SELECT count(*) FROM {} n WHERE n.guild_id <> {home} AND NOT EXISTS (SELECT 1 FROM {} o WHERE {})",
        pair.new,
        pair.old,
        same_key(pair, home)
    )
}

pub fn undo_home(pair: &Pair, home: i64) -> String {
    format!("DELETE FROM {} n WHERE n.guild_id = {home}", pair.new)
}

pub fn undo_foreign_copies(pair: &Pair, home: i64) -> Option<String> {
    (pair.guild == SourceGuild::Own).then(|| {
        format!(
            "DELETE FROM {} n USING {} o WHERE n.guild_id <> {home} AND {} AND ROW({}) IS NOT DISTINCT FROM ROW({})",
            pair.new,
            pair.old,
            same_key(pair, home),
            list(pair.values.iter().copied(), "n."),
            list(pair.values.iter().copied(), "o."),
        )
    })
}

fn parent_join(parent: &Parent) -> String {
    format!(
        "p.{} = c.{} AND p.guild_id > 0",
        parent.parent_column, parent.child_column
    )
}

pub fn fill_from_parent(fill: &Fill, parent: &Parent) -> String {
    format!(
        "UPDATE {} c SET guild_id = p.guild_id FROM {} p WHERE {} AND c.guild_id IS NULL",
        fill.table,
        parent.table,
        parent_join(parent)
    )
}

pub fn differs_from_parent(fill: &Fill, parent: &Parent) -> String {
    format!(
        "SELECT count(*) FROM {} c JOIN {} p ON {} WHERE c.guild_id IS DISTINCT FROM p.guild_id",
        fill.table,
        parent.table,
        parent_join(parent)
    )
}

pub fn undo_fill(fill: &Fill, parent: &Parent) -> String {
    format!(
        "UPDATE {} c SET guild_id = NULL FROM {} p WHERE {} AND c.guild_id = p.guild_id",
        fill.table,
        parent.table,
        parent_join(parent)
    )
}

pub fn rows_with_guild(table: &str, set: bool) -> String {
    let state = if set { "IS NOT NULL" } else { "IS NULL" };
    format!("SELECT count(*) FROM {table} WHERE guild_id {state}")
}
