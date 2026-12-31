use sqlx::PgConnection;

use super::origin::{holds_noted_value, noting, Origin};
use super::tables::{Fill, Pair, Parent, SourceGuild, Target};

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

fn exact(columns: impl Iterator<Item = &'static str>, alias: &str) -> String {
    columns
        .map(|column| format!("{alias}{column}::text COLLATE \"C\""))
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

fn same_values(pair: &Pair) -> String {
    format!(
        "ROW({}) IS NOT DISTINCT FROM ROW({})",
        exact(pair.values.iter().copied(), "n."),
        exact(pair.values.iter().copied(), "o.")
    )
}

fn has_source(pair: &Pair, home: i64) -> String {
    format!(
        "EXISTS (SELECT 1 FROM {} o WHERE {})",
        pair.old,
        same_key(pair, home)
    )
}

fn managed(home: i64, origin: &Origin) -> String {
    format!("(n.guild_id = {home} OR {})", origin.wrote_row("n"))
}

pub fn delete_without_source(pair: &Pair, home: i64, origin: &Origin) -> String {
    format!(
        "DELETE FROM {} n WHERE {} AND NOT {}",
        pair.new,
        managed(home, origin),
        has_source(pair, home)
    )
}

pub fn count_without_source(pair: &Pair, home: i64, origin: &Origin) -> String {
    format!(
        "SELECT count(*) FROM {} n WHERE {} AND NOT {}",
        pair.new,
        managed(home, origin),
        has_source(pair, home)
    )
}

pub fn foreign_without_source(pair: &Pair, home: i64, origin: &Origin) -> String {
    format!(
        "SELECT count(*) FROM {} n WHERE NOT {} AND NOT {}",
        pair.new,
        managed(home, origin),
        has_source(pair, home)
    )
}

pub fn upsert(pair: &Pair, home: i64, origin: &Origin) -> String {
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
           WHERE {managed} AND ROW({current}) IS DISTINCT FROM ROW({incoming}) \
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
        managed = managed(home, origin),
        current = exact(pair.values.iter().copied(), "n."),
        incoming = exact(pair.values.iter().copied(), "EXCLUDED."),
    )
}

fn old_rows(pair: &Pair, home: i64) -> String {
    format!(
        "SELECT {}, {} FROM {} o",
        source_guild(pair, home),
        exact(pair.copied(), "o."),
        pair.old
    )
}

fn new_rows(pair: &Pair) -> String {
    format!(
        "SELECT n.guild_id, {} FROM {} n",
        exact(pair.copied(), "n."),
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

pub fn extra_in_new(pair: &Pair, home: i64, origin: &Origin) -> String {
    format!(
        "SELECT count(*) FROM ({} WHERE {} EXCEPT ALL {}) d",
        new_rows(pair),
        managed(home, origin),
        old_rows(pair, home)
    )
}

pub fn home_rows_of_others(pair: &Pair, home: i64, origin: &Origin) -> String {
    format!(
        "SELECT count(*) FROM {} n WHERE n.guild_id = {home} AND NOT {}",
        pair.new,
        origin.wrote_row("n")
    )
}

pub fn differing_home_rows_of_others(pair: &Pair, home: i64, origin: &Origin) -> String {
    format!(
        "{} AND NOT EXISTS (SELECT 1 FROM {} o WHERE {} AND {})",
        home_rows_of_others(pair, home, origin),
        pair.old,
        same_key(pair, home),
        same_values(pair)
    )
}

pub fn unknown_foreign_rows(pair: &Pair, home: i64, origin: &Origin) -> String {
    format!(
        "SELECT count(*) FROM {} n WHERE {}",
        pair.new,
        origin.unknown_foreign_row(pair, home)
    )
}

pub fn unknown_foreign_without_source(pair: &Pair, home: i64, origin: &Origin) -> String {
    format!(
        "{} AND NOT {}",
        unknown_foreign_rows(pair, home, origin),
        has_source(pair, home)
    )
}

pub fn undo_copies(pair: &Pair, origin: &Origin) -> String {
    format!("DELETE FROM {} n WHERE {}", pair.new, origin.wrote_row("n"))
}

pub fn rows_left_by_undo(pair: &Pair, home: i64, origin: &Origin) -> String {
    format!(
        "SELECT count(*) FROM {} n WHERE n.guild_id = {home} OR {} OR {}",
        pair.new,
        origin.wrote_row("n"),
        origin.unknown_foreign_row(pair, home)
    )
}

pub fn rows_of_hidden_persons(pair: &Pair) -> String {
    format!(
        "SELECT count(*) FROM {} o WHERE EXISTS (SELECT 1 FROM core.user_privacy WHERE {} AND user_id IN ({}))",
        pair.old,
        dl_central_db::PRIVACY_HIDDEN_PREDICATE,
        pair.persons
    )
}

fn parent_join(parent: &Parent) -> String {
    format!(
        "p.{} = c.{} AND p.guild_id > 0",
        parent.parent_column, parent.child_column
    )
}

fn to_fill(fill: &Fill, parent: &Parent, origin: &Origin) -> String {
    format!(
        "{} AND (c.guild_id IS NULL OR (c.guild_id <> p.guild_id AND {}))",
        parent_join(parent),
        origin.wrote_value(&fill.target)
    )
}

pub fn fill_from_parent(fill: &Fill, parent: &Parent, origin: &Origin) -> String {
    noting(
        &fill.target,
        &format!(
            "UPDATE {} c SET guild_id = p.guild_id FROM {} p WHERE {}",
            fill.target.table,
            parent.table,
            to_fill(fill, parent, origin)
        ),
    )
}

pub fn differs_from_parent(fill: &Fill, parent: &Parent, origin: &Origin) -> String {
    format!(
        "SELECT count(*) FROM {} c, {} p WHERE {}",
        fill.target.table,
        parent.table,
        to_fill(fill, parent, origin)
    )
}

pub fn set_by_others(fill: &Fill, origin: &Origin) -> String {
    let same_as_parent = fill.parent.as_ref().map_or("false".into(), |parent| {
        format!(
            "EXISTS (SELECT 1 FROM {} p WHERE {} AND p.guild_id = c.guild_id)",
            parent.table,
            parent_join(parent)
        )
    });
    format!(
        "SELECT count(*) FROM {} c WHERE c.guild_id IS NOT NULL AND NOT {} AND NOT {same_as_parent}",
        fill.target.table,
        origin.wrote_value(&fill.target)
    )
}

pub fn undo_values(target: &Target, origin: &Origin) -> String {
    format!(
        "UPDATE {} c SET {} = NULL WHERE {}",
        target.table,
        target.column,
        origin.wrote_value(target)
    )
}

pub fn noted_values(target: &Target) -> String {
    format!(
        "SELECT count(*) FROM {} c WHERE {}",
        target.table,
        holds_noted_value(target)
    )
}

pub fn unproven_values(target: &Target, origin: &Origin) -> String {
    format!(
        "{} AND NOT {}",
        noted_values(target),
        origin.wrote_value(target)
    )
}

pub fn rows_with_guild(table: &str, set: bool) -> String {
    let state = if set { "IS NOT NULL" } else { "IS NULL" };
    format!("SELECT count(*) FROM {table} WHERE guild_id {state}")
}
