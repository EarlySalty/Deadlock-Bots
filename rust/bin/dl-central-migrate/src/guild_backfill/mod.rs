use std::ffi::OsString;

use anyhow::{anyhow, ensure, Result};
use sqlx::{PgConnection, PgPool, Postgres, Transaction};

mod preflight;
mod report;
mod sql;
pub mod tables;

pub use report::{FillCounts, PairCounts, Report};
use tables::{Fill, Pair, CASES, FILLS, PAIRS};

const ATTEMPTS: usize = 3;
const LIMITS: &str = "SET LOCAL lock_timeout = '5s'; SET LOCAL statement_timeout = '120s'";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Mode {
    DryRun,
    Apply,
    Check,
    Undo,
}

impl Mode {
    fn from_flag(flag: &OsString) -> Option<Self> {
        match flag.to_str()? {
            "--dry-run" => Some(Self::DryRun),
            "--apply" => Some(Self::Apply),
            "--check" => Some(Self::Check),
            "--undo" => Some(Self::Undo),
            _ => None,
        }
    }

    fn writes(self) -> bool {
        self != Self::Check
    }

    fn keeps(self) -> bool {
        matches!(self, Self::Apply | Self::Undo)
    }
}

pub fn mode_from_args(args: &[OsString]) -> Result<Mode> {
    let mut mode = None;
    let mut rest = Vec::new();
    for arg in args {
        match Mode::from_flag(arg) {
            Some(found) => ensure!(
                mode.replace(found).is_none(),
                "Es darf nur ein Modus angegeben werden."
            ),
            None => rest.push(arg.clone()),
        }
    }
    let known = match rest.as_slice() {
        [] => true,
        [flag, _] => flag == "--config",
        [flag] => flag.to_string_lossy().starts_with("--config="),
        _ => false,
    };
    ensure!(
        known,
        "Erwartet: --dry-run | --apply | --check | --undo, dazu [--config <Bot-TOML>]"
    );
    dl_core::config::config_path_from_args(rest)?;
    mode.ok_or_else(|| anyhow!("Modus fehlt: --dry-run | --apply | --check | --undo"))
}

pub fn configured_review_channel() -> Result<i64> {
    let channel = dl_moderation::moderation_channel::moderation_channel_id_from_lookup(
        dl_core::runtime_config::lookup,
    );
    Ok(i64::try_from(channel)?)
}

pub async fn run(pool: &PgPool, mode: Mode, review_channel: i64) -> Result<Report> {
    ensure!(review_channel > 0, "Der Kanal für Moderationsfälle fehlt.");
    for _ in 1..ATTEMPTS {
        match attempt(pool, mode, review_channel).await {
            Err(error) if is_conflict(&error) => {}
            other => return other.map_err(describe),
        }
    }
    attempt(pool, mode, review_channel).await.map_err(describe)
}

fn is_conflict(error: &sqlx::Error) -> bool {
    error
        .as_database_error()
        .and_then(|error| error.code())
        .is_some_and(|code| code == "40001" || code == "40P01")
}

fn describe(error: sqlx::Error) -> anyhow::Error {
    let Some(database) = error.as_database_error() else {
        return anyhow!("Verbindung zur Datenbank abgebrochen. Stand mit --check prüfen.");
    };
    let hint = match database.code().as_deref() {
        Some("55P03") => "Sperre nicht rechtzeitig erhalten",
        Some("57014") => "Zeitgrenze einer Anweisung erreicht",
        Some("42501") => "Rechte der Datenbankrolle reichen nicht",
        Some("40001" | "40P01") => "Mehrfach mit laufenden Schreibzugriffen zusammengestoßen",
        _ => "Datenbankfehler",
    };
    anyhow!(
        "{hint} (Code {}, Tabelle {}, Regel {}). Es wurde nichts geändert.",
        database.code().unwrap_or_default(),
        database.table().unwrap_or("unbekannt"),
        database.constraint().unwrap_or("keine")
    )
}

async fn attempt(pool: &PgPool, mode: Mode, review_channel: i64) -> Result<Report, sqlx::Error> {
    let mut erasure_guard = if mode.writes() {
        Some(hold_erasure_lock(pool).await?)
    } else {
        None
    };
    let mut tx = pool.begin().await?;
    sqlx::raw_sql(if mode.writes() {
        "SET TRANSACTION ISOLATION LEVEL REPEATABLE READ"
    } else {
        "SET TRANSACTION ISOLATION LEVEL REPEATABLE READ, READ ONLY"
    })
    .execute(&mut *tx)
    .await?;
    sqlx::raw_sql(LIMITS).execute(&mut *tx).await?;
    let mut report = work(&mut tx, mode, review_channel).await?;
    if let Some(guard) = erasure_guard.as_mut() {
        sqlx::query("SELECT 1").execute(&mut **guard).await?;
    }
    if mode.keeps() && report.is_clean() {
        tx.commit().await?;
        report.committed = true;
    } else {
        tx.rollback().await?;
    }
    if let Some(guard) = erasure_guard {
        let _ = guard.rollback().await;
    }
    Ok(report)
}

