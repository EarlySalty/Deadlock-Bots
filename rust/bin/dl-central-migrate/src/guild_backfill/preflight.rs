use std::collections::BTreeMap;

use sqlx::PgConnection;

use super::origin::Origin;
use super::sql::{self, count};
use super::tables::{Pair, Proof, SourceGuild, CASES, FILLS, PAIRS};

#[derive(Debug, PartialEq, Eq)]
struct Column {
    data_type: String,
    required: bool,
}

type Columns = BTreeMap<String, Column>;

async fn columns(conn: &mut PgConnection, table: &str) -> Result<Columns, sqlx::Error> {
    let rows: Vec<(String, String, bool)> = sqlx::query_as(
        "SELECT attname::text, format_type(atttypid, atttypmod), attnotnull
           FROM pg_attribute
          WHERE attrelid = to_regclass($1) AND attnum > 0 AND NOT attisdropped",
    )
    .bind(table)
    .fetch_all(conn)
    .await?;
    Ok(rows
        .into_iter()
        .map(|(name, data_type, required)| {
            (
                name,
                Column {
                    data_type,
                    required,
                },
            )
        })
        .collect())
}

fn list_difference(table: &str, actual: &Columns, declared: &[&str]) -> Vec<String> {
    let unknown = actual
        .keys()
        .filter(|name| !declared.contains(&name.as_str()))
        .map(|name| format!("{table}.{name}: Spalte ist nicht zugeordnet"));
    let missing = declared
        .iter()
        .filter(|name| !actual.contains_key(**name))
        .map(|name| format!("{table}.{name}: Spalte fehlt"));
    unknown.chain(missing).collect()
}

fn column_blockers(pair: &Pair, old: &Columns, new: &Columns) -> Vec<String> {
    let mut declared_old: Vec<&str> = pair
        .copied()
        .chain(pair.not_copied.iter().copied())
        .collect();
    if pair.guild == SourceGuild::Own {
        declared_old.push("guild_id");
    }
    let declared_new: Vec<&str> = std::iter::once("guild_id").chain(pair.copied()).collect();
    let mut blockers = list_difference(pair.old, old, &declared_old);
    blockers.extend(list_difference(pair.new, new, &declared_new));
    for name in pair.copied() {
        if let (Some(source), Some(target)) = (old.get(name), new.get(name)) {
            if source.data_type != target.data_type {
                blockers.push(format!(
                    "{}.{name}: Typ {} passt nicht zu {}",
                    pair.new, target.data_type, source.data_type
                ));
            }
        }
    }
    blockers
}

async fn null_blockers(
    conn: &mut PgConnection,
    pair: &Pair,
    old: &Columns,
    new: &Columns,
) -> Result<Vec<String>, sqlx::Error> {
    let mut blockers = Vec::new();
    for name in pair.copied() {
        let nullable = old.get(name).is_some_and(|column| !column.required);
        let required = new.get(name).is_some_and(|column| column.required);
        if !(nullable && required) {
            continue;
        }
        let rows = count(
            conn,
            &format!("SELECT count(*) FROM {} WHERE {name} IS NULL", pair.old),
        )
        .await?;
        if rows > 0 {
            blockers.push(format!(
                "{}.{name}: {rows} Zeilen ohne Wert, {}.{name} verlangt einen Wert",
                pair.old, pair.new
            ));
        }
    }
    Ok(blockers)
}

async fn row_blockers(conn: &mut PgConnection, pair: &Pair) -> Result<Vec<String>, sqlx::Error> {
    let mut blockers = Vec::new();
    if pair.guild == SourceGuild::Own {
        let rows = count(
            conn,
            &format!(
                "SELECT count(*) FROM {} WHERE guild_id IS NULL OR guild_id <= 0",
                pair.old
            ),
        )
        .await?;
        if rows > 0 {
            blockers.push(format!("{}.guild_id: {rows} Zeilen ohne Server", pair.old));
        }
    }
    if pair.keys.is_empty() {
        let rows = count(conn, &format!("SELECT count(*) FROM {}", pair.old)).await?;
        if rows > 1 {
            blockers.push(format!("{}: {rows} Zeilen statt höchstens einer", pair.old));
        }
    }
    if pair.gate.is_some() {
        let rows = count(conn, &sql::rows_of_hidden_persons(pair)).await?;
        if rows > 0 {
            blockers.push(format!(
                "{}: {rows} Zeilen von Personen mit Datenschutzsperre",
                pair.old
            ));
        }
    }
    Ok(blockers)
}

async fn trigger_blockers(conn: &mut PgConnection) -> Result<Vec<String>, sqlx::Error> {
    let targets: Vec<&str> = PAIRS.iter().map(|pair| pair.new).collect();
    let filled: Vec<&str> = FILLS
        .iter()
        .map(|fill| fill.target.table)
        .chain(std::iter::once(CASES.table))
        .collect();
    let rows: Vec<(String, String)> = sqlx::query_as(
        "SELECT n.nspname || '.' || c.relname, t.tgname::text
           FROM pg_trigger t
           JOIN pg_class c ON c.oid = t.tgrelid
           JOIN pg_namespace n ON n.oid = c.relnamespace
          WHERE n.nspname || '.' || c.relname = ANY($1)
             OR (n.nspname || '.' || c.relname = ANY($2) AND NOT t.tgisinternal)
          ORDER BY 1, 2",
    )
    .bind(&targets)
    .bind(&filled)
    .fetch_all(conn)
    .await?;
    Ok(rows
        .into_iter()
        .filter(|(table, trigger)| {
            !PAIRS
                .iter()
                .any(|pair| pair.new == table && pair.gate == Some(trigger.as_str()))
        })
        .map(|(table, trigger)| format!("{table}: unbekannter Trigger {trigger}"))
        .collect())
}

pub async fn blockers(conn: &mut PgConnection) -> Result<Vec<String>, sqlx::Error> {
    let mut found = trigger_blockers(conn).await?;
    for pair in &PAIRS {
        let old = columns(conn, pair.old).await?;
        let new = columns(conn, pair.new).await?;
        let schema = column_blockers(pair, &old, &new);
        if schema.is_empty() {
            found.extend(null_blockers(conn, pair, &old, &new).await?);
            found.extend(row_blockers(conn, pair).await?);
        }
        found.extend(schema);
    }
    Ok(found)
}

pub async fn case_blockers(
    conn: &mut PgConnection,
    home: i64,
    review_channel: i64,
    origin: &Origin,
) -> Result<Vec<String>, sqlx::Error> {
    let table = CASES.table;
    let open = format!(
        "SELECT count(*) FROM {table} c WHERE c.guild_id = {home} AND c.review_post IS NULL"
    );
    let undated = count(
        conn,
        &format!(
            "{open} AND c.review_channel_id IS NULL \
               AND (c.created_at IS NULL OR c.created_at > clock_timestamp())"
        ),
    )
    .await?;
    let same_channel = count(
        conn,
        &format!(
            "{open} AND c.review_channel_id = {review_channel} AND NOT {}",
            origin.wrote_value(&CASES)
        ),
    )
    .await?;
    Ok([
        (undated, "offene Fälle ohne brauchbaren Zeitpunkt"),
        (
            same_channel,
            "offene Fälle tragen den Kanal schon von einem anderen Programm",
        ),
    ]
    .into_iter()
    .filter(|(rows, _)| *rows > 0)
    .map(|(rows, text)| format!("{table}: {rows} {text}"))
    .collect())
}

async fn pair_blockers(
    conn: &mut PgConnection,
    query: impl Fn(&Pair) -> String,
    text: &str,
) -> Result<Vec<String>, sqlx::Error> {
    let mut found = Vec::new();
    for pair in &PAIRS {
        let rows = count(conn, &query(pair)).await?;
        if rows > 0 {
            found.push(format!("{}: {rows} {text}", pair.new));
        }
    }
    Ok(found)
}

pub async fn replaced_writers(
    conn: &mut PgConnection,
    home: i64,
    origin: &Origin,
) -> Result<Vec<String>, sqlx::Error> {
    let mut found = pair_blockers(
        conn,
        |pair| sql::differing_home_rows_of_others(pair, home, origin),
        "abweichende Heimatzeilen von anderen Programmen, ersetzen nur mit --replace-home",
    )
    .await?;
    let unknown = pair_blockers(
        conn,
        |pair| sql::unknown_foreign_without_source(pair, home, origin),
        "Zeilen anderer Server ohne alte Zeile und mit unbekannter Herkunft, stehen lassen nur mit --replace-home",
    )
    .await?;
    found.extend(unknown);
    Ok(found)
}

pub async fn undo_blockers(
    conn: &mut PgConnection,
    home: i64,
    origin: &Origin,
) -> Result<Vec<String>, sqlx::Error> {
    let mut found = pair_blockers(
        conn,
        |pair| sql::home_rows_of_others(pair, home, origin),
        "Heimatzeilen von anderen Programmen, der Rückweg gilt nur vor der Umstellung der Schreibwege",
    )
    .await?;
    let unknown = pair_blockers(
        conn,
        |pair| sql::unknown_foreign_rows(pair, home, origin),
        "Zeilen anderer Server mit unbekannter Herkunft, der Rückweg könnte eigene Kopien übersehen",
    )
    .await?;
    found.extend(unknown);
    for target in FILLS.iter().map(|fill| &fill.target).chain([&CASES]) {
        let rows = count(conn, &sql::unproven_values(target, origin)).await?;
        if rows == 0 {
            continue;
        }
        let text = if target.proof == Proof::OpenCase {
            "Fälle mit übernommenem Kanal führt schon der neue Schreibweg"
        } else {
            "Werte seit der Übernahme geändert oder von einem anderen Programm gesetzt, Herkunft nicht beweisbar"
        };
        found.push(format!("{}: {rows} {text}", target.table));
    }
    Ok(found)
}