async fn hold_erasure_lock(pool: &PgPool) -> Result<Transaction<'static, Postgres>, sqlx::Error> {
    let mut guard = pool.begin().await?;
    sqlx::raw_sql(LIMITS).execute(&mut *guard).await?;
    dl_central_db::lock_raw_event_retention_erasure(&mut guard).await?;
    Ok(guard)
}

async fn work(
    conn: &mut PgConnection,
    mode: Mode,
    review_channel: i64,
) -> Result<Report, sqlx::Error> {
    let mut report = Report::new(mode);
    let home: i64 = sqlx::query_scalar("SELECT core.home_guild_id()")
        .fetch_one(&mut *conn)
        .await?;
    if mode != Mode::Undo {
        report.blockers = preflight::blockers(conn).await?;
        if !report.blockers.is_empty() {
            return Ok(report);
        }
    }
    for pair in &PAIRS {
        report.pairs.push(pair_step(conn, pair, mode, home).await?);
    }
    for fill in &FILLS {
        report.fills.push(fill_step(conn, fill, mode).await?);
    }
    report.cases = cases_step(conn, mode, home, review_channel).await?;
    Ok(report)
}

async fn pair_step(
    conn: &mut PgConnection,
    pair: &Pair,
    mode: Mode,
    home: i64,
) -> Result<PairCounts, sqlx::Error> {
    let mut counts = PairCounts {
        table: pair.new,
        ..PairCounts::default()
    };
    counts.without_source = sql::count(conn, &sql::home_without_source(pair, home)).await?;
    match mode {
        Mode::Apply | Mode::DryRun => copy_pair(conn, pair, home, &mut counts).await?,
        Mode::Undo => counts.deleted = undo_pair(conn, pair, home).await?,
        Mode::Check => {}
    }
    counts.old_rows = sql::count(conn, &format!("SELECT count(*) FROM {}", pair.old)).await?;
    counts.home_rows = sql::count(
        conn,
        &format!("SELECT count(*) FROM {} WHERE guild_id = {home}", pair.new),
    )
    .await?;
    counts.foreign_without_source =
        sql::count(conn, &sql::foreign_without_source(pair, home)).await?;
    if mode == Mode::Undo {
        counts.extra_in_new = counts.home_rows;
    } else {
        counts.missing_in_new = sql::count(conn, &sql::missing_in_new(pair, home)).await?;
        counts.extra_in_new = sql::count(conn, &sql::extra_in_new(pair, home)).await?;
    }
    Ok(counts)
}

async fn copy_pair(
    conn: &mut PgConnection,
    pair: &Pair,
    home: i64,
    counts: &mut PairCounts,
) -> Result<(), sqlx::Error> {
    counts.deleted = sql::execute(conn, &sql::delete_without_source(pair, home)).await?;
    if pair.gate.is_some() {
        set_replication_role(conn, "replica").await?;
    }
    (counts.inserted, counts.updated) = sqlx::query_as(&sql::upsert(pair, home))
        .fetch_one(&mut *conn)
        .await?;
    if pair.gate.is_some() {
        set_replication_role(conn, "origin").await?;
    }
    Ok(())
}

async fn set_replication_role(conn: &mut PgConnection, role: &str) -> Result<(), sqlx::Error> {
    sqlx::query("SELECT set_config('session_replication_role', $1, true)")
        .bind(role)
        .execute(conn)
        .await?;
    Ok(())
}

async fn undo_pair(conn: &mut PgConnection, pair: &Pair, home: i64) -> Result<i64, sqlx::Error> {
    let mut deleted = sql::execute(conn, &sql::undo_home(pair, home)).await?;
    if let Some(statement) = sql::undo_foreign_copies(pair, home) {
        deleted += sql::execute(conn, &statement).await?;
    }
    Ok(deleted)
}

async fn fill_step(
    conn: &mut PgConnection,
    fill: &Fill,
    mode: Mode,
) -> Result<FillCounts, sqlx::Error> {
    let mut counts = FillCounts {
        table: fill.table,
        ..FillCounts::default()
    };
    if let Some(parent) = &fill.parent {
        match mode {
            Mode::Apply | Mode::DryRun => {
                counts.changed = sql::execute(conn, &sql::fill_from_parent(fill, parent)).await?;
            }
            Mode::Undo => {
                counts.changed = sql::execute(conn, &sql::undo_fill(fill, parent)).await?;
            }
            Mode::Check => {}
        }
        if mode != Mode::Undo {
            counts.differences = sql::count(conn, &sql::differs_from_parent(fill, parent)).await?;
        }
    }
    counts.with_guild = sql::count(conn, &sql::rows_with_guild(fill.table, true)).await?;
    counts.without_guild = sql::count(conn, &sql::rows_with_guild(fill.table, false)).await?;
    Ok(counts)
}

async fn cases_step(
    conn: &mut PgConnection,
    mode: Mode,
    home: i64,
    review_channel: i64,
) -> Result<FillCounts, sqlx::Error> {
    let statement = match mode {
        Mode::Apply | Mode::DryRun => Some(
            "UPDATE moderation.ai_moderation_cases SET review_channel_id = $2
              WHERE guild_id = $1 AND review_post IS NULL AND review_channel_id IS NULL",
        ),
        Mode::Undo => Some(
            "UPDATE moderation.ai_moderation_cases SET review_channel_id = NULL
              WHERE guild_id = $1 AND review_post IS NULL AND review_channel_id = $2",
        ),
        Mode::Check => None,
    };
    let mut counts = FillCounts {
        table: CASES,
        ..FillCounts::default()
    };
    if let Some(statement) = statement {
        let done = sqlx::query(statement)
            .bind(home)
            .bind(review_channel)
            .execute(&mut *conn)
            .await?;
        counts.changed = i64::try_from(done.rows_affected()).unwrap_or(i64::MAX);
    }
    let open: i64;
    (counts.with_guild, counts.without_guild, open) = sqlx::query_as(
        "SELECT count(review_channel_id),
                count(*) FILTER (WHERE review_channel_id IS NULL),
                count(*) FILTER (WHERE review_channel_id IS NULL AND review_post IS NULL)
           FROM moderation.ai_moderation_cases WHERE guild_id = $1",
    )
    .bind(home)
    .fetch_one(conn)
    .await?;
    if mode != Mode::Undo {
        counts.differences = open;
    }
    Ok(counts)
}

pub async fn run_from_process(args: &[OsString]) -> Result<Report> {
    let mode = mode_from_args(args)?;
    let dsn = crate::peer_config::central_dsn_from_process()?;
    let review_channel = configured_review_channel()?;
    let pool =
        dl_central_db::connect_pool_profile(dsn, &dl_central_db::PoolProfile::CENTRAL_MIGRATE)
            .await
            .map_err(|_| anyhow!("Zentrale Datenbankverbindung fehlgeschlagen."))?;
    let report = run(&pool, mode, review_channel).await;
    pool.close().await;
    report
}

#[cfg(test)]
mod tests {
    use super::*;

    fn parse(values: &[&str]) -> Result<Mode> {
        mode_from_args(&values.iter().map(OsString::from).collect::<Vec<_>>())
    }

    #[test]
    fn genau_ein_modus_muss_ausdruecklich_genannt_sein() {
        for (flag, mode) in [
            ("--dry-run", Mode::DryRun),
            ("--apply", Mode::Apply),
            ("--check", Mode::Check),
            ("--undo", Mode::Undo),
        ] {
            assert_eq!(parse(&[flag]).expect("Modus"), mode);
            assert_eq!(
                parse(&["--config", "/srv/bot.toml", flag]).expect("Modus mit TOML"),
                mode
            );
        }
        for values in [
            vec![],
            vec!["--config", "/srv/bot.toml"],
            vec!["--apply", "--undo"],
            vec!["--apply", "--apply"],
            vec!["--apply", "--force"],
            vec!["--apply", "--config"],
            vec!["--apply", "--config", "a.toml", "--config", "b.toml"],
        ] {
            assert!(parse(&values).is_err(), "{values:?}");
        }
    }

    #[test]
    fn unterschiede_und_hindernisse_sind_nie_sauber() {
        let mut report = Report::new(Mode::Check);
        assert!(report.is_clean());
        report.pairs.push(PairCounts {
            missing_in_new: 1,
            ..PairCounts::default()
        });
        assert!(!report.is_clean());
        let mut report = Report::new(Mode::Apply);
        report.blockers.push("Beispiel".into());
        assert!(!report.is_clean());
    }
}
